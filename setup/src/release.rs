use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::hachimi;
use crate::hash::{self, Manifests};

pub const REPO: &str = "kairusds/Hachimi-Edge";
pub const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/kairusds/Hachimi-Edge/releases/latest";
pub const STEAM_PROXY_FILE: &str = "cri_mana_vpx.dll";
const USER_AGENT: &str = "career-capture-setup";
const MAX_TEXT_BYTES: u64 = 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const REQUIRED_ASSETS: [&str; 4] = [
    "hachimi.dll",
    "hachimi_installer.exe",
    "sha256.json",
    "blake3.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub assets: Vec<ReleaseAsset>,
}

impl ReleaseInfo {
    pub fn asset(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|asset| asset.name == name)
    }

    pub fn missing_required_assets(&self) -> Vec<&'static str> {
        REQUIRED_ASSETS
            .iter()
            .copied()
            .filter(|name| self.asset(name).is_none())
            .collect()
    }
}

pub fn parse_release(text: &str) -> Result<ReleaseInfo, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("release JSON is invalid: {error}"))?;
    let tag = value
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| "release has no tag_name".to_owned())?
        .to_owned();
    let assets_value = value
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| "release has no assets list".to_owned())?;
    let mut assets = Vec::with_capacity(assets_value.len());
    for asset in assets_value {
        let name = asset
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "release asset has no name".to_owned())?
            .to_owned();
        let url = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("release asset {name} has no browser_download_url"))?
            .to_owned();
        let size = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
        assets.push(ReleaseAsset { name, url, size });
    }
    Ok(ReleaseInfo { tag, assets })
}

fn metadata_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into()
}

fn get_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| format!("GET {url} failed: {error}"))?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_TEXT_BYTES)
        .read_to_string()
        .map_err(|error| format!("Reading {url} failed: {error}"))
}

fn get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("GET {url} failed: {error}"))?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .read_to_vec()
        .map_err(|error| format!("Reading {url} failed: {error}"))
}

pub fn fetch_latest_release() -> Result<ReleaseInfo, String> {
    let agent = metadata_agent();
    let text = get_text(&agent, LATEST_RELEASE_API)?;
    parse_release(&text)
}

pub struct Downloaded {
    pub hachimi_dll: Vec<u8>,
    pub installer_path: PathBuf,
    pub verified: Vec<String>,
}

pub fn download_and_verify(release: &ReleaseInfo, temp_dir: &Path) -> Result<Downloaded, String> {
    let missing = release.missing_required_assets();
    if !missing.is_empty() {
        return Err(format!(
            "Release {} does not contain the expected files: {}.",
            release.tag,
            missing.join(", ")
        ));
    }
    let agent = download_agent();
    let asset_url = |name: &str| -> Result<String, String> {
        release
            .asset(name)
            .map(|asset| asset.url.clone())
            .ok_or_else(|| format!("Release {} has no {name} asset.", release.tag))
    };
    let sha_text = get_text(&agent, &asset_url("sha256.json")?)?;
    let blake_text = get_text(&agent, &asset_url("blake3.json")?)?;
    let manifests = Manifests {
        sha256: hash::parse_manifest(&sha_text)
            .map_err(|error| format!("sha256.json is invalid: {error}"))?,
        blake3: hash::parse_manifest(&blake_text)
            .map_err(|error| format!("blake3.json is invalid: {error}"))?,
    };

    let hachimi_dll = get_bytes(&agent, &asset_url("hachimi.dll")?)?;
    let dll_checks = hash::verify_asset("hachimi.dll", &hachimi_dll, &manifests)?;
    let installer_bytes = get_bytes(&agent, &asset_url("hachimi_installer.exe")?)?;
    let installer_checks =
        hash::verify_asset("hachimi_installer.exe", &installer_bytes, &manifests)?;
    let installer_path = temp_dir.join("hachimi_installer.exe");
    fs::write(&installer_path, &installer_bytes)
        .map_err(|error| format!("Could not write {}: {error}", installer_path.display()))?;
    let verified = vec![
        format!("hachimi.dll ({})", dll_checks.join(" and ")),
        format!("hachimi_installer.exe ({})", installer_checks.join(" and ")),
    ];
    Ok(Downloaded {
        hachimi_dll,
        installer_path,
        verified,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
    OfficialInstaller,
    DirectCopy,
}

pub fn official_installer_args(game_dir: &Path) -> Vec<OsString> {
    vec![
        OsString::from("install"),
        OsString::from("--install-dir"),
        game_dir.as_os_str().to_os_string(),
        OsString::from("--target"),
        OsString::from(STEAM_PROXY_FILE),
    ]
}

pub fn install_hachimi(download: &Downloaded, game_dir: &Path) -> Result<InstallMethod, String> {
    let args = official_installer_args(game_dir);
    let installer_ok = Command::new(&download.installer_path)
        .args(&args)
        .status()
        .is_ok_and(|status| status.success());
    if installer_ok && hachimi::detect(game_dir).is_installed() {
        return Ok(InstallMethod::OfficialInstaller);
    }

    // The Steam guide names the file cri_mana_vpx.dll in the game root, so use that when the
    // official installer cannot finish the job.
    let target = game_dir.join(STEAM_PROXY_FILE);
    fs::write(&target, &download.hachimi_dll)
        .map_err(|error| format!("Could not write {}: {error}", target.display()))?;
    if !hachimi::detect(game_dir).is_installed() {
        return Err(format!(
            "Wrote {}, but no Hachimi DLL was detected in the game folder.",
            target.display()
        ));
    }
    Ok(InstallMethod::DirectCopy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_json_and_reports_missing_assets() {
        let text = r#"{
            "tag_name": "v0.34.3",
            "assets": [
                {"name": "hachimi.dll", "browser_download_url": "https://example.test/hachimi.dll", "size": 29541376},
                {"name": "hachimi_installer.exe", "browser_download_url": "https://example.test/hachimi_installer.exe", "size": 14789632},
                {"name": "sha256.json", "browser_download_url": "https://example.test/sha256.json", "size": 99},
                {"name": "blake3.json", "browser_download_url": "https://example.test/blake3.json", "size": 183}
            ]
        }"#;
        let release = parse_release(text).unwrap();
        assert_eq!(release.tag, "v0.34.3");
        assert_eq!(release.asset("hachimi.dll").unwrap().size, 29541376);
        assert!(release.missing_required_assets().is_empty());

        let partial = r#"{"tag_name": "v1", "assets": [{"name": "hachimi.dll", "browser_download_url": "u"}]}"#;
        let parsed = parse_release(partial).unwrap();
        assert_eq!(
            parsed.missing_required_assets(),
            vec!["hachimi_installer.exe", "sha256.json", "blake3.json"]
        );
        assert!(parse_release("{}").is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn builds_the_documented_installer_command_line() {
        let args = official_installer_args(Path::new(r"C:\Games\Umamusume"));
        assert_eq!(
            args,
            vec![
                OsString::from("install"),
                OsString::from("--install-dir"),
                OsString::from(r"C:\Games\Umamusume"),
                OsString::from("--target"),
                OsString::from("cri_mana_vpx.dll"),
            ]
        );
    }
}
