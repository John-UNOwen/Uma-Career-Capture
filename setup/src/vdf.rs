use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VdfValue {
    Text(String),
    Object(Vec<(String, VdfValue)>),
}

impl VdfValue {
    #[cfg(test)]
    fn get(&self, key: &str) -> Option<&VdfValue> {
        let VdfValue::Object(entries) = self else {
            return None;
        };
        entries
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    }
}

struct Parser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn skip_space(&mut self) {
        loop {
            let rest = &self.input[self.pos..];
            let trimmed = rest.trim_start();
            self.pos += rest.len() - trimmed.len();
            if self.input[self.pos..].starts_with("//") {
                if let Some(end) = self.input[self.pos..].find('\n') {
                    self.pos += end + 1;
                } else {
                    self.pos = self.input.len();
                }
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn parse_document(&mut self) -> Result<Vec<(String, VdfValue)>, String> {
        let pairs = self.parse_block(true)?;
        self.skip_space();
        if self.pos != self.input.len() {
            return Err("unexpected text after the last block".to_owned());
        }
        Ok(pairs)
    }

    fn parse_block(&mut self, top: bool) -> Result<Vec<(String, VdfValue)>, String> {
        let mut entries = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                None => {
                    if top {
                        return Ok(entries);
                    }
                    return Err("unexpected end of file, missing }".to_owned());
                }
                Some('}') => {
                    if top {
                        return Err("unexpected }".to_owned());
                    }
                    self.bump();
                    return Ok(entries);
                }
                Some('{') => return Err("unexpected { without a key".to_owned()),
                Some(_) => {
                    let key = self.read_token()?;
                    self.skip_space();
                    match self.peek() {
                        Some('{') => {
                            self.bump();
                            let value = self.parse_block(false)?;
                            entries.push((key, VdfValue::Object(value)));
                        }
                        Some('}') | None => {
                            return Err(format!("missing value for {key}"));
                        }
                        Some(_) => {
                            let value = self.read_token()?;
                            entries.push((key, VdfValue::Text(value)));
                        }
                    }
                }
            }
        }
    }

    fn read_token(&mut self) -> Result<String, String> {
        if self.peek() == Some('"') {
            self.read_quoted()
        } else {
            self.read_bare()
        }
    }

    fn read_quoted(&mut self) -> Result<String, String> {
        self.bump();
        let mut value = String::new();
        loop {
            match self.bump() {
                None => return Err("unterminated quoted string".to_owned()),
                Some('"') => return Ok(value),
                Some('\\') => match self.bump() {
                    None => return Err("unterminated escape".to_owned()),
                    Some('\\') => value.push('\\'),
                    Some('"') => value.push('"'),
                    Some('n') => value.push('\n'),
                    Some('t') => value.push('\t'),
                    Some(other) => {
                        value.push('\\');
                        value.push(other);
                    }
                },
                Some(ch) => value.push(ch),
            }
        }
    }

    fn read_bare(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() || matches!(ch, '{' | '}' | '"') {
                break;
            }
            self.bump();
        }
        if self.pos == start {
            return Err("expected a key or value".to_owned());
        }
        Ok(self.input[start..self.pos].to_owned())
    }
}

fn parse_root(text: &str) -> Result<Vec<(String, VdfValue)>, String> {
    Parser::new(text).parse_document()
}

fn find<'a>(entries: &'a [(String, VdfValue)], key: &str) -> Option<&'a VdfValue> {
    entries
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
}

/// Returns the library folders listed in steamapps/libraryfolders.vdf, in file order.
pub fn parse_library_folders(text: &str) -> Result<Vec<PathBuf>, String> {
    let root = parse_root(text)?;
    let Some(section) = find(&root, "libraryfolders") else {
        return Err("libraryfolders.vdf has no libraryfolders section".to_owned());
    };
    let VdfValue::Object(folders) = section else {
        return Err("libraryfolders is not a block".to_owned());
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for (key, value) in folders {
        let path = match value {
            VdfValue::Object(fields) => match find(fields, "path") {
                Some(VdfValue::Text(text)) => Some(text.as_str()),
                _ => None,
            },
            // Older Steam builds stored numbered entries as plain path strings.
            VdfValue::Text(text) if key.chars().all(|ch| ch.is_ascii_digit()) => {
                Some(text.as_str())
            }
            VdfValue::Text(_) => None,
        };
        if let Some(path) = path {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if !paths.iter().any(|existing| same_path(existing, &path)) {
                    paths.push(path);
                }
            }
        }
    }
    Ok(paths)
}

/// Returns the installdir value of an appmanifest_*.acf file.
pub fn parse_app_manifest_installdir(text: &str) -> Result<Option<String>, String> {
    let root = parse_root(text)?;
    let Some(VdfValue::Object(app)) = find(&root, "appstate") else {
        return Ok(None);
    };
    let Some(VdfValue::Text(dir)) = find(app, "installdir") else {
        return Ok(None);
    };
    let trimmed = dir.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = left
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    let right = right
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    left == right
}

/// Finds UmamusumePrettyDerby.exe through an appmanifest in any of the Steam libraries.
pub fn discover_game_dir(steam_root: &Path) -> Result<PathBuf, String> {
    let mut libraries = Vec::new();
    let vdf_path = steam_root.join("steamapps").join("libraryfolders.vdf");
    if vdf_path.is_file() {
        let text = fs::read_to_string(&vdf_path)
            .map_err(|error| format!("Cannot read {}: {error}", vdf_path.display()))?;
        let parsed = parse_library_folders(&text)
            .map_err(|error| format!("Cannot parse {}: {error}", vdf_path.display()))?;
        libraries.extend(parsed);
    }
    if !libraries
        .iter()
        .any(|existing| same_path(existing, steam_root))
    {
        libraries.insert(0, steam_root.to_path_buf());
    }
    if let Some(found) = find_game_in_libraries(&libraries) {
        return Ok(found);
    }
    let list = libraries
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "Could not find Umamusume Pretty Derby in the Steam libraries ({list}). Run setup with --game-dir <folder> where <folder> contains UmamusumePrettyDerby.exe."
    ))
}

pub fn find_game_in_libraries(libraries: &[PathBuf]) -> Option<PathBuf> {
    for library in libraries {
        let steamapps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        let mut manifests: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        let lower = name.to_lowercase();
                        lower.starts_with("appmanifest_") && lower.ends_with(".acf")
                    })
            })
            .collect();
        manifests.sort();
        for manifest in manifests {
            let Ok(text) = fs::read_to_string(&manifest) else {
                continue;
            };
            let Ok(Some(installdir)) = parse_app_manifest_installdir(&text) else {
                continue;
            };
            let candidate = steamapps.join("common").join(installdir);
            if candidate.join("UmamusumePrettyDerby.exe").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_library_folders_with_escaped_paths_and_old_entries() {
        let text = r#"
"libraryfolders"
{
    "0"
    {
        "path"        "C:\\Program Files (x86)\\Steam"
        "label"       ""
        "apps"
        {
            "3224770" "123456789"
        }
    }
    "1"
    {
        "path"        "D:\\Steam Library"
    }
    "ContentStatsID" "999"
    "2" "E:\\OldLibrary"
}
"#;
        let paths = parse_library_folders(text).unwrap();
        assert_eq!(
            paths,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\Steam Library"),
                PathBuf::from(r"E:\OldLibrary"),
            ]
        );
    }

    #[test]
    fn parses_quotes_escapes_and_comments() {
        let text = r#"
// comment line
"libraryfolders"
{
    "path" "F:\\Quoted \"Place\""
    "name" "a//b"
}
"#;
        let root = parse_root(text).unwrap();
        let section = find(&root, "libraryfolders").unwrap();
        assert_eq!(
            section.get("path"),
            Some(&VdfValue::Text(r#"F:\Quoted "Place""#.to_owned()))
        );
        assert_eq!(
            section.get("name"),
            Some(&VdfValue::Text("a//b".to_owned()))
        );
    }

    #[test]
    fn rejects_broken_vdf() {
        assert!(parse_library_folders("libraryfolders { \"0\" { \"path\" }").is_err());
        assert!(parse_library_folders("\"libraryfolders\" \"not a block\"").is_err());
        assert!(parse_root("\"a\" { \"b\" \"c\"").is_err());
        assert!(parse_root("\"a\" { \"b\" \"c\" } }").is_err());
    }

    #[test]
    fn parses_app_manifest_installdir() {
        let text = r#"
"AppState"
{
    "appid"       "3224770"
    "name"        "Umamusume: Pretty Derby"
    "installdir"  "UmamusumePrettyDerby"
    "StateFlags"  "4"
}
"#;
        assert_eq!(
            parse_app_manifest_installdir(text).unwrap(),
            Some("UmamusumePrettyDerby".to_owned())
        );
        assert_eq!(
            parse_app_manifest_installdir("\"Other\" { \"x\" \"y\" }").unwrap(),
            None
        );
        assert!(parse_app_manifest_installdir("\"AppState\" {").is_err());
    }

    #[test]
    fn discovers_the_game_through_a_secondary_steam_library() {
        let steam = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let steamapps = steam.path().join("steamapps");
        fs::create_dir_all(&steamapps).unwrap();
        let escape = |path: &Path| path.display().to_string().replace('\\', "\\\\");
        fs::write(
            steamapps.join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n    \"0\"\n    {{\n        \"path\" \"{}\"\n    }}\n    \"1\"\n    {{\n        \"path\" \"{}\"\n    }}\n}}\n",
                escape(steam.path()),
                escape(second.path())
            ),
        )
        .unwrap();
        let second_apps = second.path().join("steamapps");
        fs::create_dir_all(second_apps.join("common").join("UmamusumePrettyDerby")).unwrap();
        fs::write(
            second_apps
                .join("common")
                .join("UmamusumePrettyDerby")
                .join("UmamusumePrettyDerby.exe"),
            b"MZ",
        )
        .unwrap();
        fs::write(
            second_apps.join("appmanifest_3224770.acf"),
            "\"AppState\"\n{\n    \"appid\" \"3224770\"\n    \"installdir\" \"UmamusumePrettyDerby\"\n}\n",
        )
        .unwrap();
        let found = discover_game_dir(steam.path()).unwrap();
        assert_eq!(
            found,
            second
                .path()
                .join("steamapps")
                .join("common")
                .join("UmamusumePrettyDerby")
        );
    }

    #[test]
    fn ignores_manifests_without_the_game_executable() {
        let library = tempfile::tempdir().unwrap();
        let apps = library.path().join("steamapps");
        fs::create_dir_all(apps.join("common").join("OtherGame")).unwrap();
        fs::write(
            apps.join("appmanifest_1.acf"),
            "\"AppState\" { \"installdir\" \"MissingGame\" }",
        )
        .unwrap();
        fs::write(
            apps.join("appmanifest_2.acf"),
            "\"AppState\" { \"installdir\" \"OtherGame\" }",
        )
        .unwrap();
        assert_eq!(
            find_game_in_libraries(&[library.path().to_path_buf()]),
            None
        );
        assert!(discover_game_dir(library.path()).is_err());
    }
}
