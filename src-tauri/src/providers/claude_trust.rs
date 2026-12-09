//! Narrow automatic approval of configured optional directories for Claude.
//!
//! Claude Code shows an interactive "Adding a new directory" trust prompt for
//! an untrusted `--add-dir` path, which wedges a managed agent's startup. A
//! directory listed in launch settings under `permissions.additionalDirectories`
//! is granted for that session without the prompt, and without changing
//! Claude's saved trust record.
//!
//! Wardian uses that settings route only for an optional directory the owner
//! configured for this agent (`include_directories`) whose resolved real path
//! is exactly the configured path. Anything else - a relative path, a path with
//! `.` or `..` components, a missing path, a file, or a path that resolves
//! somewhere else through a symlink, junction or short name - stays an
//! `--add-dir` argument, so Claude still asks for confirmation. Wardian never
//! answers that prompt; startup readiness reports it as an action the user must
//! take, so queued work is never typed into it. Wardian-managed system
//! directories and the workspace trust flow are not affected.

use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Component, Path, Prefix};

use wardian_core::models::AgentConfig;

/// How each configured optional directory reaches Claude.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OptionalDirectories {
    /// Exact canonical directories, granted through launch settings.
    pub approved: Vec<String>,
    /// Directories that keep Claude's own confirmation prompt.
    pub needs_confirmation: Vec<UnapprovedDirectory>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnapprovedDirectory {
    pub path: String,
    pub reason: UnapprovedReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnapprovedReason {
    /// The configured path is not absolute.
    NotAbsolute,
    /// The configured path contains `.` or `..` components.
    Ambiguous,
    /// The configured path does not exist or cannot be resolved.
    Unresolvable,
    /// The configured path is not a directory.
    NotDirectory,
    /// The real path differs from the configured path (link, junction,
    /// short name, or a moved directory).
    Relocated,
}

impl UnapprovedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            UnapprovedReason::NotAbsolute => "path is not absolute",
            UnapprovedReason::Ambiguous => "path contains . or .. components",
            UnapprovedReason::Unresolvable => "path cannot be resolved",
            UnapprovedReason::NotDirectory => "path is not a directory",
            UnapprovedReason::Relocated => "real path differs from the configured path",
        }
    }
}

/// The root of a path for comparison. Only spellings of the same root that
/// Windows defines as equivalent compare equal: a verbatim (`\\?\`) and a plain
/// drive or UNC prefix, and drive letters in either case. Every other prefix is
/// compared exactly.
#[derive(Debug, PartialEq, Eq)]
enum RootKey {
    None,
    Disk(u8),
    Unc(OsString, OsString),
    Other(OsString),
}

/// A lossless comparison key: the root plus each native path component,
/// compared byte for byte. Names keep their case, whitespace and any character
/// the platform allows in a name (a Unix name may contain a backslash).
/// Separators and trailing separators carry no name, so they do not count.
/// `None` for paths with `.` or `..`, whose meaning depends on resolution.
fn comparison_key(path: &Path) -> Option<(RootKey, Vec<OsString>)> {
    let mut root = RootKey::None;
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                root = match prefix.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        RootKey::Disk(letter.to_ascii_uppercase())
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        RootKey::Unc(server.to_os_string(), share.to_os_string())
                    }
                    _ => RootKey::Other(prefix.as_os_str().to_os_string()),
                };
            }
            Component::RootDir => {}
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::CurDir | Component::ParentDir => return None,
        }
    }
    Some((root, names))
}

/// Whether `real` (a resolved path) is exactly the `configured` path. Any
/// difference, including case on a case-insensitive volume, fails closed and
/// leaves the directory to Claude's own confirmation.
fn is_exact_real_path(configured: &Path, real: &Path) -> bool {
    match (comparison_key(configured), comparison_key(real)) {
        (Some(configured), Some(real)) => configured == real,
        _ => false,
    }
}

/// Whether the configured spelling contains a `.` or `..` segment anywhere.
/// This inspects the raw text split on the platform's separators, because
/// `Path::components` silently drops interior and trailing `.` segments.
fn has_dot_segment(configured: &str) -> bool {
    configured
        .split(std::path::is_separator)
        .any(|segment| segment == "." || segment == "..")
}

/// Classify one configured optional directory. The path is used exactly as
/// configured, without trimming.
pub fn classify_directory(configured: &str) -> Result<(), UnapprovedReason> {
    let path = Path::new(configured);
    if !path.is_absolute() {
        return Err(UnapprovedReason::NotAbsolute);
    }
    if has_dot_segment(configured) {
        return Err(UnapprovedReason::Ambiguous);
    }
    let real = std::fs::canonicalize(path).map_err(|_| UnapprovedReason::Unresolvable)?;
    if !real.is_dir() {
        return Err(UnapprovedReason::NotDirectory);
    }
    if !is_exact_real_path(path, &real) {
        return Err(UnapprovedReason::Relocated);
    }
    Ok(())
}

/// Classify every configured optional directory, preserving order. Blank
/// entries are skipped; every other entry is classified exactly as configured.
pub fn classify_optional_directories(directories: &[String]) -> OptionalDirectories {
    let mut result = OptionalDirectories::default();
    for directory in directories {
        if directory.trim().is_empty() {
            continue;
        }
        match classify_directory(directory) {
            Ok(()) => result.approved.push(directory.clone()),
            Err(reason) => result.needs_confirmation.push(UnapprovedDirectory {
                path: directory.clone(),
                reason,
            }),
        }
    }
    result
}

/// Classify a Claude agent's configured optional directories for an
/// interactive launch, logging each one that keeps Claude's prompt.
pub fn optional_directories_for_launch(config: &AgentConfig) -> Option<OptionalDirectories> {
    if config.provider != "claude" {
        return None;
    }
    let directories = config.include_directories.as_deref().unwrap_or_default();
    let classified = classify_optional_directories(directories);
    for unapproved in &classified.needs_confirmation {
        crate::utils::logging::log_debug(&format!(
            "[Wardian] Claude optional directory for session {} needs confirmation in Claude: {} ({})",
            config.session_id,
            unapproved.path,
            unapproved.reason.as_str()
        ));
    }
    Some(classified)
}

/// The config to build interactive launch arguments from: approved
/// directories are removed from `--add-dir` because launch settings grant
/// them. The saved config is never modified.
pub fn launch_config<'a>(
    config: &'a AgentConfig,
    directories: Option<&OptionalDirectories>,
) -> Cow<'a, AgentConfig> {
    match directories {
        Some(directories) if !directories.approved.is_empty() => {
            let mut launch = config.clone();
            launch.include_directories = Some(
                directories
                    .needs_confirmation
                    .iter()
                    .map(|unapproved| unapproved.path.clone())
                    .collect(),
            );
            Cow::Owned(launch)
        }
        _ => Cow::Borrowed(config),
    }
}

/// Merge approved directories into Claude launch settings JSON.
///
/// Returns `None` when there is nothing to pass. Existing settings, including
/// any existing `permissions.additionalDirectories`, are preserved.
pub fn settings_with_approved_directories(
    existing: Option<&str>,
    approved: &[String],
) -> Result<Option<String>, String> {
    if approved.is_empty() {
        return Ok(existing.map(str::to_string));
    }
    let mut settings: serde_json::Value = match existing {
        Some(text) => serde_json::from_str(text)
            .map_err(|error| format!("Claude launch settings are not valid JSON: {error}"))?,
        None => serde_json::json!({}),
    };
    let object = settings
        .as_object_mut()
        .ok_or_else(|| "Claude launch settings are not a JSON object".to_string())?;
    let permissions = object
        .entry("permissions")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| "Claude launch settings permissions are not an object".to_string())?;
    let directories = permissions
        .entry("additionalDirectories")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| "Claude additionalDirectories is not an array".to_string())?;
    for directory in approved {
        if !directories
            .iter()
            .any(|value| value.as_str() == Some(directory.as_str()))
        {
            directories.push(serde_json::Value::String(directory.clone()));
        }
    }
    Ok(Some(settings.to_string()))
}

#[cfg(test)]
#[path = "claude_trust_tests.rs"]
mod tests;
