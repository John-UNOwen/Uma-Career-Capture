use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PLUGIN_FILE: &str = "career_capture.dll";
pub const EMBEDDED_PLUGIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/career_capture.dll"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DllChange {
    Installed,
    Updated,
    Unchanged,
}

pub fn install_dll(game_dir: &Path, bytes: &[u8]) -> Result<DllChange, String> {
    let path = game_dir.join(PLUGIN_FILE);
    match fs::read(&path) {
        Ok(existing) if existing == bytes => Ok(DllChange::Unchanged),
        Ok(_) => {
            fs::write(&path, bytes)
                .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
            Ok(DllChange::Updated)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::write(&path, bytes)
                .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
            Ok(DllChange::Installed)
        }
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

pub fn remove_dll(game_dir: &Path) -> Result<bool, String> {
    let path = game_dir.join(PLUGIN_FILE);
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Could not delete {}: {error}", path.display())),
    }
}

pub fn timestamp_stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().to_string())
        .unwrap_or_else(|_| "0".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_replaces_and_keeps_the_dll_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PLUGIN_FILE);
        assert_eq!(
            install_dll(dir.path(), b"first").unwrap(),
            DllChange::Installed
        );
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(
            install_dll(dir.path(), b"first").unwrap(),
            DllChange::Unchanged
        );
        assert_eq!(
            install_dll(dir.path(), b"second").unwrap(),
            DllChange::Updated
        );
        assert_eq!(fs::read(&path).unwrap(), b"second");
    }

    #[test]
    fn removes_the_dll_only_when_present() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!remove_dll(dir.path()).unwrap());
        fs::write(dir.path().join(PLUGIN_FILE), b"plugin").unwrap();
        assert!(remove_dll(dir.path()).unwrap());
        assert!(!dir.path().join(PLUGIN_FILE).exists());
        assert!(!remove_dll(dir.path()).unwrap());
    }

    #[test]
    fn embeds_the_built_release_plugin() {
        assert!(EMBEDDED_PLUGIN.len() > 1024);
        assert_eq!(&EMBEDDED_PLUGIN[..2], b"MZ");
        let entry = b"hachimi_init_v3";
        assert!(EMBEDDED_PLUGIN
            .windows(entry.len())
            .any(|window| window == entry));
    }

    #[test]
    fn timestamp_stamp_is_digits() {
        let stamp = timestamp_stamp();
        assert!(!stamp.is_empty());
        assert!(stamp.chars().all(|ch| ch.is_ascii_digit()));
    }
}
