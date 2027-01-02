//! Private Windows startup paths for the native test launcher.
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

const REPARSE_POINT: u32 = 0x400;

/// The launcher binds both variables to the home it already owns. A broken
/// test binding must not select the user's ordinary provider paths.
pub(crate) fn home() -> Result<Option<PathBuf>, &'static str> {
    let Some(root) = std::env::var_os("WARDIAN_E2E_NATIVE_HOME").map(PathBuf::from) else {
        return Ok(None);
    };
    let app_home = std::env::var_os("WARDIAN_HOME").map(PathBuf::from);
    if app_home.as_deref() != Some(root.as_path())
        || !root.is_absolute()
        || root.components().any(|part| part == Component::ParentDir)
        || !root
            .symlink_metadata()
            .is_ok_and(|entry| entry.is_dir() && entry.file_attributes() & REPARSE_POINT == 0)
    {
        return Err("Invalid native test home binding");
    }
    Ok(Some(root))
}

/// Permit new paths under the bound home, but do not follow fixture junctions
/// or symlinks while deciding which provider directory or file to use.
pub(crate) fn private_path(home: &Path, candidate: PathBuf) -> Option<PathBuf> {
    let mut current = home.to_owned();
    for part in candidate.strip_prefix(home).ok()?.components() {
        let Component::Normal(name) = part else {
            return None;
        };
        current.push(name);
        match current.symlink_metadata() {
            Ok(entry) if entry.file_attributes() & REPARSE_POINT == 0 => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    Some(current)
}
