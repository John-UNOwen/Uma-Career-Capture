use std::path::{Path, PathBuf};

use crate::{platform, vdf};

fn plain_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

pub fn find_game_dir(override_dir: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(dir) = override_dir {
        let canonical = dir
            .canonicalize()
            .map(plain_path)
            .map_err(|error| format!("Cannot open game folder {}: {error}", dir.display()))?;
        if !canonical.is_dir() {
            return Err(format!("{} is not a folder.", canonical.display()));
        }
        let exe = canonical.join("UmamusumePrettyDerby.exe");
        if !exe.is_file() {
            return Err(format!(
                "{} does not contain UmamusumePrettyDerby.exe. Pass the folder that contains the game executable with --game-dir.",
                canonical.display()
            ));
        }
        return Ok(canonical);
    }
    let steam_root = platform::steam_path_from_registry()?;
    let found = vdf::discover_game_dir(&steam_root)?;
    found
        .canonicalize()
        .map(plain_path)
        .map_err(|error| format!("Cannot open game folder {}: {error}", found.display()))
}

pub fn ensure_not_running(game_dir: &Path) -> Result<(), String> {
    match platform::process_in_directory(game_dir, std::process::id())? {
        Some(hit) => Err(format!(
            "Umamusume Pretty Derby is running from {} (process {}). Close the game and run setup again. Nothing was changed.",
            hit.image.display(),
            hit.pid
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_dir_override_requires_the_game_executable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(find_game_dir(Some(dir.path())).is_err());
        std::fs::write(dir.path().join("UmamusumePrettyDerby.exe"), b"MZ").unwrap();
        let found = find_game_dir(Some(dir.path())).unwrap();
        assert_eq!(found, plain_path(dir.path().canonicalize().unwrap()));
        assert!(!found.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\UNC\server\share\game")),
            PathBuf::from(r"\\server\share\game")
        );
    }
}
