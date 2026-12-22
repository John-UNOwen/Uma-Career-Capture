use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(char::from(DIGITS[(byte >> 4) as usize]));
        text.push(char::from(DIGITS[(byte & 0x0f) as usize]));
    }
    text
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

pub fn blake3_hex(bytes: &[u8]) -> String {
    hex_encode(blake3::hash(bytes).as_bytes())
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let actual = sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(format!(
            "SHA-256 mismatch: expected {}, got {actual}",
            expected_hex.trim()
        ))
    }
}

pub fn verify_blake3(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let actual = blake3_hex(bytes);
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(format!(
            "BLAKE3 mismatch: expected {}, got {actual}",
            expected_hex.trim()
        ))
    }
}

pub type Manifest = BTreeMap<String, String>;

pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("manifest is not JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "manifest is not a JSON object".to_owned())?;
    let mut manifest = Manifest::new();
    for (name, entry) in object {
        let hash = entry
            .as_str()
            .ok_or_else(|| format!("manifest entry for {name} is not a string"))?;
        let hash = hash.trim();
        if hash.len() != 64 || !hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!(
                "manifest entry for {name} is not a 64 digit hex hash"
            ));
        }
        manifest.insert(name.clone(), hash.to_ascii_lowercase());
    }
    Ok(manifest)
}

#[derive(Debug, Default)]
pub struct Manifests {
    pub sha256: Manifest,
    pub blake3: Manifest,
}

/// Verifies an asset against every manifest that lists it and fails when neither manifest does.
pub fn verify_asset(
    name: &str,
    bytes: &[u8],
    manifests: &Manifests,
) -> Result<Vec<&'static str>, String> {
    let mut checks = Vec::new();
    if let Some(expected) = manifests.sha256.get(name) {
        verify_sha256(bytes, expected).map_err(|error| format!("{name}: {error}"))?;
        checks.push("sha256.json");
    }
    if let Some(expected) = manifests.blake3.get(name) {
        verify_blake3(bytes, expected).map_err(|error| format!("{name}: {error}"))?;
        checks.push("blake3.json");
    }
    if checks.is_empty() {
        return Err(format!("No hash for {name} in sha256.json or blake3.json"));
    }
    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_known_digests() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            blake3_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        assert!(verify_sha256(
            b"abc",
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        )
        .is_ok());
        assert!(verify_sha256(
            b"abcd",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
        .is_err());
        assert!(verify_blake3(
            b"abc",
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        )
        .is_ok());
        assert!(verify_blake3(b"abc", &"0".repeat(64)).is_err());
    }

    #[test]
    fn parses_and_validates_manifests() {
        let text = "{\"hachimi.dll\":\"52A936E3759660C2650A081D8254DF8F62DA565475424281B6A9103745EBB27C\"}";
        let manifest = parse_manifest(text).unwrap();
        assert_eq!(
            manifest.get("hachimi.dll").map(String::as_str),
            Some("52a936e3759660c2650a081d8254df8f62da565475424281b6a9103745ebb27c")
        );
        assert!(parse_manifest("[]").is_err());
        assert!(parse_manifest("{\"x\": 1}").is_err());
        assert!(parse_manifest("{\"x\": \"abc\"}").is_err());
    }

    #[test]
    fn falls_back_to_blake3_when_sha256_manifest_does_not_list_the_asset() {
        let bytes = b"payload";
        let mut manifests = Manifests::default();
        manifests
            .blake3
            .insert("hachimi.dll".to_owned(), blake3_hex(bytes));
        let checks = verify_asset("hachimi.dll", bytes, &manifests).unwrap();
        assert_eq!(checks, vec!["blake3.json"]);
        assert!(verify_asset("hachimi_installer.exe", bytes, &manifests).is_err());

        manifests
            .sha256
            .insert("hachimi.dll".to_owned(), sha256_hex(bytes));
        let checks = verify_asset("hachimi.dll", bytes, &manifests).unwrap();
        assert_eq!(checks, vec!["sha256.json", "blake3.json"]);
        assert!(verify_asset("hachimi.dll", b"other", &manifests).is_err());
    }
}
