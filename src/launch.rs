//! Starts the configured programs for one game process.
//!
//! CreateProcessW runs on a background thread so it never runs while the loader lock is held.

use std::ffi::{c_void, OsString};
use std::fs::OpenOptions;
use std::mem::{size_of, size_of_val, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use serde_json::{Map, Value};
use windows_sys::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
    UpdateProcThreadAttribute, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchEntry {
    pub name: String,
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub log: Option<PathBuf>,
    pub window: bool,
}

pub(crate) fn parse_entry(value: &Value) -> Result<LaunchEntry, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "entry is not an object".to_owned())?;
    let name = required_string(object, "name")?;
    let exe = required_string(object, "exe")?;
    let args = match object.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| "args is not a list".to_owned())?
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "args holds a value that is not a string".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?,
    };
    let env = match object.get("env") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => {
            let map = value
                .as_object()
                .ok_or_else(|| "env is not an object".to_owned())?;
            map.iter()
                .map(|(key, value)| {
                    let text = value
                        .as_str()
                        .ok_or_else(|| format!("env {key} is not a string"))?;
                    Ok((key.clone(), text.to_owned()))
                })
                .collect::<Result<Vec<_>, String>>()?
        }
    };
    let window = match object.get("window") {
        None | Some(Value::Null) => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| "window is not true or false".to_owned())?,
    };
    Ok(LaunchEntry {
        name,
        exe: PathBuf::from(exe),
        args,
        cwd: optional_string(object, "cwd")?.map(PathBuf::from),
        env,
        log: optional_string(object, "log")?.map(PathBuf::from),
        window,
    })
}

fn required_string(object: &Map<String, Value>, key: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{key} is missing or empty"))
}

fn optional_string(object: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(|text| (!text.is_empty()).then(|| text.to_owned()))
            .ok_or_else(|| format!("{key} is not a string")),
    }
}

pub(crate) fn run(
    entries: &[LaunchEntry],
    capture_dir: &Path,
    game_pid: u32,
    log: &mut dyn FnMut(bool, &str),
) {
    let capture = capture_dir.to_string_lossy();
    for entry in entries {
        if !entry.exe.is_absolute() {
            log(
                true,
                &format!(
                    "career_capture: launch {} skipped: exe is not an absolute path",
                    entry.name
                ),
            );
            continue;
        }
        if !entry.exe.is_file() {
            log(
                true,
                &format!(
                    "career_capture: launch {} skipped: exe is not an existing file: {}",
                    entry.name,
                    entry.exe.display()
                ),
            );
            continue;
        }
        let args = substitute_args(&entry.args, game_pid, &capture);
        match spawn(entry, &args) {
            Ok(pid) => log(
                false,
                &format!("career_capture: launch {} pid {pid}", entry.name),
            ),
            Err(error) => log(
                true,
                &format!("career_capture: launch {} failed: {error}", entry.name),
            ),
        }
    }
}

fn substitute_args(args: &[String], game_pid: u32, capture_dir: &str) -> Vec<String> {
    let pid = game_pid.to_string();
    args.iter()
        .map(|arg| {
            arg.replace("{game_pid}", &pid)
                .replace("{capture_dir}", capture_dir)
        })
        .collect()
}

struct CreateRequest<'a> {
    exe: &'a [u16],
    command_line: &'a mut [u16],
    cwd: *const u16,
    environment: *const c_void,
    flags: u32,
    inherit: bool,
}

fn spawn(entry: &LaunchEntry, args: &[String]) -> Result<u32, String> {
    let exe_text = entry.exe.to_string_lossy();
    let exe = wide(&exe_text);
    let line = command_line(&exe_text, args);
    let mut line = wide(&line);
    let cwd = entry
        .cwd
        .as_ref()
        .map(|path| wide(&path.to_string_lossy()));
    let environment = if entry.env.is_empty() {
        None
    } else {
        Some(environment_block(&entry.env))
    };
    let log_file = match &entry.log {
        Some(path) => Some(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|error| format!("open log {}: {error}", path.display()))?,
        ),
        None => None,
    };
    let flags = CREATE_NEW_PROCESS_GROUP
        | if entry.window { 0 } else { CREATE_NO_WINDOW }
        | if environment.is_some() {
            CREATE_UNICODE_ENVIRONMENT
        } else {
            0
        };
    let cwd_ptr: *const u16 = cwd.as_ref().map_or(null(), |text| text.as_ptr());
    let environment_ptr: *const c_void = environment
        .as_ref()
        .map_or(null(), |block| block.as_ptr().cast());
    let mut request = CreateRequest {
        exe: &exe,
        command_line: &mut line,
        cwd: cwd_ptr,
        environment: environment_ptr,
        flags,
        inherit: log_file.is_some(),
    };
    let mut info: PROCESS_INFORMATION = unsafe { zeroed() };
    if let Some(file) = &log_file {
        let input = std::fs::File::open(r"\\.\NUL")
            .map_err(|error| format!("open NUL for standard input: {error}"))?;
        let output_handle = file.as_raw_handle() as HANDLE;
        let input_handle = input.as_raw_handle() as HANDLE;
        for handle in [input_handle, output_handle] {
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                return Err(format!(
                    "set log handle inheritable: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        let handles = [input_handle, output_handle];
        let mut attribute_buffer = new_attribute_list(&handles)?;
        let attributes = attribute_buffer.as_mut_ptr().cast::<c_void>();
        let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = input_handle;
        startup.StartupInfo.hStdOutput = output_handle;
        startup.StartupInfo.hStdError = output_handle;
        startup.lpAttributeList = attributes;
        request.flags |= EXTENDED_STARTUPINFO_PRESENT;
        let result = create_process(&mut request, &startup.StartupInfo, &mut info);
        unsafe { DeleteProcThreadAttributeList(attributes) };
        result?;
        drop(input);
    } else {
        let mut startup: STARTUPINFOW = unsafe { zeroed() };
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        create_process(&mut request, &startup, &mut info)?;
    }
    let pid = info.dwProcessId;
    unsafe {
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    Ok(pid)
}

/// Builds a handle list so the child inherits only the standard handles and no other game handle.
fn new_attribute_list(handles: &[HANDLE]) -> Result<Vec<u8>, String> {
    let mut size = 0usize;
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
    }
    if size == 0 {
        return Err(format!(
            "startup attribute list size: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut buffer = vec![0u8; size];
    let attributes = buffer.as_mut_ptr().cast::<c_void>();
    if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) } == 0 {
        return Err(format!(
            "initialize startup attributes: {}",
            std::io::Error::last_os_error()
        ));
    }
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attributes,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(),
            size_of_val(handles),
            null_mut(),
            null(),
        )
    };
    if updated == 0 {
        let error = std::io::Error::last_os_error();
        unsafe { DeleteProcThreadAttributeList(attributes) };
        return Err(format!("set inherited handles: {error}"));
    }
    Ok(buffer)
}

fn create_process(
    request: &mut CreateRequest,
    startup: &STARTUPINFOW,
    info: &mut PROCESS_INFORMATION,
) -> Result<(), String> {
    let created = unsafe {
        CreateProcessW(
            request.exe.as_ptr(),
            request.command_line.as_mut_ptr(),
            null(),
            null(),
            i32::from(request.inherit),
            request.flags,
            request.environment,
            request.cwd,
            startup,
            info,
        )
    };
    if created == 0 {
        return Err(format!(
            "CreateProcessW: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn environment_block(extra: &[(String, String)]) -> Vec<u16> {
    let mut variables: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in extra {
        let value = OsString::from(value);
        if let Some(existing) = variables
            .iter_mut()
            .find(|(name, _)| name.to_string_lossy().eq_ignore_ascii_case(key))
        {
            existing.1 = value;
        } else {
            variables.push((OsString::from(key), value));
        }
    }
    variables.sort_by_cached_key(|(name, _)| name.to_string_lossy().to_lowercase());
    let mut block = Vec::new();
    for (name, value) in variables {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn command_line(exe: &str, args: &[String]) -> String {
    let mut line = quote_arg(exe);
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    line
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|ch| ch == ' ' || ch == '\t' || ch == '"') {
        return arg.to_owned();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 + 1 {
                    quoted.push('\\');
                }
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    quoted.push('\\');
                }
                quoted.push(ch);
                backslashes = 0;
            }
        }
    }
    for _ in 0..backslashes * 2 {
        quoted.push('\\');
    }
    quoted.push('"');
    quoted
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quotes_arguments_by_windows_argv_rules() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("two words"), "\"two words\"");
        assert_eq!(quote_arg("a\tb"), "\"a\tb\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("a\\\"b"), "\"a\\\\\\\"b\"");
        assert_eq!(quote_arg("C:\\dir with space\\"), "\"C:\\dir with space\\\\\"");
        assert_eq!(quote_arg("back\\slash"), "back\\slash");
    }

    #[test]
    fn builds_the_command_line_from_exe_and_args() {
        let args = vec![
            "-m".to_owned(),
            "uma_advisor.overlay.live".to_owned(),
            "two words".to_owned(),
            String::new(),
        ];
        assert_eq!(
            command_line("E:\\UMA dir\\python.exe", &args),
            "\"E:\\UMA dir\\python.exe\" -m uma_advisor.overlay.live \"two words\" \"\""
        );
    }

    #[test]
    fn substitutes_only_the_pid_and_capture_dir_in_args() {
        let args = vec![
            "--capture".to_owned(),
            "{capture_dir}".to_owned(),
            "--exit-with-pid".to_owned(),
            "{game_pid}".to_owned(),
            "{game_pid}-{capture_dir}".to_owned(),
            "{other}".to_owned(),
        ];
        let replaced = substitute_args(&args, 1234, "E:\\game\\hachimi\\career_capture");
        assert_eq!(
            replaced,
            vec![
                "--capture",
                "E:\\game\\hachimi\\career_capture",
                "--exit-with-pid",
                "1234",
                "1234-E:\\game\\hachimi\\career_capture",
                "{other}",
            ]
        );
    }

    #[test]
    fn parses_a_full_entry_and_applies_defaults() {
        let value = json!({
            "name": "advisor",
            "exe": "E:\\Python\\python.exe",
            "args": ["-m", "uma_advisor.overlay.live"],
            "cwd": "E:\\work",
            "env": {"PYTHONUTF8": "1"},
            "log": "E:\\work\\advisor.log",
            "window": true
        });
        let entry = parse_entry(&value).unwrap();
        assert_eq!(entry.name, "advisor");
        assert_eq!(entry.exe, PathBuf::from("E:\\Python\\python.exe"));
        assert_eq!(entry.args, vec!["-m", "uma_advisor.overlay.live"]);
        assert_eq!(entry.cwd, Some(PathBuf::from("E:\\work")));
        assert_eq!(entry.env, vec![("PYTHONUTF8".to_owned(), "1".to_owned())]);
        assert_eq!(entry.log, Some(PathBuf::from("E:\\work\\advisor.log")));
        assert!(entry.window);

        let minimal = parse_entry(&json!({"name": "x", "exe": "C:\\x.exe"})).unwrap();
        assert!(minimal.args.is_empty());
        assert!(minimal.cwd.is_none());
        assert!(minimal.env.is_empty());
        assert!(minimal.log.is_none());
        assert!(!minimal.window);
    }

    #[test]
    fn rejects_malformed_entries() {
        assert!(parse_entry(&json!([])).is_err());
        assert!(parse_entry(&json!({"exe": "C:\\x.exe"})).is_err());
        assert!(parse_entry(&json!({"name": "x"})).is_err());
        assert!(parse_entry(&json!({"name": "", "exe": "C:\\x.exe"})).is_err());
        assert!(parse_entry(&json!({"name": "x", "exe": "C:\\x.exe", "args": "-m"})).is_err());
        assert!(parse_entry(&json!({"name": "x", "exe": "C:\\x.exe", "args": [1]})).is_err());
        assert!(parse_entry(&json!({"name": "x", "exe": "C:\\x.exe", "env": []})).is_err());
        assert!(parse_entry(&json!({"name": "x", "exe": "C:\\x.exe", "env": {"A": 1}})).is_err());
        assert!(parse_entry(&json!({"name": "x", "exe": "C:\\x.exe", "cwd": 1})).is_err());
        assert!(parse_entry(&json!({"name": "x", "exe": "C:\\x.exe", "window": "no"})).is_err());
    }

    #[test]
    fn skips_relative_and_missing_executables_without_spawning() {
        let entries = vec![
            LaunchEntry {
                name: "relative".to_owned(),
                exe: PathBuf::from("python.exe"),
                args: Vec::new(),
                cwd: None,
                env: Vec::new(),
                log: None,
                window: false,
            },
            LaunchEntry {
                name: "missing".to_owned(),
                exe: std::env::temp_dir().join("career-capture-no-such-program.exe"),
                args: Vec::new(),
                cwd: None,
                env: Vec::new(),
                log: None,
                window: false,
            },
        ];
        let mut lines = Vec::new();
        let mut log = |warn: bool, line: &str| lines.push((warn, line.to_owned()));
        run(&entries, Path::new("C:\\capture"), 42, &mut log);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|(warn, _)| *warn));
        assert!(lines[0].1.contains("launch relative skipped"));
        assert!(lines[1].1.contains("launch missing skipped"));
    }

    #[test]
    fn environment_block_inherits_parent_vars_and_overrides_one() {
        let block = environment_block(&[("CAREER_CAPTURE_TEST".to_owned(), "on".to_owned())]);
        assert_eq!(*block.last().unwrap(), 0);
        assert_eq!(block[block.len() - 2], 0);
        let text = String::from_utf16_lossy(&block[..block.len() - 2]);
        let names: Vec<&str> = text
            .split('\0')
            .filter_map(|item| item.split_once('=').map(|(name, _)| name))
            .collect();
        let sorted = {
            let mut copy = names.clone();
            copy.sort_by_key(|name| name.to_lowercase());
            copy
        };
        assert_eq!(names, sorted);
        assert!(text.contains("CAREER_CAPTURE_TEST=on"));
        assert!(text.contains("SystemRoot=") || std::env::var_os("SystemRoot").is_none());
    }
}
