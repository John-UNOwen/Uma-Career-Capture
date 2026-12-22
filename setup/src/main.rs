mod cli;
mod config;
mod game;
mod hachimi;
mod hash;
mod logcheck;
mod platform;
mod plugin;
mod release;
mod vdf;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use cli::Mode;
use config::{AddChange, RemoveChange};
use logcheck::CheckOutcome;
use plugin::DllChange;
use release::InstallMethod;

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().collect();
    let user_args = raw.len().saturating_sub(1);
    let code = run(&raw);
    if platform::should_pause(
        user_args,
        platform::console_process_count(),
        platform::parent_is_explorer(),
    ) {
        println!();
        print!("Press Enter to close...");
        let _ = io::stdout().flush();
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
    }
    ExitCode::from(code)
}

fn run(raw: &[String]) -> u8 {
    let args = match cli::parse(raw.iter().skip(1).cloned()) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("Error: {error}");
            eprintln!();
            eprintln!("{}", cli::USAGE);
            return 2;
        }
    };
    if args.help {
        println!("{}", cli::USAGE);
        return 0;
    }
    let game_dir = match game::find_game_dir(args.game_dir.as_deref()) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("Error: {error}");
            return 1;
        }
    };
    println!("Game folder: {}", game_dir.display());
    match args.mode {
        Mode::Install => run_install(&args, &game_dir),
        Mode::Uninstall => run_uninstall(&game_dir),
        Mode::Check => run_check(&game_dir),
    }
}

fn run_check(game_dir: &Path) -> u8 {
    let log_path = game_dir.join("hachimi.log");
    let text = match std::fs::read_to_string(&log_path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            println!("Result: not loaded (exit code 1).");
            println!("No hachimi.log found at {}.", log_path.display());
            println!("Hachimi writes hachimi.log only when \"enable_file_logging\" is true in hachimi\\config.json. Set it to true, start the game, and run --check again.");
            print_screen_signal(logcheck::ScreenSignal::NotReported);
            return 1;
        }
        Err(error) => {
            eprintln!("Error: Could not read {}: {error}", log_path.display());
            print_screen_signal(logcheck::ScreenSignal::NotReported);
            return 1;
        }
    };
    let signal = logcheck::screen_signal(&text);
    match logcheck::check_log(&text) {
        CheckOutcome::Ready { line_number, line } => {
            println!("Result: ready (exit code 0).");
            println!(
                "Plugin ready line found in {} at line {}:",
                log_path.display(),
                line_number
            );
            println!("  {}", line.trim());
            println!("The career capture plugin loaded and installed all its HTTP hooks.");
            print_screen_signal(signal);
            0
        }
        CheckOutcome::Partial {
            line_number,
            line,
            details,
        } => {
            println!("Result: loaded but partial (exit code 2).");
            println!(
                "Last career_capture line in {} at line {}:",
                log_path.display(),
                line_number
            );
            println!("  {}", line.trim());
            for detail in details {
                println!("- {detail}");
            }
            print_screen_signal(signal);
            2
        }
        CheckOutcome::NotLoaded => {
            println!("Result: not loaded (exit code 1).");
            println!(
                "No career_capture loading line (\"loading (plugin API\") was found in {}.",
                log_path.display()
            );
            println!("Install the plugin and start the game once, then run --check again.");
            print_screen_signal(signal);
            1
        }
    }
}

fn print_screen_signal(signal: logcheck::ScreenSignal) {
    match signal {
        logcheck::ScreenSignal::Working => println!("Screen signal: working."),
        logcheck::ScreenSignal::Unavailable => println!("Screen signal: unavailable."),
        logcheck::ScreenSignal::NotReported => println!("Screen signal: not reported."),
    }
}

fn run_uninstall(game_dir: &Path) -> u8 {
    if let Err(error) = game::ensure_not_running(game_dir) {
        eprintln!("Error: {error}");
        return 1;
    }
    let mut changed = false;
    let config_path = game_dir.join("hachimi").join("config.json");
    let stamp = plugin::timestamp_stamp();
    match config::remove_plugin(&config_path, &stamp) {
        Ok(RemoveChange::Missing) => {
            println!("No hachimi\\config.json found. No plugin entry to remove.");
        }
        Ok(RemoveChange::Unchanged) => {
            println!("career_capture.dll is not listed in load_libraries.");
        }
        Ok(RemoveChange::Removed { backup }) => {
            println!(
                "Backed up hachimi\\config.json to {} and removed career_capture.dll from load_libraries.",
                file_name(&backup)
            );
            changed = true;
        }
        Err(error) => {
            eprintln!("Error: {error}");
            eprintln!("Nothing was changed.");
            return 1;
        }
    }
    match plugin::remove_dll(game_dir) {
        Ok(true) => {
            println!("Deleted career_capture.dll from the game folder.");
            changed = true;
        }
        Ok(false) => println!("career_capture.dll is not in the game folder."),
        Err(error) => {
            eprintln!("Error: {error}");
            return 1;
        }
    }
    if changed {
        println!("Done. Hachimi, hachimi\\config.json, the plugin settings and the recordings were left in place.");
    } else {
        println!("Nothing to remove. Nothing was changed.");
    }
    0
}

fn run_install(args: &cli::Args, game_dir: &Path) -> u8 {
    if let Err(error) = game::ensure_not_running(game_dir) {
        eprintln!("Error: {error}");
        return 1;
    }
    let mut changed = false;
    let detection = hachimi::detect(game_dir);
    for message in &detection.unreadable {
        eprintln!("Warning: {message}");
    }
    if detection.is_installed() {
        print_installs(&detection);
    } else {
        if detection.hachimi_dir_exists || detection.config_exists {
            println!("Hachimi files exist in hachimi\\, but no Hachimi proxy DLL was found in the game folder.");
        }
        match install_hachimi_flow(args, game_dir) {
            Ok(true) => changed = true,
            Ok(false) => {
                println!("Cancelled. Nothing was changed.");
                return 0;
            }
            Err(error) => {
                eprintln!("Error: {error}");
                eprintln!("Nothing else was changed.");
                return 1;
            }
        }
    }

    if let Err(error) = game::ensure_not_running(game_dir) {
        eprintln!("Error: {error}");
        return 1;
    }
    let hachimi_dir = game_dir.join("hachimi");
    let config_path = hachimi_dir.join("config.json");
    if let Err(error) = config::preflight_add(&config_path) {
        eprintln!("Error: {error}");
        eprintln!("No plugin files were changed.");
        return 1;
    }
    match plugin::install_dll(game_dir, plugin::EMBEDDED_PLUGIN) {
        Ok(DllChange::Installed) => {
            println!("Copied career_capture.dll into the game folder.");
            changed = true;
        }
        Ok(DllChange::Updated) => {
            println!("Replaced career_capture.dll with the bundled version.");
            changed = true;
        }
        Ok(DllChange::Unchanged) => println!("career_capture.dll is already up to date."),
        Err(error) => {
            eprintln!("Error: {error}");
            return 1;
        }
    }
    match config::ensure_plugin_config(&hachimi_dir) {
        Ok(true) => {
            println!("Wrote hachimi\\career_capture.json with the default settings.");
            changed = true;
        }
        Ok(false) => println!("Left hachimi\\career_capture.json unchanged."),
        Err(error) => {
            eprintln!("Error: {error}");
            return 1;
        }
    }
    let stamp = plugin::timestamp_stamp();
    match config::add_plugin(&config_path, &stamp) {
        Ok(AddChange::Created) => {
            println!("Created hachimi\\config.json with career_capture.dll in load_libraries.");
            changed = true;
        }
        Ok(AddChange::Updated { backup }) => {
            println!(
                "Backed up hachimi\\config.json to {} and added career_capture.dll to load_libraries.",
                file_name(&backup)
            );
            changed = true;
        }
        Ok(AddChange::Unchanged) => {
            println!("career_capture.dll is already listed in load_libraries.");
        }
        Err(error) => {
            eprintln!("Error: {error}");
            eprintln!("career_capture.dll is in the game folder, but hachimi\\config.json was not changed.");
            return 1;
        }
    }
    if changed {
        println!("Done. Start Umamusume Pretty Derby to load the plugin. Recordings go under hachimi\\career_capture\\.");
    } else {
        println!("Everything is already installed. Nothing was changed.");
    }
    0
}

fn install_hachimi_flow(args: &cli::Args, game_dir: &Path) -> Result<bool, String> {
    println!("Hachimi was not found in the game folder.");
    let release = release::fetch_latest_release().map_err(|error| {
        format!("Could not check the latest Hachimi Edge release on GitHub: {error}")
    })?;
    let missing = release.missing_required_assets();
    if !missing.is_empty() {
        return Err(format!(
            "The latest Hachimi Edge release {} is missing files needed by setup: {}.",
            release.tag,
            missing.join(", ")
        ));
    }
    println!(
        "Latest official Hachimi Edge release: {} (https://github.com/{})",
        release.tag,
        release::REPO
    );
    if args.yes {
        println!(
            "Installing Hachimi Edge {} without asking (--yes).",
            release.tag
        );
    } else {
        print!(
            "Download Hachimi Edge {} and install it into the game folder? (y/N) ",
            release.tag
        );
        let _ = io::stdout().flush();
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|error| format!("Could not read the answer: {error}"))?;
        let answer = answer.trim();
        if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
            return Ok(false);
        }
    }
    let temp = TempDir::new()?;
    println!("Downloading release files from GitHub...");
    let download = release::download_and_verify(&release, temp.path())?;
    for line in &download.verified {
        println!("Verified {line}.");
    }
    game::ensure_not_running(game_dir)?;
    println!("Running the official Hachimi installer...");
    let method = release::install_hachimi(&download, game_dir)?;
    match method {
        InstallMethod::OfficialInstaller => {
            println!("Hachimi was installed with the official installer.");
        }
        InstallMethod::DirectCopy => {
            println!("The official installer did not finish. Copied the verified hachimi.dll to cri_mana_vpx.dll in the game folder as the Steam guide describes.");
        }
    }
    let detection = hachimi::detect(game_dir);
    if !detection.is_installed() {
        return Err(
            "Hachimi installation finished, but no Hachimi DLL was detected in the game folder."
                .to_owned(),
        );
    }
    print_installs(&detection);
    Ok(true)
}

fn print_installs(detection: &hachimi::Detection) {
    for install in &detection.installs {
        println!("Hachimi found: {}", install.describe());
    }
    if detection.installs.len() > 1 {
        println!("Warning: more than one Hachimi proxy DLL was found in the game folder. Keep only one copy of Hachimi.");
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self, String> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        for attempt in 0..16u32 {
            let path = base.join(format!("career-capture-setup-{pid}-{nanos}-{attempt}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!(
                        "Could not create temporary folder {}: {error}",
                        path.display()
                    ));
                }
            }
        }
        Err("Could not create a temporary folder for the downloads.".to_owned())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
