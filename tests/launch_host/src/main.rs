//! Test host for the plugin launcher.
//!
//! `launch-host host <config.json> <capture_dir> [hold_ms]` launches the config's `launch` list.
//! `launch-host child <report.json> <exit.txt> <pid> [extra...]` records its argv and exits when
//! the process `<pid>` is gone.

#[path = "../../../src/launch.rs"]
mod launch;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

const SYNCHRONIZE: u32 = 0x0010_0000;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let outcome = match args.get(1).map(String::as_str) {
        Some("host") if args.len() == 4 || args.len() == 5 => host(&args[2], &args[3], args.get(4)),
        Some("child") if args.len() >= 5 => child(&args[2], &args[3], &args[4], &args[5..]),
        _ => {
            eprintln!(
                "usage: launch-host host <config.json> <capture_dir> [hold_ms]\n\
                 \x20      launch-host child <report.json> <exit.txt> <pid> [args...]"
            );
            std::process::exit(2);
        }
    };
    if let Err(error) = outcome {
        eprintln!("launch-host: {error}");
        std::process::exit(1);
    }
}

fn host(config_path: &str, capture_dir: &str, hold_ms: Option<&String>) -> Result<(), String> {
    let text = fs::read_to_string(config_path).map_err(|error| format!("read config: {error}"))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("parse config: {error}"))?;
    let items = value
        .get("launch")
        .and_then(Value::as_array)
        .ok_or_else(|| "config has no launch list".to_owned())?;
    let mut entries = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match launch::parse_entry(item) {
            Ok(entry) => entries.push(entry),
            Err(reason) => println!("launch entry {} skipped: {reason}", index + 1),
        }
    }
    let mut log = |warn: bool, line: &str| {
        let level = if warn { "warn" } else { "info" };
        println!("[{level}] {line}");
    };
    launch::run(
        &entries,
        Path::new(capture_dir),
        std::process::id(),
        &mut log,
    );
    let hold = hold_ms
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(0);
    if hold > 0 {
        std::thread::sleep(Duration::from_millis(hold));
    }
    Ok(())
}

fn child(report_path: &str, exit_path: &str, watched: &str, extra: &[String]) -> Result<(), String> {
    let pid: u32 = watched
        .parse()
        .map_err(|_| format!("invalid pid {watched}"))?;
    let report = json!({
        "argv": std::env::args().collect::<Vec<String>>(),
        "extra": extra,
        "pid": std::process::id(),
        "cwd": std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        "print": std::env::var("LAUNCH_HOST_PRINT").ok(),
        "career_capture_test": std::env::var("CAREER_CAPTURE_TEST").ok(),
        "has_system_root": std::env::var_os("SystemRoot").is_some(),
    });
    let temporary = format!("{report_path}.tmp");
    fs::write(&temporary, serde_json::to_string(&report).unwrap())
        .map_err(|error| format!("write report: {error}"))?;
    fs::rename(&temporary, report_path).map_err(|error| format!("rename report: {error}"))?;
    if std::env::var("LAUNCH_HOST_PRINT").as_deref() == Ok("1") {
        println!("child stdout line");
        eprintln!("child stderr line");
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            break;
        }
        let state = unsafe { WaitForSingleObject(handle, 100) };
        unsafe { CloseHandle(handle) };
        if state == WAIT_OBJECT_0 {
            break;
        }
    }
    fs::write(exit_path, "exited\n").map_err(|error| format!("write exit file: {error}"))
}
