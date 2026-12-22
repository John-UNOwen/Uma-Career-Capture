use std::fs;
use std::path::{Path, PathBuf};

use crate::platform;

pub const CANDIDATE_FILES: [&str; 3] = ["cri_mana_vpx.dll", "winhttp.dll", "UnityPlayer.dll"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Official,
    Fork,
    Unknown,
}

impl Variant {
    pub fn label(self) -> &'static str {
        match self {
            Self::Official => "official Hachimi Edge",
            Self::Fork => "Hachimi Edge fork",
            Self::Unknown => "unrecognized Hachimi build",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub path: PathBuf,
    pub variant: Variant,
    pub version: Option<String>,
    pub display: Option<String>,
}

impl Install {
    pub fn describe(&self) -> String {
        let version = self.version.as_deref().unwrap_or("version unknown");
        let mut text = format!(
            "{} {} at {}",
            self.variant.label(),
            version,
            self.path.display()
        );
        if let Some(display) = &self.display {
            text.push_str(&format!(" ({display})"));
        }
        text
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detection {
    pub installs: Vec<Install>,
    pub hachimi_dir_exists: bool,
    pub config_exists: bool,
    pub unreadable: Vec<String>,
}

impl Detection {
    pub fn is_installed(&self) -> bool {
        !self.installs.is_empty()
    }
}

pub fn detect(game_dir: &Path) -> Detection {
    let mut detection = Detection {
        hachimi_dir_exists: game_dir.join("hachimi").is_dir(),
        config_exists: game_dir.join("hachimi").join("config.json").is_file(),
        ..Detection::default()
    };
    for name in CANDIDATE_FILES {
        let path = game_dir.join(name);
        if !path.is_file() {
            continue;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                detection
                    .unreadable
                    .push(format!("Could not read {}: {error}", path.display()));
                continue;
            }
        };
        if let Some(install) = identify(&path, &bytes) {
            detection.installs.push(install);
        }
    }
    detection
}

/// Identifies a Hachimi proxy DLL from its version resource or its compiled marker strings.
fn identify(path: &Path, bytes: &[u8]) -> Option<Install> {
    let version_info = platform::read_version_strings(path);
    let product_is_hachimi = version_info
        .as_ref()
        .and_then(|info| info.product_name.as_deref())
        .is_some_and(|name| name.to_lowercase().contains("hachimi"));
    let has_hachimi_text = contains(bytes, b"Hachimi v")
        || contains(bytes, b"hachimi_init_v3")
        || contains(bytes, b"Hachimi Edge");
    if !product_is_hachimi && !has_hachimi_text {
        return None;
    }
    let display = find_display_version(bytes);
    let resource_version = version_info.as_ref().and_then(|info| {
        info.product_version
            .clone()
            .or_else(|| info.file_version.clone())
    });
    let version = resource_version
        .filter(|value| !value.trim().is_empty())
        .or_else(|| display.as_deref().and_then(version_from_display));
    let variant = if contains(bytes, b"John-UNOwen/Hachimi-Edge-Fast") {
        Variant::Fork
    } else if contains(bytes, b"kairusds/Hachimi-Edge") {
        Variant::Official
    } else {
        Variant::Unknown
    };
    Some(Install {
        path: path.to_path_buf(),
        variant,
        version,
        display,
    })
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn find_display_version(bytes: &[u8]) -> Option<String> {
    let marker = b"Hachimi v";
    let start = bytes
        .windows(marker.len())
        .position(|window| window == marker)?
        + marker.len()
        - 1;
    let mut text = String::new();
    for &byte in &bytes[start..] {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            text.push(char::from(byte));
        } else {
            break;
        }
        if text.len() >= 64 {
            break;
        }
    }
    let trimmed = text.trim_end_matches(['.', '-', '_']);
    (trimmed.len() > 1).then(|| trimmed.to_owned())
}

fn version_from_display(display: &str) -> Option<String> {
    let body = display.strip_prefix('v').unwrap_or(display);
    let version: String = body
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect();
    let version = version.trim_end_matches('.');
    (!version.is_empty()).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_game(files: &[(&str, &[u8])], with_hachimi_dir: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in files {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
        if with_hachimi_dir {
            fs::create_dir_all(dir.path().join("hachimi")).unwrap();
            fs::write(dir.path().join("hachimi").join("config.json"), b"{}").unwrap();
        }
        dir
    }

    #[test]
    fn detects_official_and_fork_candidates() {
        let dir = fake_game(
            &[(
                "cri_mana_vpx.dll",
                b"MZ Hachimi v0.34.3-b38bbf8\0kairusds/Hachimi-Edge\0",
            )],
            true,
        );
        let detection = detect(dir.path());
        assert_eq!(detection.installs.len(), 1);
        let install = &detection.installs[0];
        assert_eq!(install.variant, Variant::Official);
        assert_eq!(install.version.as_deref(), Some("0.34.3"));
        assert_eq!(install.display.as_deref(), Some("v0.34.3-b38bbf8"));
        assert_eq!(install.path, dir.path().join("cri_mana_vpx.dll"));
        assert!(detection.hachimi_dir_exists);
        assert!(detection.config_exists);

        let fork_dir = fake_game(
            &[(
                "winhttp.dll",
                b"Hachimi v0.33.1-d07e1d8\0John-UNOwen/Hachimi-Edge-Fast\0",
            )],
            false,
        );
        let fork = detect(fork_dir.path());
        assert_eq!(fork.installs.len(), 1);
        assert_eq!(fork.installs[0].variant, Variant::Fork);
        assert_eq!(fork.installs[0].version.as_deref(), Some("0.33.1"));
        assert!(!fork.hachimi_dir_exists);
        assert!(!fork.config_exists);
    }

    #[test]
    fn reports_unknown_variant_when_no_repository_marker_matches() {
        let dir = fake_game(&[("cri_mana_vpx.dll", b"Hachimi v0.1-test\0")], false);
        let detection = detect(dir.path());
        assert_eq!(detection.installs.len(), 1);
        assert_eq!(detection.installs[0].variant, Variant::Unknown);
        assert_eq!(detection.installs[0].version.as_deref(), Some("0.1"));
        assert!(detection.installs[0].describe().contains("unrecognized"));
    }

    #[test]
    fn never_treats_game_dlls_as_hachimi() {
        let dir = fake_game(
            &[
                (
                    "UnityPlayer.dll",
                    b"UnityPlayer.dll\0UnityMain\0UnityMain2\0",
                ),
                (
                    "winhttp.dll",
                    b"winhttp.dll\0WinHttpOpen\0WinHttpSendRequest\0",
                ),
            ],
            false,
        );
        let detection = detect(dir.path());
        assert!(!detection.is_installed());
        assert!(detection.installs.is_empty());
    }

    #[test]
    fn fork_marker_wins_when_both_repository_strings_exist() {
        let dir = fake_game(
            &[(
                "cri_mana_vpx.dll",
                b"Hachimi Edge kairusds/Hachimi-Edge John-UNOwen/Hachimi-Edge-Fast",
            )],
            false,
        );
        let detection = detect(dir.path());
        assert_eq!(detection.installs[0].variant, Variant::Fork);
        assert_eq!(detection.installs[0].version, None);
    }

    #[test]
    fn detects_all_hachimi_copies_in_a_stable_order() {
        let dir = fake_game(
            &[
                (
                    "UnityPlayer.dll",
                    b"Hachimi v0.30.0-aaaaaaa kairusds/Hachimi-Edge",
                ),
                (
                    "winhttp.dll",
                    b"Hachimi v0.31.0-bbbbbbb kairusds/Hachimi-Edge",
                ),
            ],
            false,
        );
        let detection = detect(dir.path());
        assert_eq!(detection.installs.len(), 2);
        assert!(detection.installs[0].path.ends_with("winhttp.dll"));
        assert!(detection.installs[1].path.ends_with("UnityPlayer.dll"));
    }
}
