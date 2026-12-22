use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

pub const PLUGIN_ENTRY: &str = "career_capture.dll";
pub const PLUGIN_CONFIG_FILE: &str = "career_capture.json";
pub const DEFAULT_PLUGIN_CONFIG: &str =
    "{\n  \"enabled\": true,\n  \"output_dir\": \"career_capture\",\n  \"capture_all\": false\n}\n";

#[derive(Debug, PartialEq, Eq)]
pub enum AddChange {
    Created,
    Updated { backup: PathBuf },
    Unchanged,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RemoveChange {
    Missing,
    Removed { backup: PathBuf },
    Unchanged,
}

type ExistingConfig = (Map<String, Value>, String);

fn read_existing(config_path: &Path) -> Result<Option<ExistingConfig>, String> {
    if !config_path.exists() {
        return Ok(None);
    }
    if !config_path.is_file() {
        return Err(format!("{} is not a file.", config_path.display()));
    }
    let text = fs::read_to_string(config_path)
        .map_err(|error| format!("Could not read {}: {error}", config_path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not valid JSON: {error}", config_path.display()))?;
    let Value::Object(object) = value else {
        return Err(format!(
            "{} must contain a JSON object at the top level.",
            config_path.display()
        ));
    };
    Ok(Some((object, text)))
}

fn check_load_libraries_type(
    object: &Map<String, Value>,
    config_path: &Path,
) -> Result<(), String> {
    if let Some(value) = object.get("load_libraries") {
        if !value.is_array() {
            return Err(format!(
                "\"load_libraries\" in {} must be a list of file names.",
                config_path.display()
            ));
        }
    }
    Ok(())
}

/// Checks that an existing config can take the new entry without rewriting anything.
pub fn preflight_add(config_path: &Path) -> Result<(), String> {
    if let Some((object, _)) = read_existing(config_path)? {
        check_load_libraries_type(&object, config_path)?;
    }
    Ok(())
}

pub fn add_plugin(config_path: &Path, stamp: &str) -> Result<AddChange, String> {
    let Some((mut object, original)) = read_existing(config_path)? else {
        if let Some(parent) = config_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
            }
        }
        let mut map = Map::new();
        map.insert(
            "load_libraries".to_owned(),
            Value::Array(vec![Value::String(PLUGIN_ENTRY.to_owned())]),
        );
        write_config(config_path, &Value::Object(map))?;
        return Ok(AddChange::Created);
    };
    check_load_libraries_type(&object, config_path)?;
    if let Some(Value::Array(items)) = object.get("load_libraries") {
        if items
            .iter()
            .any(|item| item.as_str().is_some_and(is_plugin_entry))
        {
            return Ok(AddChange::Unchanged);
        }
    }
    let backup = backup_path(config_path, stamp);
    write_backup(&backup, &original, config_path)?;
    match object.get_mut("load_libraries") {
        Some(Value::Array(items)) => items.push(Value::String(PLUGIN_ENTRY.to_owned())),
        _ => {
            object.insert(
                "load_libraries".to_owned(),
                Value::Array(vec![Value::String(PLUGIN_ENTRY.to_owned())]),
            );
        }
    }
    write_config(config_path, &Value::Object(object))?;
    Ok(AddChange::Updated { backup })
}

pub fn remove_plugin(config_path: &Path, stamp: &str) -> Result<RemoveChange, String> {
    let Some((mut object, original)) = read_existing(config_path)? else {
        return Ok(RemoveChange::Missing);
    };
    check_load_libraries_type(&object, config_path)?;
    let Some(Value::Array(items)) = object.get_mut("load_libraries") else {
        return Ok(RemoveChange::Unchanged);
    };
    let before = items.len();
    items.retain(|item| !item.as_str().is_some_and(is_plugin_entry));
    if items.len() == before {
        return Ok(RemoveChange::Unchanged);
    }
    let backup = backup_path(config_path, stamp);
    write_backup(&backup, &original, config_path)?;
    write_config(config_path, &Value::Object(object))?;
    Ok(RemoveChange::Removed { backup })
}

pub fn ensure_plugin_config(hachimi_dir: &Path) -> Result<bool, String> {
    let path = hachimi_dir.join(PLUGIN_CONFIG_FILE);
    if path.exists() {
        return Ok(false);
    }
    fs::create_dir_all(hachimi_dir)
        .map_err(|error| format!("Could not create {}: {error}", hachimi_dir.display()))?;
    fs::write(&path, DEFAULT_PLUGIN_CONFIG)
        .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    Ok(true)
}

pub fn is_plugin_entry(entry: &str) -> bool {
    entry
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case(PLUGIN_ENTRY))
}

fn backup_path(config_path: &Path, stamp: &str) -> PathBuf {
    let parent = config_path.parent().unwrap_or_else(|| Path::new("."));
    let name = config_path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("config.json"))
        .to_string_lossy();
    let base = format!("{name}.bak-{stamp}");
    let mut candidate = parent.join(&base);
    let mut counter = 1u32;
    while candidate.exists() {
        candidate = parent.join(format!("{base}-{counter}"));
        counter += 1;
    }
    candidate
}

fn write_backup(backup: &Path, original: &str, config_path: &Path) -> Result<(), String> {
    fs::write(backup, original.as_bytes()).map_err(|error| {
        format!(
            "Could not back up {} to {}: {error}",
            config_path.display(),
            backup.display()
        )
    })
}

fn write_config(config_path: &Path, value: &Value) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| format!("Could not encode {}: {error}", config_path.display()))?;
    text.push('\n');
    fs::write(config_path, text)
        .map_err(|error| format!("Could not write {}: {error}", config_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("hachimi").join("config.json")
    }

    fn write_config_file(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn creates_a_minimal_config_when_none_exists() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        let change = add_plugin(&path, "first").unwrap();
        assert_eq!(change, AddChange::Created);
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(keys(&value), vec!["load_libraries"]);
        assert_eq!(value["load_libraries"], json!(["career_capture.dll"]));
        assert!(!path.with_file_name("config.json.bak-first").exists());
    }

    #[test]
    fn adds_once_and_preserves_keys_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        let original = "{\n  \"zeta\": 1,\n  \"alpha\": {\n    \"second\": 2,\n    \"first\": 1\n  },\n  \"load_libraries\": [\n    \"other.dll\"\n  ],\n  \"omega\": true\n}\n";
        write_config_file(&path, original);

        let change = add_plugin(&path, "t1").unwrap();
        let backup = path.with_file_name("config.json.bak-t1");
        assert_eq!(
            change,
            AddChange::Updated {
                backup: backup.clone()
            }
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);

        let updated = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(
            keys(&value),
            vec!["zeta", "alpha", "load_libraries", "omega"]
        );
        assert_eq!(keys(&value["alpha"]), vec!["second", "first"]);
        assert_eq!(
            value["load_libraries"],
            json!(["other.dll", "career_capture.dll"])
        );
        assert_eq!(value["zeta"], json!(1));
        assert_eq!(value["omega"], json!(true));

        let second = add_plugin(&path, "t2").unwrap();
        assert_eq!(second, AddChange::Unchanged);
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
        assert!(!path.with_file_name("config.json.bak-t2").exists());
    }

    #[test]
    fn adds_load_libraries_at_the_end_when_the_key_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        write_config_file(
            &path,
            "{\n  \"debug_mode\": false,\n  \"target_fps\": 60\n}\n",
        );
        add_plugin(&path, "t1").unwrap();
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            keys(&value),
            vec!["debug_mode", "target_fps", "load_libraries"]
        );
        assert_eq!(value["load_libraries"], json!(["career_capture.dll"]));
    }

    #[test]
    fn uninstall_removes_only_the_plugin_entry_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        write_config_file(
            &path,
            "{\n  \"first\": 1,\n  \"load_libraries\": [\n    \"other.dll\",\n    \"hachimi\\\\career_capture.dll\",\n    \"CAREER_CAPTURE.DLL\"\n  ],\n  \"last\": 2\n}\n",
        );
        let change = remove_plugin(&path, "u1").unwrap();
        let backup = path.with_file_name("config.json.bak-u1");
        assert_eq!(
            change,
            RemoveChange::Removed {
                backup: backup.clone()
            }
        );
        assert!(backup.is_file());
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(keys(&value), vec!["first", "load_libraries", "last"]);
        assert_eq!(value["load_libraries"], json!(["other.dll"]));

        let second = remove_plugin(&path, "u2").unwrap();
        assert_eq!(second, RemoveChange::Unchanged);
        assert!(!path.with_file_name("config.json.bak-u2").exists());
    }

    #[test]
    fn uninstall_handles_missing_config_and_missing_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        assert_eq!(remove_plugin(&path, "u1").unwrap(), RemoveChange::Missing);
        write_config_file(&path, "{\"debug_mode\": true}");
        assert_eq!(remove_plugin(&path, "u2").unwrap(), RemoveChange::Unchanged);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"debug_mode\": true}");
    }

    #[test]
    fn invalid_configs_are_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        write_config_file(&path, "{not json");
        assert!(preflight_add(&path).is_err());
        assert!(add_plugin(&path, "t1").is_err());
        assert!(remove_plugin(&path, "u1").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{not json");

        let wrong_type = "{\"load_libraries\": \"career_capture.dll\"}";
        write_config_file(&path, wrong_type);
        assert!(preflight_add(&path).is_err());
        assert!(add_plugin(&path, "t2").is_err());
        assert!(remove_plugin(&path, "u2").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), wrong_type);
    }

    #[test]
    fn writes_default_plugin_config_only_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let hachimi = dir.path().join("hachimi");
        assert!(ensure_plugin_config(&hachimi).unwrap());
        let path = hachimi.join(PLUGIN_CONFIG_FILE);
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            value,
            json!({
                "enabled": true,
                "output_dir": "career_capture",
                "capture_all": false
            })
        );
        assert!(!ensure_plugin_config(&hachimi).unwrap());
        fs::write(&path, "{\"enabled\": false}").unwrap();
        assert!(!ensure_plugin_config(&hachimi).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"enabled\": false}");
    }

    #[test]
    fn backup_names_do_not_overwrite_an_existing_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_path(&dir);
        write_config_file(&path, "{\"a\": 1}");
        let backup = path.with_file_name("config.json.bak-t1");
        fs::write(&backup, "older backup").unwrap();
        add_plugin(&path, "t1").unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "older backup");
        assert_eq!(
            fs::read_to_string(path.with_file_name("config.json.bak-t1-1")).unwrap(),
            "{\"a\": 1}"
        );
    }
}
