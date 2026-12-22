use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Console::GetConsoleProcessList;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

fn wide_str(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn last_error() -> u32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
}

pub fn steam_path_from_registry() -> Result<PathBuf, String> {
    let subkey = wide_str(r"Software\Valve\Steam");
    let value = wide_str("SteamPath");
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status != 0 || size == 0 {
        return Err(format!(
            "Cannot read the Steam folder from HKCU\\Software\\Valve\\Steam\\SteamPath (Windows error {status}). Is Steam installed for this Windows user?"
        ));
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast::<c_void>(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(format!(
            "Cannot read HKCU\\Software\\Valve\\Steam\\SteamPath (Windows error {status})."
        ));
    }
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..end]);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("SteamPath in the registry is empty.".to_owned());
    }
    Ok(PathBuf::from(trimmed))
}

pub fn console_process_count() -> u32 {
    let mut processes = [0u32; 16];
    unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) }
}

pub fn should_pause(user_args: usize, console_processes: u32, parent_explorer: bool) -> bool {
    user_args == 0 && console_processes == 1 && parent_explorer
}

fn snapshot_processes() -> Result<Vec<(u32, u32)>, String> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return Err(format!(
            "Could not list running processes (Windows error {}).",
            last_error()
        ));
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut processes = Vec::new();
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    while ok != 0 {
        processes.push((entry.th32ProcessID, entry.th32ParentProcessID));
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    Ok(processes)
}

fn process_image(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok == 0 || len == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buffer[..len as usize],
    )))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessHit {
    pub pid: u32,
    pub image: PathBuf,
}

pub fn process_in_directory(
    directory: &Path,
    exclude_pid: u32,
) -> Result<Option<ProcessHit>, String> {
    let processes = snapshot_processes()?;
    for (pid, _) in processes {
        if pid == 0 || pid == exclude_pid {
            continue;
        }
        let Some(image) = process_image(pid) else {
            continue;
        };
        if image_is_inside_dir(&image, directory) {
            return Ok(Some(ProcessHit { pid, image }));
        }
    }
    Ok(None)
}

pub fn parent_is_explorer() -> bool {
    let own_pid = std::process::id();
    let Ok(processes) = snapshot_processes() else {
        return false;
    };
    let Some((_, parent)) = processes.iter().find(|(pid, _)| *pid == own_pid).copied() else {
        return false;
    };
    if parent == 0 || parent == own_pid {
        return false;
    }
    process_image(parent).is_some_and(|image| {
        image
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
    })
}

fn normalized_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned();
    text.trim_end_matches('\\').to_lowercase()
}

pub fn image_is_inside_dir(image: &Path, directory: &Path) -> bool {
    let directory = normalized_path(directory);
    let image = normalized_path(image);
    if directory.is_empty() {
        return false;
    }
    image.len() > directory.len() + 1
        && image.starts_with(&directory)
        && image.as_bytes().get(directory.len()) == Some(&b'\\')
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionStrings {
    pub product_name: Option<String>,
    pub file_version: Option<String>,
    pub product_version: Option<String>,
}

pub fn read_version_strings(path: &Path) -> Option<VersionStrings> {
    let path_wide = wide_path(path);
    let mut handle: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(path_wide.as_ptr(), &mut handle) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    let ok = unsafe {
        GetFileVersionInfoW(
            path_wide.as_ptr(),
            0,
            size,
            data.as_mut_ptr().cast::<c_void>(),
        )
    };
    if ok == 0 {
        return None;
    }
    let translation_key = wide_str(r"\VarFileInfo\Translation");
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len: u32 = 0;
    let ok = unsafe {
        VerQueryValueW(
            data.as_ptr().cast::<c_void>(),
            translation_key.as_ptr(),
            &mut ptr,
            &mut len,
        )
    };
    if ok == 0 || ptr.is_null() || len < 4 {
        return None;
    }
    let lang = unsafe { std::ptr::read_unaligned(ptr as *const u16) };
    let codepage = unsafe { std::ptr::read_unaligned((ptr as *const u16).add(1)) };
    let query = |field: &str| -> Option<String> {
        let key = wide_str(&format!(
            "\\StringFileInfo\\{lang:04x}{codepage:04x}\\{field}"
        ));
        let mut value_ptr: *mut c_void = std::ptr::null_mut();
        let mut value_len: u32 = 0;
        let ok = unsafe {
            VerQueryValueW(
                data.as_ptr().cast::<c_void>(),
                key.as_ptr(),
                &mut value_ptr,
                &mut value_len,
            )
        };
        if ok == 0 || value_ptr.is_null() || value_len == 0 {
            return None;
        }
        let slice =
            unsafe { std::slice::from_raw_parts(value_ptr as *const u16, value_len as usize) };
        let end = slice
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..end]);
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    let info = VersionStrings {
        product_name: query("ProductName"),
        file_version: query("FileVersion"),
        product_version: query("ProductVersion"),
    };
    if info.product_name.is_none() && info.file_version.is_none() && info.product_version.is_none()
    {
        None
    } else {
        Some(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_process_images_under_the_game_folder_only() {
        assert!(image_is_inside_dir(
            Path::new(r"C:\Games\Umamusume\UmamusumePrettyDerby.exe"),
            Path::new(r"C:\Games\Umamusume")
        ));
        assert!(image_is_inside_dir(
            Path::new(r"\\?\C:\GAMES\umamusume\helper.exe"),
            Path::new(r"C:\Games\Umamusume\")
        ));
        assert!(!image_is_inside_dir(
            Path::new(r"C:\Games\Umamusume2\UmamusumePrettyDerby.exe"),
            Path::new(r"C:\Games\Umamusume")
        ));
        assert!(!image_is_inside_dir(
            Path::new(r"C:\Windows\explorer.exe"),
            Path::new(r"C:\Games\Umamusume")
        ));
    }

    #[test]
    fn pauses_only_for_a_double_clicked_run_without_arguments() {
        assert!(should_pause(0, 1, true));
        assert!(!should_pause(1, 1, true));
        assert!(!should_pause(0, 2, true));
        assert!(!should_pause(0, 1, false));
        assert!(!should_pause(0, 0, true));
    }

    #[test]
    fn missing_version_resource_reads_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fake.dll");
        std::fs::write(&path, b"not a PE file").unwrap();
        assert_eq!(read_version_strings(&path), None);
    }
}
