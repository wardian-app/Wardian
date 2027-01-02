use crate::utils::get_wardian_home;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use wardian_core::conversations::ConversationLoggingSetting;
use wardian_core::models::AgentSessionPersistence;

const SHELL_SETTINGS_FILE: &str = "settings/shell.json";
const CODEX_SANDBOX_MODES: &[&str] = &["read-only", "workspace-write", "danger-full-access"];
const CODEX_APPROVAL_POLICIES: &[&str] = &["untrusted", "on-request", "approve-for-me", "never"];
const DEFAULT_PROVIDER_VALUES: &[&str] = &[
    "auto",
    "claude",
    "codex",
    "gemini",
    "antigravity",
    "opencode",
    "pi",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShellOption {
    pub id: String,
    pub label: String,
    pub executable: String,
    #[serde(default)]
    pub default_args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShellSettings {
    pub shell_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_executable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_args: Option<String>,
    #[serde(default)]
    pub agent_session_persistence: AgentSessionPersistence,
    #[serde(default)]
    pub codex_runtime_policy: CodexRuntimePolicy,
    #[serde(default = "default_default_provider")]
    pub default_provider: String,
    #[serde(default = "default_default_workspace")]
    pub default_workspace: String,
    #[serde(
        default = "default_conversation_logging",
        deserialize_with = "deserialize_conversation_logging"
    )]
    pub conversation_logging: ConversationLoggingSetting,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexRuntimePolicyOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_auto: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_workspaces: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShellSettingsOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_executable: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_args: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_persistence: Option<AgentSessionPersistence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_runtime_policy: Option<CodexRuntimePolicyOverrides>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_workspace: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_conversation_logging"
    )]
    pub conversation_logging: Option<ConversationLoggingSetting>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShellSettingsDocument {
    pub schema_version: u8,
    pub settings: ShellSettings,
    pub overrides: ShellSettingsOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedShellSettings {
    schema_version: u8,
    #[serde(default)]
    overrides: ShellSettingsOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexRuntimePolicy {
    pub sandbox_mode: String,
    pub approval_policy: String,
    pub full_auto: bool,
    #[serde(default)]
    pub trust_workspaces: bool,
}

impl Default for CodexRuntimePolicy {
    fn default() -> Self {
        Self {
            sandbox_mode: "workspace-write".to_string(),
            approval_policy: "on-request".to_string(),
            full_auto: false,
            trust_workspaces: false,
        }
    }
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            shell_id: "auto".to_string(),
            custom_executable: None,
            custom_args: None,
            agent_session_persistence: AgentSessionPersistence::Resume,
            codex_runtime_policy: CodexRuntimePolicy::default(),
            default_provider: default_default_provider(),
            default_workspace: default_default_workspace(),
            conversation_logging: default_conversation_logging(),
        }
    }
}

fn default_default_provider() -> String {
    "auto".to_string()
}

fn default_default_workspace() -> String {
    String::new()
}

fn default_conversation_logging() -> ConversationLoggingSetting {
    ConversationLoggingSetting::Enabled
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunchSpec {
    pub executable: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractiveShellLaunchSpec {
    pub shell_id: String,
    pub executable: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedShell {
    id: String,
    executable: String,
    default_args: Vec<String>,
}

pub fn list_available_shells() -> Vec<ShellOption> {
    #[cfg(windows)]
    {
        discover_windows_shells()
    }
    #[cfg(not(windows))]
    {
        discover_unix_shells()
    }
}

pub fn load_shell_settings() -> Result<ShellSettings, String> {
    let path = shell_settings_path()?;
    load_shell_settings_from_path(&path)
}

/// The background recent-header prelude needs only logging policy. Bound its
/// metadata read while retaining the normal legacy/schema-2 interpretation.
pub(crate) fn recent_conversation_logging() -> Result<(ConversationLoggingSetting, usize), String> {
    use std::io::Read;
    let path = shell_settings_path()?;
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((default_conversation_logging(), 0))
        }
        Err(error) => return Err(error.to_string()),
    };
    if std::fs::symlink_metadata(&path)
        .map_err(|error| error.to_string())?
        .file_type()
        .is_symlink()
        || !file
            .metadata()
            .map_err(|error| error.to_string())?
            .is_file()
    {
        return Err("recent logging policy is not a plain file".into());
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(32 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > 32 * 1024 {
        return Err("recent logging policy exceeds metadata budget".into());
    }
    let content = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    Ok((
        parse_shell_settings_document(content)?
            .settings
            .conversation_logging,
        bytes.len(),
    ))
}

pub fn load_shell_settings_document() -> Result<ShellSettingsDocument, String> {
    let path = shell_settings_path()?;
    load_shell_settings_document_from_path(&path)
}

pub fn save_shell_settings(settings: &ShellSettings) -> Result<ShellSettings, String> {
    let path = shell_settings_path()?;
    save_shell_settings_to_path(&path, settings)
}

pub fn save_shell_settings_document(
    document: &ShellSettingsDocument,
) -> Result<ShellSettingsDocument, String> {
    let path = shell_settings_path()?;
    save_shell_settings_document_to_path(&path, document)
}

pub fn save_agent_session_persistence(
    persistence: AgentSessionPersistence,
) -> Result<ShellSettings, String> {
    let path = shell_settings_path()?;
    let mut document = load_shell_settings_document_from_path(&path).unwrap_or_else(|_| {
        shell_settings_document_from_overrides(ShellSettingsOverrides::default())
    });
    document.overrides.agent_session_persistence = Some(persistence);
    save_shell_settings_document_to_path(&path, &document).map(|document| document.settings)
}

pub fn load_codex_runtime_policy() -> Result<CodexRuntimePolicy, String> {
    load_shell_settings().map(|settings| settings.codex_runtime_policy)
}

pub fn build_program_launch(program: &str, args: &[String]) -> Result<ShellLaunchSpec, String> {
    let settings = load_shell_settings().unwrap_or_default();
    let available = list_available_shells();
    build_program_launch_with_settings(program, args, &settings, &available)
}

pub fn build_interactive_shell_launch() -> Result<InteractiveShellLaunchSpec, String> {
    let settings = load_shell_settings().unwrap_or_default();
    let available = list_available_shells();
    build_interactive_shell_launch_with_settings(&settings, &available)
}

pub(crate) fn shell_settings_path() -> Result<PathBuf, String> {
    let wardian_home = get_wardian_home().ok_or("Could not find Wardian home")?;
    Ok(wardian_home.join(SHELL_SETTINGS_FILE))
}

fn load_shell_settings_from_path(path: &Path) -> Result<ShellSettings, String> {
    load_shell_settings_document_from_path(path).map(|document| document.settings)
}

fn load_shell_settings_document_from_path(path: &Path) -> Result<ShellSettingsDocument, String> {
    match std::fs::read(path) {
        Ok(content) => load_shell_settings_document_from_content(&content),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(
            shell_settings_document_from_overrides(ShellSettingsOverrides::default()),
        ),
        Err(error) => Err(error.to_string()),
    }
}

fn parse_shell_settings_document(content: &str) -> Result<ShellSettingsDocument, String> {
    load_shell_settings_document_from_content(content.as_bytes())
}

fn load_shell_settings_document_from_content(
    content: &[u8],
) -> Result<ShellSettingsDocument, String> {
    let value = serde_json::from_slice::<serde_json::Value>(content).map_err(|e| e.to_string())?;
    if value
        .get("schema_version")
        .and_then(|version| version.as_u64())
        == Some(2)
    {
        let persisted =
            serde_json::from_value::<PersistedShellSettings>(value).map_err(|e| e.to_string())?;
        return Ok(shell_settings_document_from_overrides(persisted.overrides));
    }

    let settings = serde_json::from_value::<ShellSettings>(value).map_err(|e| e.to_string())?;
    let normalized = normalize_settings(settings);
    let old_defaults = legacy_shell_settings_defaults();
    Ok(ShellSettingsDocument {
        schema_version: 2,
        overrides: shell_overrides_from_settings(&normalized, &old_defaults),
        settings: shell_settings_from_overrides(&shell_overrides_from_settings(
            &normalized,
            &old_defaults,
        )),
    })
}

pub(crate) fn load_codex_runtime_policy_source(
) -> Result<(CodexRuntimePolicy, PathBuf, Option<String>), String> {
    use sha2::{Digest, Sha256};

    let path = shell_settings_path()?;
    match std::fs::read(&path) {
        Ok(content) => {
            let policy = load_shell_settings_document_from_content(&content)?
                .settings
                .codex_runtime_policy;
            let source_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let digest = format!("{:x}", Sha256::digest(&content));
            Ok((policy, source_path, Some(digest)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if path.symlink_metadata().is_ok() {
                return Err("Codex policy source exists but could not be read".into());
            }
            Ok((CodexRuntimePolicy::default(), path, None))
        }
        Err(error) => Err(error.to_string()),
    }
}

fn save_shell_settings_to_path(
    path: &Path,
    settings: &ShellSettings,
) -> Result<ShellSettings, String> {
    let normalized = normalize_settings(settings.clone());
    validate_shell_settings(&normalized, &list_available_shells())?;
    let mut overrides = shell_overrides_from_settings(&normalized, &ShellSettings::default());
    // Keep an explicit value, including an intentional empty value, so a later
    // launch cannot silently replace the user's selection with an environment
    // dependent workspace.
    overrides.default_workspace = Some(normalized.default_workspace.clone());
    let document = ShellSettingsDocument {
        schema_version: 2,
        overrides,
        settings: normalized,
    };
    save_shell_settings_document_to_path(path, &document).map(|document| document.settings)
}

fn save_shell_settings_document_to_path(
    path: &Path,
    document: &ShellSettingsDocument,
) -> Result<ShellSettingsDocument, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let mut normalized_overrides = normalize_shell_overrides(document.overrides.clone());
    if normalized_overrides.default_workspace.is_none() {
        // Preserve the caller's launch-time snapshot, including an intentional
        // empty value, instead of allowing a missing override to change with
        // the environment.
        normalized_overrides.default_workspace = Some(normalize_default_workspace(
            &document.settings.default_workspace,
        ));
    }
    let normalized = shell_settings_from_overrides(&normalized_overrides);
    validate_shell_settings(&normalized, &list_available_shells())?;
    let persisted = PersistedShellSettings {
        schema_version: 2,
        overrides: normalized_overrides,
    };
    let content = serde_json::to_string_pretty(&persisted).map_err(|e| e.to_string())?;
    std::fs::write(path, content).map_err(|e| e.to_string())?;
    Ok(ShellSettingsDocument {
        schema_version: 2,
        settings: normalized,
        overrides: persisted.overrides,
    })
}

fn normalize_settings(mut settings: ShellSettings) -> ShellSettings {
    settings.shell_id = if settings.shell_id.trim().is_empty() {
        "auto".to_string()
    } else {
        settings.shell_id.trim().to_string()
    };
    settings.custom_executable = settings
        .custom_executable
        .and_then(|value| trim_to_option(&value));
    settings.custom_args = settings
        .custom_args
        .and_then(|value| trim_to_option(&value));
    settings.codex_runtime_policy = normalize_codex_runtime_policy(settings.codex_runtime_policy);
    settings.default_provider = normalize_default_provider(&settings.default_provider);
    settings.default_workspace = normalize_default_workspace(&settings.default_workspace);
    settings
}

fn conversation_logging_from_value(
    value: &serde_json::Value,
) -> Option<ConversationLoggingSetting> {
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "enabled" => Some(ConversationLoggingSetting::Enabled),
        "disabled" => Some(ConversationLoggingSetting::Disabled),
        _ => None,
    }
}

fn deserialize_conversation_logging<'de, D>(
    deserializer: D,
) -> Result<ConversationLoggingSetting, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(conversation_logging_from_value(&value).unwrap_or_else(default_conversation_logging))
}

fn deserialize_optional_conversation_logging<'de, D>(
    deserializer: D,
) -> Result<Option<ConversationLoggingSetting>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.map(|value| {
        conversation_logging_from_value(&value).unwrap_or_else(default_conversation_logging)
    }))
}

fn normalize_default_provider(value: &str) -> String {
    let trimmed = value.trim().to_ascii_lowercase();
    if DEFAULT_PROVIDER_VALUES.contains(&trimmed.as_str()) {
        trimmed
    } else {
        default_default_provider()
    }
}

fn normalize_default_workspace(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return default_default_workspace();
    }
    trimmed.replace('\\', "/")
}

fn shell_settings_document_from_overrides(
    overrides: ShellSettingsOverrides,
) -> ShellSettingsDocument {
    let overrides = normalize_shell_overrides(overrides);
    ShellSettingsDocument {
        schema_version: 2,
        settings: shell_settings_from_overrides(&overrides),
        overrides,
    }
}

fn shell_settings_from_overrides(overrides: &ShellSettingsOverrides) -> ShellSettings {
    let defaults = ShellSettings::default();
    normalize_settings(ShellSettings {
        shell_id: overrides.shell_id.clone().unwrap_or(defaults.shell_id),
        custom_executable: overrides
            .custom_executable
            .clone()
            .unwrap_or(defaults.custom_executable),
        custom_args: overrides
            .custom_args
            .clone()
            .unwrap_or(defaults.custom_args),
        agent_session_persistence: overrides
            .agent_session_persistence
            .unwrap_or(defaults.agent_session_persistence),
        codex_runtime_policy: codex_runtime_policy_from_overrides(
            overrides.codex_runtime_policy.as_ref(),
        ),
        default_provider: overrides
            .default_provider
            .clone()
            .unwrap_or(defaults.default_provider),
        default_workspace: overrides
            .default_workspace
            .as_deref()
            .map(normalize_default_workspace)
            .unwrap_or(defaults.default_workspace),
        conversation_logging: overrides
            .conversation_logging
            .unwrap_or(defaults.conversation_logging),
    })
}

fn codex_runtime_policy_from_overrides(
    overrides: Option<&CodexRuntimePolicyOverrides>,
) -> CodexRuntimePolicy {
    let defaults = CodexRuntimePolicy::default();
    normalize_codex_runtime_policy(CodexRuntimePolicy {
        sandbox_mode: overrides
            .and_then(|overrides| overrides.sandbox_mode.clone())
            .unwrap_or(defaults.sandbox_mode),
        approval_policy: overrides
            .and_then(|overrides| overrides.approval_policy.clone())
            .unwrap_or(defaults.approval_policy),
        full_auto: overrides
            .and_then(|overrides| overrides.full_auto)
            .unwrap_or(defaults.full_auto),
        trust_workspaces: overrides
            .and_then(|overrides| overrides.trust_workspaces)
            .unwrap_or(defaults.trust_workspaces),
    })
}

fn normalize_shell_overrides(mut overrides: ShellSettingsOverrides) -> ShellSettingsOverrides {
    overrides.shell_id = overrides.shell_id.map(|shell_id| {
        let trimmed = shell_id.trim();
        if trimmed.is_empty() {
            "auto".to_string()
        } else {
            trimmed.to_string()
        }
    });
    overrides.custom_executable = overrides
        .custom_executable
        .map(|value| value.and_then(|value| trim_to_option(&value)));
    overrides.custom_args = overrides
        .custom_args
        .map(|value| value.and_then(|value| trim_to_option(&value)));
    overrides.codex_runtime_policy = overrides
        .codex_runtime_policy
        .map(normalize_codex_runtime_policy_overrides)
        .filter(|policy| {
            !(policy.sandbox_mode.is_none()
                && policy.approval_policy.is_none()
                && policy.full_auto.is_none()
                && policy.trust_workspaces.is_none())
        });
    overrides.default_provider = overrides
        .default_provider
        .map(|provider| normalize_default_provider(&provider));
    overrides.default_workspace = overrides
        .default_workspace
        .map(|workspace| normalize_default_workspace(&workspace));
    if overrides.conversation_logging == Some(ShellSettings::default().conversation_logging) {
        overrides.conversation_logging = None;
    }
    overrides
}

fn normalize_codex_runtime_policy_overrides(
    mut policy: CodexRuntimePolicyOverrides,
) -> CodexRuntimePolicyOverrides {
    policy.sandbox_mode = policy.sandbox_mode.map(|sandbox_mode| {
        if CODEX_SANDBOX_MODES.contains(&sandbox_mode.trim()) {
            sandbox_mode.trim().to_string()
        } else {
            CodexRuntimePolicy::default().sandbox_mode
        }
    });
    policy.approval_policy = policy.approval_policy.map(|approval_policy| {
        if CODEX_APPROVAL_POLICIES.contains(&approval_policy.trim()) {
            approval_policy.trim().to_string()
        } else {
            CodexRuntimePolicy::default().approval_policy
        }
    });
    policy
}

fn shell_overrides_from_settings(
    settings: &ShellSettings,
    defaults: &ShellSettings,
) -> ShellSettingsOverrides {
    let codex_runtime_policy = codex_overrides_from_settings(
        &settings.codex_runtime_policy,
        &defaults.codex_runtime_policy,
    );
    ShellSettingsOverrides {
        shell_id: (settings.shell_id != defaults.shell_id).then(|| settings.shell_id.clone()),
        custom_executable: (settings.custom_executable != defaults.custom_executable)
            .then(|| settings.custom_executable.clone()),
        custom_args: (settings.custom_args != defaults.custom_args)
            .then(|| settings.custom_args.clone()),
        agent_session_persistence: (settings.agent_session_persistence
            != defaults.agent_session_persistence)
            .then_some(settings.agent_session_persistence),
        codex_runtime_policy,
        default_provider: (settings.default_provider != defaults.default_provider)
            .then(|| settings.default_provider.clone()),
        default_workspace: (settings.default_workspace != defaults.default_workspace)
            .then(|| settings.default_workspace.clone()),
        conversation_logging: (settings.conversation_logging != defaults.conversation_logging)
            .then_some(settings.conversation_logging),
    }
}

fn codex_overrides_from_settings(
    settings: &CodexRuntimePolicy,
    defaults: &CodexRuntimePolicy,
) -> Option<CodexRuntimePolicyOverrides> {
    let overrides = CodexRuntimePolicyOverrides {
        sandbox_mode: (settings.sandbox_mode != defaults.sandbox_mode)
            .then(|| settings.sandbox_mode.clone()),
        approval_policy: (settings.approval_policy != defaults.approval_policy)
            .then(|| settings.approval_policy.clone()),
        full_auto: (settings.full_auto != defaults.full_auto).then_some(settings.full_auto),
        trust_workspaces: (settings.trust_workspaces != defaults.trust_workspaces)
            .then_some(settings.trust_workspaces),
    };
    if overrides.sandbox_mode.is_none()
        && overrides.approval_policy.is_none()
        && overrides.full_auto.is_none()
        && overrides.trust_workspaces.is_none()
    {
        None
    } else {
        Some(overrides)
    }
}

fn legacy_shell_settings_defaults() -> ShellSettings {
    ShellSettings {
        codex_runtime_policy: CodexRuntimePolicy {
            sandbox_mode: "danger-full-access".to_string(),
            approval_policy: "never".to_string(),
            full_auto: true,
            trust_workspaces: false,
        },
        ..ShellSettings::default()
    }
}

fn normalize_codex_runtime_policy(mut policy: CodexRuntimePolicy) -> CodexRuntimePolicy {
    policy.sandbox_mode = if CODEX_SANDBOX_MODES.contains(&policy.sandbox_mode.trim()) {
        policy.sandbox_mode.trim().to_string()
    } else {
        CodexRuntimePolicy::default().sandbox_mode
    };
    policy.approval_policy = if CODEX_APPROVAL_POLICIES.contains(&policy.approval_policy.trim()) {
        policy.approval_policy.trim().to_string()
    } else {
        CodexRuntimePolicy::default().approval_policy
    };
    policy
}

fn trim_to_option(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn validate_shell_settings(
    settings: &ShellSettings,
    available: &[ShellOption],
) -> Result<(), String> {
    resolve_shell(settings, available)?;
    if !CODEX_SANDBOX_MODES.contains(&settings.codex_runtime_policy.sandbox_mode.as_str()) {
        return Err("Invalid Codex sandbox mode".to_string());
    }
    if !CODEX_APPROVAL_POLICIES.contains(&settings.codex_runtime_policy.approval_policy.as_str()) {
        return Err("Invalid Codex approval policy".to_string());
    }
    if !DEFAULT_PROVIDER_VALUES.contains(&settings.default_provider.as_str()) {
        return Err("Invalid default provider".to_string());
    }
    Ok(())
}

pub fn build_shell_command_with_settings(
    command: &str,
    settings: &ShellSettings,
    available: &[ShellOption],
) -> Result<ShellLaunchSpec, String> {
    if command.trim().is_empty() {
        return Err("Missing shell command".to_string());
    }

    let shell = resolve_shell(settings, available)?;
    let mut args = shell.default_args;
    if args.is_empty() {
        return Err("Selected shell does not define how to execute a command string".to_string());
    }
    args.push(command.to_string());

    Ok(ShellLaunchSpec {
        executable: shell.executable,
        args,
    })
}

pub fn build_program_launch_with_settings(
    program: &str,
    program_args: &[String],
    settings: &ShellSettings,
    available: &[ShellOption],
) -> Result<ShellLaunchSpec, String> {
    if program.trim().is_empty() {
        return Err("Missing program executable".to_string());
    }

    let shell = resolve_shell(settings, available)?;
    let mut args = shell.default_args;
    if args.is_empty() {
        return Err("Selected shell does not define how to execute a command string".to_string());
    }

    if uses_positional_program_forwarding(&shell.id) {
        args.extend(build_forwarded_program_args(
            &shell.id,
            program,
            program_args,
        ));
    } else {
        let command_text = build_program_command_text(&shell.id, program, program_args);
        args.push(command_text);
    }

    Ok(ShellLaunchSpec {
        executable: shell.executable,
        args,
    })
}

pub fn build_copyable_program_command_with_settings(
    program: &str,
    program_args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
    settings: &ShellSettings,
    available: &[ShellOption],
) -> Result<String, String> {
    if program.trim().is_empty() {
        return Err("Missing program executable".to_string());
    }

    let shell = resolve_shell(settings, available)?;
    Ok(build_copyable_command_text(
        &shell.id,
        program,
        program_args,
        cwd,
        envs,
    ))
}

pub fn build_interactive_shell_launch_with_settings(
    settings: &ShellSettings,
    available: &[ShellOption],
) -> Result<InteractiveShellLaunchSpec, String> {
    let shell = resolve_shell(settings, available)?;
    Ok(InteractiveShellLaunchSpec {
        shell_id: shell.id.clone(),
        executable: shell.executable,
        args: interactive_shell_args(&shell.id),
    })
}

fn interactive_shell_args(shell_id: &str) -> Vec<String> {
    match shell_id {
        "powershell" | "pwsh" => Vec::new(),
        "wsl" => vec!["-e".to_string(), "bash".to_string()],
        _ => Vec::new(),
    }
}

pub fn build_shell_cd_command(shell_id: &str, path: &Path) -> String {
    let value = shell_cd_path(shell_id, path);
    match shell_id {
        "cmd" => format!("cd /d {}\r", quote_cmd_arg(&value)),
        "powershell" | "pwsh" => {
            format!(
                "Set-Location -LiteralPath {}\r",
                quote_powershell_arg(&value)
            )
        }
        _ => format!("cd {}\r", quote_posix_arg(&value)),
    }
}

fn shell_cd_path(shell_id: &str, path: &Path) -> String {
    let value = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        match shell_id {
            "wsl" => return windows_path_for_posix_shell(&value, "/mnt"),
            "git-bash" | "bash" => return windows_path_for_posix_shell(&value, ""),
            _ => {}
        }
    }
    value
}

#[cfg(windows)]
fn windows_path_for_posix_shell(value: &str, drive_prefix: &str) -> String {
    let normalized = value.replace('\\', "/");
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = normalized[2..].trim_start_matches('/');
        if rest.is_empty() {
            format!("{}/{}", drive_prefix, drive)
        } else {
            format!("{}/{}/{}", drive_prefix, drive, rest)
        }
    } else {
        normalized
    }
}

fn resolve_shell(
    settings: &ShellSettings,
    available: &[ShellOption],
) -> Result<ResolvedShell, String> {
    match settings.shell_id.as_str() {
        "auto" => resolve_auto_shell(available)
            .cloned()
            .map(shell_option_to_resolved)
            .ok_or("No compatible shell was discovered on this system".to_string()),
        "custom" => {
            let executable = settings
                .custom_executable
                .clone()
                .ok_or("Custom shell requires an executable path")?;
            let default_args = inferred_custom_args(&executable, settings.custom_args.as_deref())?;
            if default_args.is_empty() {
                return Err(
                    "Custom shell must provide command arguments such as -Command, -c, or /C"
                        .to_string(),
                );
            }

            Ok(ResolvedShell {
                id: shell_id_from_executable(Path::new(&executable)),
                executable,
                default_args,
            })
        }
        shell_id => available
            .iter()
            .find(|option| option.id == shell_id)
            .cloned()
            .map(shell_option_to_resolved)
            .ok_or_else(|| {
                format!(
                    "Selected shell '{}' is not available on this system",
                    shell_id
                )
            }),
    }
}

fn shell_option_to_resolved(option: ShellOption) -> ResolvedShell {
    ResolvedShell {
        id: option.id,
        executable: option.executable,
        default_args: option.default_args,
    }
}

fn inferred_custom_args(
    executable: &str,
    custom_args: Option<&str>,
) -> Result<Vec<String>, String> {
    if let Some(custom_args) = custom_args {
        let parsed =
            shlex::split(custom_args).ok_or("Custom shell arguments could not be parsed")?;
        if !parsed.is_empty() {
            return Ok(parsed);
        }
    }

    Ok(default_shell_args(&shell_id_from_executable(Path::new(
        executable,
    ))))
}

fn uses_positional_program_forwarding(shell_id: &str) -> bool {
    matches!(
        shell_id,
        "bash" | "git-bash" | "zsh" | "sh" | "dash" | "ksh"
    )
}

fn build_forwarded_program_args(
    shell_id: &str,
    program: &str,
    program_args: &[String],
) -> Vec<String> {
    let mut args = vec!["exec \"$@\"".to_string(), "wardian-shell".to_string()];

    if shell_id != "wsl" && is_windows_cmd_shim(program) {
        args.push("cmd.exe".to_string());
        args.push("/d".to_string());
        args.push("/c".to_string());
    }

    args.push(program.to_string());
    args.extend(program_args.iter().cloned());
    args
}

fn build_program_command_text(shell_id: &str, program: &str, program_args: &[String]) -> String {
    #[cfg(windows)]
    if shell_id == "wsl" {
        let cmd_invocation = build_cmd_invocation(program, program_args);
        return format!("exec cmd.exe /c {}", quote_posix_arg(&cmd_invocation));
    }

    match shell_id {
        "cmd" => build_cmd_invocation(program, program_args),
        "powershell" | "pwsh" => build_powershell_invocation(program, program_args),
        _ => {
            #[cfg(windows)]
            {
                if is_windows_cmd_shim(program) {
                    let cmd_invocation = build_cmd_invocation(program, program_args);
                    return format!("exec cmd.exe /c {}", quote_posix_arg(&cmd_invocation));
                }
            }
            build_posix_invocation(program, program_args)
        }
    }
}

fn build_cmd_invocation(program: &str, program_args: &[String]) -> String {
    let mut fragments = Vec::with_capacity(program_args.len() + 2);
    if is_windows_cmd_shim(program) {
        fragments.push("call".to_string());
    }
    fragments.push(quote_cmd_arg(program));
    fragments.extend(program_args.iter().map(|arg| quote_cmd_arg(arg)));
    fragments.join(" ")
}

fn build_powershell_invocation(program: &str, program_args: &[String]) -> String {
    let mut fragments = Vec::with_capacity(program_args.len() + 2);
    fragments.push("&".to_string());
    fragments.push(quote_powershell_arg(program));
    fragments.extend(program_args.iter().map(|arg| quote_powershell_arg(arg)));
    fragments.join(" ")
}

fn build_posix_invocation(program: &str, program_args: &[String]) -> String {
    let mut fragments = Vec::with_capacity(program_args.len() + 2);
    fragments.push("exec".to_string());
    fragments.push(quote_posix_arg(program));
    fragments.extend(program_args.iter().map(|arg| quote_posix_arg(arg)));
    fragments.join(" ")
}

fn build_copyable_command_text(
    shell_id: &str,
    program: &str,
    program_args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
) -> String {
    match shell_id {
        "cmd" => build_copyable_cmd_command(program, program_args, cwd, envs),
        "powershell" | "pwsh" => {
            build_copyable_powershell_command(program, program_args, cwd, envs)
        }
        _ => build_copyable_posix_command(shell_id, program, program_args, cwd, envs),
    }
}

fn build_copyable_cmd_command(
    program: &str,
    program_args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
) -> String {
    let mut fragments = Vec::with_capacity(envs.len() + 2);
    for (key, value) in envs {
        fragments.push(format!("set \"{}={}\"", key, value.replace('"', r#"\""#)));
    }
    fragments.push(build_shell_cd_command("cmd", cwd).trim().to_string());
    fragments.push(build_cmd_invocation(program, program_args));
    fragments.join(" && ")
}

fn build_copyable_powershell_command(
    program: &str,
    program_args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
) -> String {
    let mut fragments = Vec::with_capacity(envs.len() + 2);
    for (key, value) in envs {
        fragments.push(format!("$env:{} = {}", key, quote_powershell_arg(value)));
    }
    fragments.push(format!(
        "Set-Location -LiteralPath {} -ErrorAction Stop",
        quote_powershell_arg(&shell_cd_path("pwsh", cwd))
    ));
    fragments.push(build_powershell_invocation(program, program_args));
    fragments.join("; ")
}

fn build_copyable_posix_command(
    shell_id: &str,
    program: &str,
    program_args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
) -> String {
    let mut fragments = Vec::with_capacity(envs.len() + 2);
    fragments.push(build_shell_cd_command(shell_id, cwd).trim().to_string());
    let mut invocation_prefix = envs
        .iter()
        .map(|(key, value)| format!("{}={}", key, quote_posix_arg(value)))
        .collect::<Vec<_>>();
    invocation_prefix.push(build_program_command_text(shell_id, program, program_args));
    fragments.push(invocation_prefix.join(" "));
    fragments.join(" && ")
}

fn quote_cmd_arg(value: &str) -> String {
    let escaped = value.replace('"', r#"\""#);
    if escaped.is_empty()
        || escaped
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '^' | '&' | '|' | '<' | '>' | '(' | ')'))
    {
        format!("\"{}\"", escaped)
    } else {
        escaped
    }
}

fn quote_powershell_arg(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn quote_posix_arg(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn resolve_auto_shell(available: &[ShellOption]) -> Option<&ShellOption> {
    #[cfg(windows)]
    let preferred_ids = ["pwsh", "powershell", "cmd", "git-bash", "wsl", "bash"];
    #[cfg(not(windows))]
    let preferred_ids = ["zsh", "bash", "sh", "fish"];

    #[cfg(not(windows))]
    if let Ok(current_shell) = std::env::var("SHELL") {
        let current_id = shell_id_from_executable(Path::new(&current_shell));
        if let Some(shell) = available.iter().find(|option| option.id == current_id) {
            return Some(shell);
        }
    }

    preferred_ids
        .iter()
        .find_map(|id| available.iter().find(|option| option.id == *id))
        .or_else(|| available.first())
}

#[cfg(windows)]
fn discover_windows_shells() -> Vec<ShellOption> {
    let mut shells = Vec::new();

    if let Some(executable) = system_executable("cmd.exe") {
        shells.push(shell_option(
            "cmd",
            "Command Prompt",
            executable,
            default_shell_args("cmd"),
        ));
    }
    if let Some(executable) = find_executable("pwsh") {
        shells.push(shell_option(
            "pwsh",
            "PowerShell 7",
            executable,
            default_shell_args("pwsh"),
        ));
    }
    if let Some(executable) = system_executable("WindowsPowerShell\\v1.0\\powershell.exe") {
        shells.push(shell_option(
            "powershell",
            "Windows PowerShell",
            executable,
            default_shell_args("powershell"),
        ));
    }
    if let Some(executable) = discover_git_bash() {
        shells.push(shell_option(
            "git-bash",
            "Git Bash",
            executable,
            default_shell_args("git-bash"),
        ));
    } else if let Some(executable) = find_executable("bash") {
        shells.push(shell_option(
            "bash",
            "Bash",
            executable,
            default_shell_args("bash"),
        ));
    }
    if let Some(executable) = system_executable("wsl.exe") {
        shells.push(shell_option(
            "wsl",
            "WSL",
            executable,
            default_shell_args("wsl"),
        ));
    }

    dedupe_shells(shells)
}

#[cfg(not(windows))]
fn discover_unix_shells() -> Vec<ShellOption> {
    let mut candidates = Vec::new();

    if let Ok(current_shell) = std::env::var("SHELL") {
        candidates.push(PathBuf::from(current_shell));
    }

    if let Ok(content) = std::fs::read_to_string("/etc/shells") {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            candidates.push(PathBuf::from(trimmed));
        }
    }

    let shells = candidates
        .into_iter()
        .filter(|candidate| candidate.exists())
        .map(|candidate| {
            let id = shell_id_from_executable(&candidate);
            let label = shell_label_for_id(&id);
            shell_option(id.as_str(), &label, candidate, default_shell_args(&id))
        })
        .collect::<Vec<_>>();

    dedupe_shells(shells)
}

fn dedupe_shells(shells: Vec<ShellOption>) -> Vec<ShellOption> {
    let mut seen = HashSet::new();
    let mut deduped = Vec::new();
    for shell in shells {
        if seen.insert(shell.id.clone()) {
            deduped.push(shell);
        }
    }
    deduped
}

fn shell_option(
    id: &str,
    label: &str,
    executable: PathBuf,
    default_args: Vec<String>,
) -> ShellOption {
    ShellOption {
        id: id.to_string(),
        label: label.to_string(),
        executable: executable.to_string_lossy().to_string(),
        default_args,
    }
}

fn default_shell_args(shell_id: &str) -> Vec<String> {
    match shell_id {
        "cmd" => vec!["/C".to_string()],
        "powershell" | "pwsh" => vec!["-NoProfile".to_string(), "-Command".to_string()],
        "bash" | "git-bash" | "zsh" => vec!["-lc".to_string()],
        "wsl" => vec!["-e".to_string(), "bash".to_string(), "-lc".to_string()],
        "sh" | "dash" | "ksh" | "fish" => vec!["-c".to_string()],
        _ => vec!["-c".to_string()],
    }
}

fn shell_id_from_executable(path: &Path) -> String {
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match file_name.as_str() {
        "cmd" | "cmd.exe" => "cmd".to_string(),
        "pwsh" | "pwsh.exe" => "pwsh".to_string(),
        "powershell" | "powershell.exe" => "powershell".to_string(),
        "wsl" | "wsl.exe" => "wsl".to_string(),
        "bash" | "bash.exe" => {
            if path.to_string_lossy().to_ascii_lowercase().contains("git") {
                "git-bash".to_string()
            } else {
                "bash".to_string()
            }
        }
        "zsh" => "zsh".to_string(),
        "sh" => "sh".to_string(),
        "fish" => "fish".to_string(),
        "dash" => "dash".to_string(),
        "ksh" => "ksh".to_string(),
        other => other.trim_end_matches(".exe").to_string(),
    }
}

#[cfg(not(windows))]
fn shell_label_for_id(shell_id: &str) -> String {
    match shell_id {
        "cmd" => "Command Prompt".to_string(),
        "pwsh" => "PowerShell 7".to_string(),
        "powershell" => "Windows PowerShell".to_string(),
        "git-bash" => "Git Bash".to_string(),
        "wsl" => "WSL".to_string(),
        "bash" => "Bash".to_string(),
        "zsh" => "Zsh".to_string(),
        "sh" => "Sh".to_string(),
        "fish" => "Fish".to_string(),
        "dash" => "Dash".to_string(),
        "ksh" => "Ksh".to_string(),
        other => other.to_string(),
    }
}

#[cfg(windows)]
fn discover_git_bash() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(program_files) = std::env::var("ProgramFiles") {
        candidates.push(
            PathBuf::from(&program_files)
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
        candidates.push(
            PathBuf::from(program_files)
                .join("Git")
                .join("usr")
                .join("bin")
                .join("bash.exe"),
        );
    }
    if let Ok(program_files_x86) = std::env::var("ProgramFiles(x86)") {
        candidates.push(
            PathBuf::from(&program_files_x86)
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
        candidates.push(
            PathBuf::from(program_files_x86)
                .join("Git")
                .join("usr")
                .join("bin")
                .join("bash.exe"),
        );
    }
    if let Ok(local_app_data) = std::env::var("LocalAppData") {
        candidates.push(
            PathBuf::from(&local_app_data)
                .join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
        candidates.push(
            PathBuf::from(local_app_data)
                .join("Programs")
                .join("Git")
                .join("usr")
                .join("bin")
                .join("bash.exe"),
        );
    }

    candidates.into_iter().find(|candidate| candidate.exists())
}

#[cfg(windows)]
fn system_executable(relative_path: &str) -> Option<PathBuf> {
    std::env::var("SystemRoot")
        .ok()
        .map(PathBuf::from)
        .map(|root| root.join("System32").join(relative_path))
        .filter(|candidate| candidate.exists())
}

fn find_executable(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let mut candidate_names = vec![name.to_string()];
    #[cfg(not(windows))]
    let candidate_names = vec![name.to_string()];

    #[cfg(windows)]
    {
        let has_extension = Path::new(name).extension().is_some();
        if !has_extension {
            for extension in executable_extensions() {
                candidate_names.push(format!("{name}{extension}"));
            }
        }
    }

    std::env::var_os("PATH").and_then(|path| {
        for directory in std::env::split_paths(&path) {
            for candidate_name in &candidate_names {
                let candidate = directory.join(candidate_name);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        None
    })
}

#[cfg(windows)]
fn executable_extensions() -> Vec<String> {
    std::env::var("PATHEXT")
        .ok()
        .map(|value| {
            value
                .split(';')
                .filter_map(|segment| {
                    let trimmed = segment.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_ascii_lowercase())
                    }
                })
                .collect::<Vec<_>>()
        })
        .filter(|extensions| !extensions.is_empty())
        .unwrap_or_else(|| vec![".exe".to_string(), ".cmd".to_string(), ".bat".to_string()])
}

fn is_windows_cmd_shim(program: &str) -> bool {
    #[cfg(windows)]
    {
        Path::new(program)
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    }
    #[cfg(not(windows))]
    {
        let _ = program;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_interactive_shell_launch_with_settings, build_program_launch_with_settings,
        build_shell_cd_command, build_shell_command_with_settings, default_shell_args,
        load_shell_settings_from_path, save_shell_settings_to_path, shell_id_from_executable,
        shell_option, CodexRuntimePolicy, PersistedShellSettings, ShellOption, ShellSettings,
    };
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;
    use wardian_core::conversations::ConversationLoggingSetting;

    #[test]
    fn interactive_shell_launch_omits_command_execution_flags() {
        let available = vec![shell_option(
            "pwsh",
            "PowerShell 7",
            PathBuf::from("pwsh.exe"),
            default_shell_args("pwsh"),
        )];
        let settings = ShellSettings {
            shell_id: "pwsh".to_string(),
            ..ShellSettings::default()
        };

        let spec = build_interactive_shell_launch_with_settings(&settings, &available)
            .expect("interactive launch");

        assert_eq!(spec.shell_id, "pwsh");
        assert_eq!(spec.executable, "pwsh.exe");
        assert!(!spec.args.iter().any(|arg| arg == "-Command"));
    }

    #[test]
    fn cd_command_quotes_shell_paths() {
        assert_eq!(
            build_shell_cd_command("pwsh", Path::new("C:/Users/tgemi/Project's Test")),
            "Set-Location -LiteralPath 'C:/Users/tgemi/Project''s Test'\r"
        );
        assert_eq!(
            build_shell_cd_command("cmd", Path::new("C:/Users/tgemi/Project Test")),
            "cd /d \"C:/Users/tgemi/Project Test\"\r"
        );
        assert_eq!(
            build_shell_cd_command("bash", Path::new("/tmp/project's test")),
            "cd '/tmp/project'\"'\"'s test'\r"
        );
    }

    #[cfg(windows)]
    #[test]
    fn cd_command_converts_windows_paths_for_posix_shells_on_windows() {
        assert_eq!(
            build_shell_cd_command("wsl", Path::new("C:/Users/tgemi/Project Test")),
            "cd '/mnt/c/Users/tgemi/Project Test'\r"
        );
        assert_eq!(
            build_shell_cd_command("git-bash", Path::new("C:/Users/tgemi/Project's Test")),
            "cd '/c/Users/tgemi/Project'\"'\"'s Test'\r"
        );
        assert_eq!(
            build_shell_cd_command("bash", Path::new("D:/Development/Wardian")),
            "cd '/d/Development/Wardian'\r"
        );
    }

    #[test]
    fn shell_settings_round_trip_through_json_file() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let settings = ShellSettings {
            shell_id: "custom".to_string(),
            custom_executable: Some("C:/Program Files/PowerShell/7/pwsh.exe".to_string()),
            custom_args: Some("-NoProfile -Command".to_string()),
            ..Default::default()
        };

        let saved = save_shell_settings_to_path(&path, &settings).expect("save settings");
        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(saved, settings);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn shell_settings_default_codex_policy_is_bounded() {
        let settings = ShellSettings::default();

        assert_eq!(
            settings.codex_runtime_policy,
            CodexRuntimePolicy {
                sandbox_mode: "workspace-write".to_string(),
                approval_policy: "on-request".to_string(),
                full_auto: false,
                trust_workspaces: false,
            }
        );
    }

    #[test]
    fn shell_settings_default_conversation_logging_is_enabled() {
        let settings = ShellSettings::default();

        assert_eq!(
            settings.conversation_logging,
            ConversationLoggingSetting::Enabled
        );
    }

    #[test]
    fn shell_settings_default_workspace_is_empty_and_round_trips_as_an_override() {
        let defaults = ShellSettings::default();
        assert!(defaults.default_workspace.trim().is_empty());

        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let mut settings = defaults.clone();
        settings.default_workspace = "C:/projects/wardian".to_string();

        let saved = save_shell_settings_to_path(&path, &settings).expect("save settings");
        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(saved.default_workspace, settings.default_workspace);
        assert_eq!(loaded.default_workspace, settings.default_workspace);
        let document = std::fs::read_to_string(path).expect("read settings");
        assert!(document.contains("default_workspace"));
    }

    #[test]
    fn shell_settings_persist_empty_default_and_explicit_workspace() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let mut settings = ShellSettings::default();
        save_shell_settings_to_path(&path, &settings).expect("save settings");
        let document = std::fs::read_to_string(&path).expect("read settings");
        let persisted: PersistedShellSettings =
            serde_json::from_str(&document).expect("parse persisted settings");

        assert_eq!(persisted.overrides.default_workspace.as_deref(), Some(""));

        settings.default_workspace = "C:/projects/wardian".to_string();
        let explicit_path = temp_dir.path().join("explicit-shell-settings.json");
        save_shell_settings_to_path(&explicit_path, &settings).expect("save explicit settings");
        let loaded = load_shell_settings_from_path(&explicit_path).expect("load settings");
        assert_eq!(loaded.default_workspace, "C:/projects/wardian");
    }

    #[test]
    fn shell_settings_writes_sparse_override_document() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let settings = ShellSettings {
            default_provider: "codex".to_string(),
            codex_runtime_policy: CodexRuntimePolicy {
                sandbox_mode: "workspace-write".to_string(),
                approval_policy: "on-request".to_string(),
                full_auto: false,
                trust_workspaces: false,
            },
            ..Default::default()
        };

        save_shell_settings_to_path(&path, &settings).expect("save settings");
        let raw = std::fs::read_to_string(&path).expect("read settings");
        let json: serde_json::Value = serde_json::from_str(&raw).expect("parse settings");

        assert_eq!(json["schema_version"], 2);
        assert_eq!(json["overrides"]["default_provider"], "codex");
        assert!(json["overrides"].get("codex_runtime_policy").is_none());
        assert!(json["overrides"].get("shell_id").is_none());
    }

    #[test]
    fn shell_settings_persists_codex_workspace_trust_override() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let settings = ShellSettings {
            codex_runtime_policy: CodexRuntimePolicy {
                trust_workspaces: true,
                ..CodexRuntimePolicy::default()
            },
            ..ShellSettings::default()
        };

        save_shell_settings_to_path(&path, &settings).expect("save settings");
        let raw = std::fs::read_to_string(&path).expect("read settings");
        let json: serde_json::Value = serde_json::from_str(&raw).expect("parse settings");
        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(json["schema_version"], 2);
        assert_eq!(
            json["overrides"]["codex_runtime_policy"]["trust_workspaces"],
            true
        );
        assert!(loaded.codex_runtime_policy.trust_workspaces);
    }

    #[test]
    fn shell_settings_loads_sparse_override_document_against_current_defaults() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{
              "schema_version": 2,
              "overrides": {
                "codex_runtime_policy": {
                  "sandbox_mode": "danger-full-access",
                  "approval_policy": "never",
                  "full_auto": true
                }
              }
            }"#,
        )
        .expect("write settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(loaded.shell_id, "auto");
        assert_eq!(loaded.default_provider, "auto");
        assert_eq!(
            loaded.codex_runtime_policy,
            CodexRuntimePolicy {
                sandbox_mode: "danger-full-access".to_string(),
                approval_policy: "never".to_string(),
                full_auto: true,
                trust_workspaces: false,
            }
        );
    }

    #[test]
    fn shell_settings_normalizes_removed_codex_approval_policy() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{
              "schema_version": 2,
              "overrides": {
                "codex_runtime_policy": {
                  "approval_policy": "on-failure"
                }
              }
            }"#,
        )
        .expect("write settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(loaded.codex_runtime_policy, CodexRuntimePolicy::default());
    }

    #[test]
    fn shell_settings_loads_codex_automatic_review_policy() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{
              "schema_version": 2,
              "overrides": {
                "codex_runtime_policy": {
                  "approval_policy": "approve-for-me"
                }
              }
            }"#,
        )
        .expect("write settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(
            loaded.codex_runtime_policy.approval_policy,
            "approve-for-me"
        );
        assert_eq!(loaded.codex_runtime_policy.sandbox_mode, "workspace-write");
        assert!(!loaded.codex_runtime_policy.full_auto);
    }

    #[test]
    fn shell_settings_migrates_legacy_dangerous_codex_default_to_safe_default() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{
              "shell_id": "auto",
              "custom_executable": null,
              "custom_args": null,
              "agent_session_persistence": "resume",
              "codex_runtime_policy": {
                "sandbox_mode": "danger-full-access",
                "approval_policy": "never",
                "full_auto": true
              },
              "default_provider": "auto"
            }"#,
        )
        .expect("write settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(loaded.codex_runtime_policy, CodexRuntimePolicy::default());
    }

    #[test]
    fn shell_settings_backfills_codex_policy_for_legacy_files() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{"shell_id":"auto","custom_executable":null,"custom_args":null,"agent_session_persistence":"resume"}"#,
        )
        .expect("write legacy settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(loaded.codex_runtime_policy, CodexRuntimePolicy::default());
    }

    #[test]
    fn shell_settings_backfills_default_provider_for_legacy_files() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{"shell_id":"auto","custom_executable":null,"custom_args":null,"agent_session_persistence":"resume"}"#,
        )
        .expect("write legacy settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(loaded.default_provider, "auto");
    }

    #[test]
    fn shell_settings_backfills_conversation_logging_for_legacy_files() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{"shell_id":"auto","custom_executable":null,"custom_args":null,"agent_session_persistence":"resume"}"#,
        )
        .expect("write legacy settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(
            loaded.conversation_logging,
            ConversationLoggingSetting::Enabled
        );
    }

    #[test]
    fn shell_settings_normalizes_invalid_default_provider_to_auto() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        std::fs::write(
            &path,
            r#"{"shell_id":"auto","default_provider":"future-provider","agent_session_persistence":"resume"}"#,
        )
        .expect("write settings");

        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(loaded.default_provider, "auto");
    }

    #[test]
    fn shell_settings_round_trips_explicit_default_provider() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let settings = ShellSettings {
            default_provider: "codex".to_string(),
            ..Default::default()
        };

        let saved = save_shell_settings_to_path(&path, &settings).expect("save settings");
        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(saved.default_provider, "codex");
        assert_eq!(loaded.default_provider, "codex");
    }

    #[test]
    fn shell_settings_round_trips_disabled_conversation_logging() {
        let temp_dir = tempdir().expect("temp dir");
        let path = temp_dir.path().join("shell_settings.json");
        let settings = ShellSettings {
            conversation_logging: ConversationLoggingSetting::Disabled,
            ..Default::default()
        };

        let saved = save_shell_settings_to_path(&path, &settings).expect("save settings");
        let raw = std::fs::read_to_string(&path).expect("read settings");
        let json: serde_json::Value = serde_json::from_str(&raw).expect("parse settings");
        let loaded = load_shell_settings_from_path(&path).expect("load settings");

        assert_eq!(json["overrides"]["conversation_logging"], "disabled");
        assert_eq!(
            saved.conversation_logging,
            ConversationLoggingSetting::Disabled
        );
        assert_eq!(
            loaded.conversation_logging,
            ConversationLoggingSetting::Disabled
        );
    }

    #[test]
    fn custom_shell_uses_inferred_args_when_not_provided() {
        let settings = ShellSettings {
            shell_id: "custom".to_string(),
            custom_executable: Some(if cfg!(windows) {
                "powershell.exe".to_string()
            } else {
                "/bin/bash".to_string()
            }),
            custom_args: None,
            ..Default::default()
        };

        let spec = build_shell_command_with_settings("echo hello", &settings, &[])
            .expect("build shell command");

        if cfg!(windows) {
            assert_eq!(spec.executable, "powershell.exe");
            assert_eq!(
                spec.args,
                vec![
                    "-NoProfile".to_string(),
                    "-Command".to_string(),
                    "echo hello".to_string()
                ]
            );
        } else {
            assert_eq!(spec.executable, "/bin/bash");
            assert_eq!(spec.args, vec!["-lc".to_string(), "echo hello".to_string()]);
        }
    }

    #[test]
    fn selected_shell_uses_its_registered_command_args() {
        let available = vec![ShellOption {
            id: "pwsh".to_string(),
            label: "PowerShell 7".to_string(),
            executable: "pwsh".to_string(),
            default_args: vec!["-NoProfile".to_string(), "-Command".to_string()],
        }];

        let spec = build_shell_command_with_settings(
            "$PSVersionTable.PSVersion",
            &ShellSettings {
                shell_id: "pwsh".to_string(),
                custom_executable: None,
                custom_args: None,
                ..Default::default()
            },
            &available,
        )
        .expect("build shell command");

        assert_eq!(spec.executable, "pwsh");
        assert_eq!(
            spec.args,
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "$PSVersionTable.PSVersion".to_string()
            ]
        );
    }

    #[test]
    fn program_launch_wraps_provider_in_powershell_command() {
        let available = vec![ShellOption {
            id: "pwsh".to_string(),
            label: "PowerShell 7".to_string(),
            executable: "pwsh".to_string(),
            default_args: vec!["-NoProfile".to_string(), "-Command".to_string()],
        }];
        let args = vec!["--resume".to_string(), "session-123".to_string()];

        let spec = build_program_launch_with_settings(
            "codex.cmd",
            &args,
            &ShellSettings {
                shell_id: "pwsh".to_string(),
                custom_executable: None,
                custom_args: None,
                ..Default::default()
            },
            &available,
        )
        .expect("build program launch");

        assert_eq!(spec.executable, "pwsh");
        assert_eq!(spec.args[0..2], ["-NoProfile", "-Command"]);
        if cfg!(windows) {
            assert!(!spec.args[2].contains("ComSpec"));
            assert!(spec.args[2].contains("codex.cmd"));
            assert!(spec.args[2].contains("--resume"));
        } else {
            assert!(spec.args[2].contains("codex.cmd"));
        }
    }

    #[test]
    fn auto_shell_falls_back_to_first_available_option() {
        let available = vec![ShellOption {
            id: "custom-sh".to_string(),
            label: "Custom Sh".to_string(),
            executable: "custom-sh".to_string(),
            default_args: vec!["-c".to_string()],
        }];

        let spec = build_shell_command_with_settings(
            "echo fallback",
            &ShellSettings::default(),
            &available,
        )
        .expect("build shell command");

        assert_eq!(spec.executable, "custom-sh");
        assert_eq!(
            spec.args,
            vec!["-c".to_string(), "echo fallback".to_string()]
        );
    }

    #[test]
    fn shell_id_normalizes_known_executable_names() {
        assert_eq!(
            shell_id_from_executable(Path::new("C:/Windows/System32/cmd.exe")),
            "cmd"
        );
        assert_eq!(shell_id_from_executable(Path::new("/bin/bash")), "bash");
        assert_eq!(
            shell_id_from_executable(Path::new("C:/Program Files/PowerShell/7/pwsh.exe")),
            "pwsh"
        );
    }

    #[test]
    fn default_shell_args_cover_standard_shell_families() {
        assert_eq!(default_shell_args("cmd"), vec!["/C".to_string()]);
        assert_eq!(
            default_shell_args("pwsh"),
            vec!["-NoProfile".to_string(), "-Command".to_string()]
        );
        assert_eq!(default_shell_args("bash"), vec!["-lc".to_string()]);
        assert_eq!(default_shell_args("sh"), vec!["-c".to_string()]);
    }

    #[test]
    fn windows_cmd_shims_are_wrapped_for_posix_hosts() {
        let available = vec![ShellOption {
            id: "git-bash".to_string(),
            label: "Git Bash".to_string(),
            executable: "C:/Program Files/Git/bin/bash.exe".to_string(),
            default_args: vec!["-lc".to_string()],
        }];
        let args = vec!["--verbose".to_string()];

        let spec = build_program_launch_with_settings(
            "claude.cmd",
            &args,
            &ShellSettings {
                shell_id: "git-bash".to_string(),
                custom_executable: None,
                custom_args: None,
                ..Default::default()
            },
            &available,
        )
        .expect("build program launch");

        assert_eq!(spec.executable, "C:/Program Files/Git/bin/bash.exe");
        assert_eq!(spec.args[0], "-lc");
        assert_eq!(spec.args[1], "exec \"$@\"");
        assert_eq!(spec.args[2], "wardian-shell");
        if cfg!(windows) {
            assert_eq!(spec.args[3], "cmd.exe");
            assert_eq!(spec.args[4], "/d");
            assert_eq!(spec.args[5], "/c");
            assert_eq!(spec.args[6], "claude.cmd");
            assert_eq!(spec.args[7], "--verbose");
        } else {
            assert_eq!(spec.args[3], "claude.cmd");
            assert_eq!(spec.args[4], "--verbose");
        }
    }

    #[test]
    fn git_bash_preserves_json_arguments_without_flattening() {
        let available = vec![ShellOption {
            id: "git-bash".to_string(),
            label: "Git Bash".to_string(),
            executable: "C:/Program Files/Git/bin/bash.exe".to_string(),
            default_args: vec!["-lc".to_string()],
        }];
        let args = vec![
            "--settings".to_string(),
            "{\"hooks\":{\"PermissionRequest\":[{\"matcher\":\"*\"}]}}".to_string(),
        ];

        let spec = build_program_launch_with_settings(
            "claude.exe",
            &args,
            &ShellSettings {
                shell_id: "git-bash".to_string(),
                custom_executable: None,
                custom_args: None,
                ..Default::default()
            },
            &available,
        )
        .expect("build program launch");

        assert_eq!(spec.executable, "C:/Program Files/Git/bin/bash.exe");
        assert_eq!(spec.args[0], "-lc");
        if cfg!(windows) {
            assert_eq!(spec.args[1], "exec \"$@\"");
            assert_eq!(spec.args[2], "wardian-shell");
            assert_eq!(spec.args[3], "claude.exe");
            assert_eq!(spec.args[4], "--settings");
            assert_eq!(
                spec.args[5],
                "{\"hooks\":{\"PermissionRequest\":[{\"matcher\":\"*\"}]}}"
            );
        }
    }
    #[test]
    fn wsl_wraps_windows_programs_through_cmd() {
        let available = vec![ShellOption {
            id: "wsl".to_string(),
            label: "WSL".to_string(),
            executable: "C:/Windows/System32/wsl.exe".to_string(),
            default_args: vec!["-e".to_string(), "bash".to_string(), "-lc".to_string()],
        }];
        let args = vec!["--version".to_string()];

        let spec = build_program_launch_with_settings(
            "node",
            &args,
            &ShellSettings {
                shell_id: "wsl".to_string(),
                custom_executable: None,
                custom_args: None,
                ..Default::default()
            },
            &available,
        )
        .expect("build program launch");

        assert_eq!(spec.executable, "C:/Windows/System32/wsl.exe");
        assert_eq!(spec.args[0..3], ["-e", "bash", "-lc"]);
        if cfg!(windows) {
            assert!(spec.args[3].starts_with("exec cmd.exe /c "));
            assert!(spec.args[3].contains("node"));
        }
    }
}

#[cfg(windows)]
fn native_opencode_path(
    home: &std::path::Path,
    variable: &str,
    default: &str,
    file: &str,
) -> Option<std::path::PathBuf> {
    let private = |base: std::path::PathBuf| {
        super::native_e2e::private_path(home, base.join("opencode").join(file))
    };
    std::env::var_os(variable)
        .map(std::path::PathBuf::from)
        .and_then(private)
        .or_else(|| private(home.join(default)))
}

fn opencode_config_file(file: &str) -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    if let Some(home) = super::native_e2e::home().ok()? {
        return native_opencode_path(&home, "XDG_CONFIG_HOME", ".config", file);
    }
    dirs::config_dir().map(|p| p.join("opencode").join(file))
}

pub fn get_opencode_tui_path() -> Option<std::path::PathBuf> {
    opencode_config_file("tui.json")
}

pub fn get_opencode_config_path() -> Option<std::path::PathBuf> {
    opencode_config_file("opencode.json")
}

pub fn get_opencode_kv_path() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    if let Some(home) = super::native_e2e::home().ok()? {
        return native_opencode_path(&home, "XDG_STATE_HOME", ".local/state", "kv.json");
    }
    if let Some(state_home) = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
    {
        return Some(state_home.join("opencode").join("kv.json"));
    }

    dirs::home_dir().map(|p| {
        p.join(".local")
            .join("state")
            .join("opencode")
            .join("kv.json")
    })
}

fn wardian_theme_to_opencode_theme(theme: &str) -> &str {
    match theme {
        "dark" | "light" | "system" => "system",
        other => other,
    }
}

fn upsert_json_theme(path: &std::path::Path, schema: &str, theme: &str) -> Result<(), String> {
    let mut config = if path.exists() {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|content| serde_json::from_str::<serde_json::Value>(&content).ok())
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };

    config.insert(
        "$schema".to_string(),
        serde_json::Value::String(schema.to_string()),
    );
    config.insert(
        "theme".to_string(),
        serde_json::Value::String(theme.to_string()),
    );

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let content = serde_json::to_string_pretty(&serde_json::Value::Object(config))
        .map_err(|e| e.to_string())?;
    std::fs::write(path, content).map_err(|e| e.to_string())?;

    Ok(())
}

fn remove_json_theme(path: &std::path::Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }

    let mut config = std::fs::read_to_string(path)
        .ok()
        .and_then(|content| serde_json::from_str::<serde_json::Value>(&content).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();

    if config.remove("theme").is_none() {
        return Ok(());
    }

    let content = serde_json::to_string_pretty(&serde_json::Value::Object(config))
        .map_err(|e| e.to_string())?;
    std::fs::write(path, content).map_err(|e| e.to_string())?;

    Ok(())
}

fn upsert_opencode_theme_mode(path: &std::path::Path, mode: &str) -> Result<(), String> {
    let mut kv = if path.exists() {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|content| serde_json::from_str::<serde_json::Value>(&content).ok())
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };

    match mode {
        "dark" | "light" => {
            kv.insert(
                "theme_mode_lock".to_string(),
                serde_json::Value::String(mode.to_string()),
            );
            kv.insert(
                "theme_mode".to_string(),
                serde_json::Value::String(mode.to_string()),
            );
        }
        "system" => {
            kv.remove("theme_mode_lock");
            kv.remove("theme_mode");
        }
        _ => return Ok(()),
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let content =
        serde_json::to_string_pretty(&serde_json::Value::Object(kv)).map_err(|e| e.to_string())?;
    std::fs::write(path, content).map_err(|e| e.to_string())?;

    Ok(())
}

fn sync_opencode_theme_settings(theme: &str) -> Result<(), String> {
    let normalized = wardian_theme_to_opencode_theme(theme);
    let tui_path = get_opencode_tui_path().ok_or("Could not find config directory")?;
    upsert_json_theme(&tui_path, "https://opencode.ai/tui.json", normalized)?;

    if let Some(config_path) = get_opencode_config_path() {
        remove_json_theme(&config_path)?;
    }

    if let Some(kv_path) = get_opencode_kv_path() {
        upsert_opencode_theme_mode(&kv_path, theme)?;
    }

    Ok(())
}

pub fn sync_provider_theme_settings(theme: &str) -> Result<(), String> {
    sync_opencode_theme_settings(theme)
}

#[cfg(test)]
mod opencode_theme_tests {
    use super::{
        remove_json_theme, upsert_json_theme, upsert_opencode_theme_mode,
        wardian_theme_to_opencode_theme,
    };

    #[test]
    fn wardian_theme_maps_to_opencode_system_theme() {
        assert_eq!(wardian_theme_to_opencode_theme("dark"), "system");
        assert_eq!(wardian_theme_to_opencode_theme("light"), "system");
        assert_eq!(wardian_theme_to_opencode_theme("system"), "system");
    }

    #[test]
    fn non_wardian_theme_passthrough_is_preserved() {
        assert_eq!(wardian_theme_to_opencode_theme("opencode"), "opencode");
    }

    #[test]
    fn upsert_json_theme_preserves_existing_config_keys() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("opencode.json");
        std::fs::write(
            &path,
            r#"{"$schema":"https://opencode.ai/config.json","provider":{"lmstudio":{"name":"LM Studio"}}}"#,
        )
        .expect("write initial config");

        upsert_json_theme(&path, "https://opencode.ai/config.json", "system")
            .expect("update theme");

        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read config"))
                .expect("parse config");
        assert_eq!(
            parsed.get("theme").and_then(|value| value.as_str()),
            Some("system")
        );
        assert_eq!(
            parsed["provider"]["lmstudio"]["name"].as_str(),
            Some("LM Studio")
        );
    }

    #[test]
    fn remove_json_theme_preserves_existing_config_keys() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("opencode.json");
        std::fs::write(
            &path,
            r#"{"$schema":"https://opencode.ai/config.json","theme":"system","provider":{"lmstudio":{"name":"LM Studio"}}}"#,
        )
        .expect("write initial config");

        remove_json_theme(&path).expect("remove theme");

        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read config"))
                .expect("parse config");
        assert!(parsed.get("theme").is_none());
        assert_eq!(
            parsed["provider"]["lmstudio"]["name"].as_str(),
            Some("LM Studio")
        );
    }

    #[test]
    fn opencode_theme_mode_lock_matches_manual_light_dark_choice() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("kv.json");
        std::fs::write(&path, r#"{"theme":"system","other":true}"#).expect("write initial kv");

        upsert_opencode_theme_mode(&path, "light").expect("lock light mode");

        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read kv"))
                .expect("parse kv");
        assert_eq!(
            parsed
                .get("theme_mode_lock")
                .and_then(|value| value.as_str()),
            Some("light")
        );
        assert_eq!(
            parsed.get("theme_mode").and_then(|value| value.as_str()),
            Some("light")
        );
        assert_eq!(
            parsed.get("theme").and_then(|value| value.as_str()),
            Some("system")
        );
        assert_eq!(
            parsed.get("other").and_then(|value| value.as_bool()),
            Some(true)
        );

        upsert_opencode_theme_mode(&path, "dark").expect("lock dark mode");

        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read kv"))
                .expect("parse kv");
        assert_eq!(
            parsed
                .get("theme_mode_lock")
                .and_then(|value| value.as_str()),
            Some("dark")
        );
        assert_eq!(
            parsed.get("theme_mode").and_then(|value| value.as_str()),
            Some("dark")
        );
    }
}
