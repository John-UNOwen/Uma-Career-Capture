use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Install,
    Uninstall,
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub mode: Mode,
    pub game_dir: Option<PathBuf>,
    pub yes: bool,
    pub help: bool,
}

pub const USAGE: &str = "\
Usage: career_capture_setup.exe [options]

Options:
  --game-dir <folder>   Use this game folder (the folder with UmamusumePrettyDerby.exe)
  --yes                 Do not ask before downloading Hachimi Edge
  --uninstall           Remove career_capture.dll from load_libraries and delete the DLL
  --check               Read hachimi.log for the plugin status (0 ready, 1 not loaded, 2 partial)
  -h, --help            Show this help

Without options the setup finds the game through Steam, installs Hachimi Edge when it is
missing, adds the career capture plugin, and waits for Enter only when started by double-click.";

pub fn parse<I>(iter: I) -> Result<Args, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = Args {
        mode: Mode::Install,
        game_dir: None,
        yes: false,
        help: false,
    };
    let mut mode_seen: Option<Mode> = None;
    let mut iter = iter.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--uninstall" => set_mode(&mut mode_seen, Mode::Uninstall)?,
            "--check" => set_mode(&mut mode_seen, Mode::Check)?,
            "--yes" => args.yes = true,
            "-h" | "--help" => args.help = true,
            "--game-dir" => {
                let Some(value) = iter.next() else {
                    return Err("--game-dir needs a folder path.".to_owned());
                };
                if value.is_empty() {
                    return Err("--game-dir needs a folder path.".to_owned());
                }
                args.game_dir = Some(PathBuf::from(value));
            }
            other => return Err(format!("Unknown option: {other}")),
        }
    }
    if let Some(mode) = mode_seen {
        args.mode = mode;
    }
    Ok(args)
}

fn set_mode(seen: &mut Option<Mode>, mode: Mode) -> Result<(), String> {
    match seen {
        Some(existing) if *existing != mode => {
            Err("Use only one of --uninstall and --check.".to_owned())
        }
        _ => {
            *seen = Some(mode);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(items: &[&str]) -> Result<Args, String> {
        parse(items.iter().map(|item| (*item).to_owned()))
    }

    #[test]
    fn defaults_to_install_with_prompt() {
        let args = parse_str(&[]).unwrap();
        assert_eq!(args.mode, Mode::Install);
        assert_eq!(args.game_dir, None);
        assert!(!args.yes);
        assert!(!args.help);
    }

    #[test]
    fn parses_every_option() {
        let args =
            parse_str(&["--game-dir", r"D:\Games\Umamusume", "--yes", "--uninstall"]).unwrap();
        assert_eq!(args.mode, Mode::Uninstall);
        assert_eq!(args.game_dir, Some(PathBuf::from(r"D:\Games\Umamusume")));
        assert!(args.yes);
        let check = parse_str(&["--check", "--game-dir", "C:\\Game"]).unwrap();
        assert_eq!(check.mode, Mode::Check);
        assert_eq!(check.game_dir, Some(PathBuf::from("C:\\Game")));
        assert!(parse_str(&["--help"]).unwrap().help);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_str(&["--bogus"]).is_err());
        assert!(parse_str(&["--game-dir"]).is_err());
        assert!(parse_str(&["--uninstall", "--check"]).is_err());
        assert!(parse_str(&["--check", "--check"]).is_ok());
    }
}
