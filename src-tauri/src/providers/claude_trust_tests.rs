use super::*;
use wardian_core::models::provider::AgentProvider;

fn path_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn canonical_dir(temp: &tempfile::TempDir, name: &str) -> String {
    let dir = temp.path().join(name);
    std::fs::create_dir_all(&dir).expect("create dir");
    // Use the resolved form so the configured path is exactly canonical.
    let real = std::fs::canonicalize(&dir).expect("canonicalize");
    let text = path_string(&real);
    text.strip_prefix(r"\\?\")
        .map(str::to_string)
        .unwrap_or(text)
}

fn add_dir_values(args: &[String]) -> Vec<String> {
    args.windows(2)
        .filter(|pair| pair[0] == "--add-dir")
        .map(|pair| pair[1].clone())
        .collect()
}

#[cfg(windows)]
fn make_link(link: &Path, target: &str) {
    let output = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("mklink");
    assert!(output.status.success(), "create junction");
}

#[cfg(unix)]
fn make_link(link: &Path, target: &str) {
    std::os::unix::fs::symlink(target, link).expect("symlink");
}

/// Remove a link without following it into its target.
fn remove_link(link: &Path) {
    #[cfg(windows)]
    let _ = std::fs::remove_dir(link);
    #[cfg(unix)]
    let _ = std::fs::remove_file(link);
}

#[test]
fn exact_canonical_directory_is_approved() {
    let temp = tempfile::tempdir().expect("temp");
    let configured = canonical_dir(&temp, "notes");
    assert_eq!(classify_directory(&configured), Ok(()));
    let classified = classify_optional_directories(std::slice::from_ref(&configured));
    assert_eq!(classified.approved, vec![configured.clone()]);
    assert!(classified.needs_confirmation.is_empty());

    // Spellings that only resemble the real path fail closed: names keep their
    // whitespace, case and (on Unix) backslashes.
    let padded = format!("{configured} ");
    assert!(classify_optional_directories(&[padded]).approved.is_empty());
    #[cfg(windows)]
    {
        assert_eq!(classify_directory(&format!(r"\\?\{configured}")), Ok(()));
        assert_eq!(
            classify_directory(&configured.to_uppercase()),
            Err(UnapprovedReason::Relocated)
        );
    }
    #[cfg(unix)]
    assert!(!is_exact_real_path(Path::new("/a\\b"), Path::new("/a/b")));
}

#[test]
fn relative_ambiguous_missing_and_file_paths_need_confirmation() {
    let temp = tempfile::tempdir().expect("temp");
    let base = canonical_dir(&temp, "base");
    let file = Path::new(&base).join("file.txt");
    std::fs::write(&file, "x").expect("file");
    let ambiguous = format!("{base}{sep}..{sep}base", sep = std::path::MAIN_SEPARATOR);
    let missing = path_string(&Path::new(&base).join("missing"));

    assert_eq!(
        classify_directory("relative/folder"),
        Err(UnapprovedReason::NotAbsolute)
    );
    assert_eq!(
        classify_directory(&ambiguous),
        Err(UnapprovedReason::Ambiguous)
    );
    // `Path::components` drops these `.` segments; the raw spelling must not.
    let sep = std::path::MAIN_SEPARATOR;
    for dotted in [format!("{base}{sep}.{sep}"), format!("{base}{sep}.")] {
        assert_eq!(
            classify_directory(&dotted),
            Err(UnapprovedReason::Ambiguous),
            "{dotted}"
        );
    }
    let interior = Path::new(&base)
        .parent()
        .map(|parent| format!("{}{sep}.{sep}base", path_string(parent)))
        .expect("parent");
    assert_eq!(
        classify_directory(&interior),
        Err(UnapprovedReason::Ambiguous)
    );
    assert_eq!(
        classify_directory(&missing),
        Err(UnapprovedReason::Unresolvable)
    );
    assert_eq!(
        classify_directory(&path_string(&file)),
        Err(UnapprovedReason::NotDirectory)
    );
}

#[test]
fn linked_directory_needs_confirmation() {
    let temp = tempfile::tempdir().expect("temp");
    let target = canonical_dir(&temp, "real-target");
    let link = Path::new(&canonical_dir(&temp, "parent")).join("linked");
    make_link(&link, &target);
    let result = classify_directory(&path_string(&link));
    remove_link(&link);
    assert_eq!(result, Err(UnapprovedReason::Relocated));
    assert!(Path::new(&target).is_dir(), "link target untouched");
}

#[test]
fn directory_under_a_linked_parent_needs_confirmation() {
    let temp = tempfile::tempdir().expect("temp");
    let target = canonical_dir(&temp, "real-parent");
    std::fs::create_dir_all(Path::new(&target).join("child")).expect("child");
    let link = Path::new(&canonical_dir(&temp, "holder")).join("linked-parent");
    make_link(&link, &target);
    let result = classify_directory(&path_string(&link.join("child")));
    remove_link(&link);
    assert_eq!(result, Err(UnapprovedReason::Relocated));
}

#[test]
fn classification_preserves_order_and_skips_blank_entries() {
    let temp = tempfile::tempdir().expect("temp");
    let a = canonical_dir(&temp, "a");
    let b = canonical_dir(&temp, "b");
    let classified = classify_optional_directories(&[
        b.clone(),
        " ".to_string(),
        "relative".to_string(),
        a.clone(),
    ]);
    assert_eq!(classified.approved, vec![b, a]);
    assert_eq!(classified.needs_confirmation.len(), 1);
    assert_eq!(classified.needs_confirmation[0].path, "relative");
}

#[test]
fn settings_merge_preserves_hooks_and_existing_directories() {
    let existing =
        r#"{"hooks":{"PermissionRequest":[]},"permissions":{"additionalDirectories":["/kept"]}}"#;
    let merged = settings_with_approved_directories(
        Some(existing),
        &["/approved".to_string(), "/kept".to_string()],
    )
    .expect("merge")
    .expect("settings");
    let value: serde_json::Value = serde_json::from_str(&merged).expect("json");
    assert!(value["hooks"]["PermissionRequest"].is_array());
    assert_eq!(
        value["permissions"]["additionalDirectories"],
        serde_json::json!(["/kept", "/approved"])
    );
}

#[test]
fn settings_are_created_only_when_needed() {
    let merged = settings_with_approved_directories(None, &["/approved".to_string()])
        .expect("merge")
        .expect("settings");
    let value: serde_json::Value = serde_json::from_str(&merged).expect("json");
    assert_eq!(
        value["permissions"]["additionalDirectories"],
        serde_json::json!(["/approved"])
    );
    assert_eq!(
        settings_with_approved_directories(None, &[]).expect("none"),
        None
    );
    assert_eq!(
        settings_with_approved_directories(Some("{}"), &[]).expect("unchanged"),
        Some("{}".to_string())
    );
    assert!(settings_with_approved_directories(Some("not json"), &["/a".to_string()]).is_err());
}

#[test]
fn launch_arguments_grant_approved_directory_and_keep_confirmation_for_others() {
    use crate::providers::claude::ClaudeProvider;

    let temp = tempfile::tempdir().expect("temp");
    let approved = canonical_dir(&temp, "configured");
    let config = AgentConfig {
        provider: "claude".to_string(),
        session_id: "agent".to_string(),
        system_include_directories: Some(vec!["/wardian/common".to_string()]),
        include_directories: Some(vec![approved.clone(), "relative/unexpected".to_string()]),
        ..AgentConfig::default()
    };

    let directories = optional_directories_for_launch(&config).expect("claude");
    let launch = launch_config(&config, Some(&directories));
    let added = add_dir_values(&ClaudeProvider::new().get_spawn_args(&launch, false));
    let settings = settings_with_approved_directories(None, &directories.approved)
        .expect("merge")
        .expect("settings");

    assert!(
        added.contains(&"/wardian/common".to_string()),
        "system directory unchanged"
    );
    assert!(
        !added.contains(&approved),
        "approved directory is not an --add-dir"
    );
    assert!(
        added.contains(&"relative/unexpected".to_string()),
        "unapproved directory keeps Claude's prompt"
    );
    let value: serde_json::Value = serde_json::from_str(&settings).expect("json");
    assert_eq!(
        value["permissions"]["additionalDirectories"],
        serde_json::json!([approved.clone()])
    );
    assert_eq!(
        config.include_directories,
        Some(vec![approved, "relative/unexpected".to_string()]),
        "saved config is unchanged"
    );
}

#[test]
fn non_claude_configs_are_not_classified() {
    let codex = AgentConfig {
        provider: "codex".to_string(),
        include_directories: Some(vec!["/anything".to_string()]),
        ..AgentConfig::default()
    };
    assert_eq!(optional_directories_for_launch(&codex), None);
    assert!(matches!(launch_config(&codex, None), Cow::Borrowed(_)));
}
