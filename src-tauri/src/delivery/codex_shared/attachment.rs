//! Admission checks for a fresh private daemon whose only thread loader is its TUI.
#[cfg(test)]
use super::policy::ExpectedPolicy;
use super::*;
use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "socket_recovery_tests.rs"]
mod socket_recovery_tests;

/// Recover only a refused, unchanged socket while holding the same startup
/// lock as stock Codex. Live listeners, competing startups, non-socket entries,
/// and ambiguous inspection/connect errors remain untouched.
pub(super) fn recover_stale_socket(path: &Path) -> Result<(), CodexSharedError> {
    if OwnedSocket::existing(path)?.is_none() {
        return Ok(());
    }
    let lock_path = path
        .parent()
        .ok_or_else(|| CodexSharedError::unsupported("Codex socket has no parent directory"))?
        .join("app-server-startup.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|error| {
            CodexSharedError::unsupported(format!("cannot open Codex startup lock: {error}"))
        })?;
    lock.try_lock().map_err(|error| {
        CodexSharedError::unsupported(format!(
            "Codex startup is already in progress or its lock is unavailable: {error}"
        ))
    })?;
    let Some(previous) = OwnedSocket::existing(path)? else {
        return Ok(());
    };
    // A full live accept queue must never block restoration or cancellation.
    // Pending connections are ambiguous and therefore preserve the endpoint.
    let probe = || -> std::io::Result<()> {
        let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
        socket.set_nonblocking(true)?;
        socket.connect(&socket2::SockAddr::unix(path)?)
    };
    match probe() {
        Ok(_) => {
            return Err(CodexSharedError::unsupported(
                "default Codex socket has a live listener; previous generation must exit first",
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(CodexSharedError::unsupported(format!(
                "cannot establish whether the existing Codex socket is stale: {error}"
            )))
        }
    }
    // remove_after_exit rechecks the exact filesystem identity. The refused
    // connection establishes no listener and the native lock excludes rebinds.
    previous.remove_after_exit()
}

/// Resolve the owned home once, then use Codex's ordinary Windows spelling for
/// CODEX_HOME, default-socket byte validation and the proxy's socket argument.
pub(super) fn canonical_home(home: &Path) -> Result<PathBuf, CodexSharedError> {
    let canonical = std::fs::canonicalize(home)
        .map_err(|_| CodexSharedError::unsupported("cannot canonicalize owned Codex home"))?;
    #[cfg(windows)]
    {
        windows_home_spelling(&canonical)
    }
    #[cfg(not(windows))]
    {
        Ok(canonical)
    }
}

#[cfg(windows)]
fn windows_home_spelling(canonical: &Path) -> Result<PathBuf, CodexSharedError> {
    let path = canonical
        .to_str()
        .ok_or_else(|| CodexSharedError::unsupported("canonical Codex home is not valid UTF-8"))?;
    Ok(PathBuf::from(
        crate::utils::fs::strip_windows_verbatim_prefix(path),
    ))
}

/// An observed socket entry belonging to this fresh private owner. Never
/// remove by path alone after exit: another incarnation may have replaced it.
pub(super) struct OwnedSocket {
    path: PathBuf,
    identity: (u64, u64),
}

impl OwnedSocket {
    /// Observe a pre-existing endpoint without claiming it or removing it.
    /// A caller must separately prove quiescence before removing this entry.
    pub(super) fn existing(path: &Path) -> Result<Option<Self>, CodexSharedError> {
        match socket_identity(path) {
            Ok(identity) => Ok(Some(Self {
                path: path.to_owned(),
                identity,
            })),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(CodexSharedError::unsupported(format!(
                "cannot inspect existing Codex socket: {error}"
            ))),
        }
    }

    pub(super) fn capture(path: &Path) -> Result<Self, CodexSharedError> {
        Ok(Self {
            path: path.to_owned(),
            identity: socket_identity(path).map_err(|_| {
                CodexSharedError::unsupported("cannot capture owned Codex socket identity")
            })?,
        })
    }

    /// Caller has joined the daemon and proxy under the generation gate.
    pub(super) fn remove_after_exit(&self) -> Result<(), CodexSharedError> {
        match socket_identity(&self.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Ok(identity) if identity == self.identity => {
                std::fs::remove_file(&self.path).map_err(|_| {
                    CodexSharedError::unsupported("cannot remove exited owner's Codex socket")
                })
            }
            _ => Err(CodexSharedError::unsupported(
                "Codex socket identity changed; replacement retained",
            )),
        }
    }
}

#[cfg(unix)]
fn socket_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_socket() {
        return Err(std::io::Error::other("default socket is not a socket"));
    }
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn socket_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use winapi::um::fileapi::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_TAG_INFO,
    };
    use winapi::um::minwinbase::FileAttributeTagInfo;
    use winapi::um::winbase::GetFileInformationByHandleEx;
    // Windows AF_UNIX endpoints are reparse points. Inspect the entry itself
    // with zero data access; never follow it or open it as a stream transport.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(0x0020_0000 | 0x0200_0000)
        .open(path)?;
    let mut tag = std::mem::MaybeUninit::<FILE_ATTRIBUTE_TAG_INFO>::uninit();
    // SAFETY: owned handle, correctly sized FILE_ATTRIBUTE_TAG_INFO buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle().cast(),
            FileAttributeTagInfo,
            tag.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // IO_REPARSE_TAG_AF_UNIX. Ordinary files and other reparse points must
    // never qualify for socket cleanup, even when connect reports refusal.
    if unsafe { tag.assume_init() }.ReparseTag != 0x8000_0023 {
        return Err(std::io::Error::other("default socket is not a Unix socket"));
    }
    let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: owned file handle and the Win32 BY_HANDLE_FILE_INFORMATION ABI.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), information.as_mut_ptr()) }
        == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: successful GetFileInformationByHandle initialized the structure.
    let information = unsafe { information.assume_init() };
    Ok((
        u64::from(information.dwVolumeSerialNumber),
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow),
    ))
}

#[cfg(not(any(unix, windows)))]
fn socket_identity(_path: &Path) -> std::io::Result<(u64, u64)> {
    Err(std::io::Error::other(
        "local socket identity unsupported on this platform",
    ))
}

/// Codex uses a pathname AF_UNIX socket, including on Windows. Count encoded
/// OS bytes and reserve the terminating NUL; character counts are insufficient.
pub(super) fn default_socket(home: &Path) -> Result<PathBuf, CodexSharedError> {
    let socket = home
        .join("app-server-control")
        .join("app-server-control.sock");
    #[cfg(unix)]
    let capacity = {
        // Only inspect the platform ABI's fixed pathname capacity.
        let address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_path.len()
    };
    #[cfg(windows)]
    let capacity = 108;
    #[cfg(not(any(unix, windows)))]
    let capacity = 104;
    validate_socket_bytes(socket.as_os_str().as_encoded_bytes(), capacity)?;
    Ok(socket)
}

fn validate_socket_bytes(bytes: &[u8], capacity: usize) -> Result<(), CodexSharedError> {
    if bytes.contains(&0) || bytes.len() >= capacity {
        return Err(CodexSharedError::unsupported(format!(
            "canonical default Codex socket needs {} OS bytes; platform requires fewer than {capacity}; managed home relocation is not configured",
            bytes.len()
        )));
    }
    Ok(())
}

pub(super) fn require_local_version(version: &str) -> Result<(), CodexSharedError> {
    let validated = super::super::version::supported_version(&format!("wardian/{version}"))?;
    if validated == "0.154.0-alpha.6" {
        return Ok(());
    }
    let numbers: Vec<u64> = validated
        .split('+')
        .next()
        .unwrap_or_default()
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    if numbers.len() == 3 && (numbers[0], numbers[1], numbers[2]) >= (0, 154, 0) {
        Ok(())
    } else {
        Err(CodexSharedError::unsupported(
            "local Codex daemon requires exact 0.154.0-alpha.6 or stable >=0.154.0 plus actual initialize/direct-input checks",
        ))
    }
}

pub(super) fn child_alive(child: &mut Child) -> Result<(), CodexSharedError> {
    match crate::utils::process::owned_child_exited(child) {
        Ok(false) => Ok(()),
        _ => Err(CodexSharedError::unsupported(
            "captured Codex daemon is no longer alive",
        )),
    }
}

fn loaded_thread(
    result: &Value,
    expected: Option<&str>,
) -> Result<Option<String>, CodexSharedError> {
    // Limit two is sufficient: zero is pending, one may qualify, two or any
    // continuation is ambiguous. Never accept the first page of a larger set.
    let ids = result["data"]
        .as_array()
        .ok_or_else(|| CodexSharedError::unsupported("invalid loaded-thread response"))?;
    if !result.get("nextCursor").is_none_or(Value::is_null) || ids.len() > 1 {
        return Err(CodexSharedError::unsupported(
            "private Codex owner has ambiguous loaded threads",
        ));
    }
    let Some(id) = ids.first() else {
        return Ok(None);
    };
    let id = id
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| CodexSharedError::unsupported("invalid loaded thread identity"))?;
    if expected.is_some_and(|expected| expected != id) {
        return Err(CodexSharedError::unsupported(
            "ordinary TUI loaded an unexpected resume identity",
        ));
    }
    Ok(Some(id.to_owned()))
}

async fn loaded(client: &CodexSharedClient) -> Result<Value, CodexSharedError> {
    client
        .request_with_timeout(
            "thread/loaded/list",
            json!({"limit":2}),
            Duration::from_secs(5),
        )
        .await
}

/// Read the complete private owner's loaded-thread set through its supported API.
pub(super) async fn observed_loaded_thread(
    client: &CodexSharedClient,
    expected: Option<&str>,
) -> Result<Option<String>, CodexSharedError> {
    loaded_thread(&loaded(client).await?, expected)
}

pub(super) async fn require_empty(client: &CodexSharedClient) -> Result<(), CodexSharedError> {
    if loaded_thread(&loaded(client).await?, None)?.is_some() {
        return Err(CodexSharedError::unsupported(
            "fresh Codex owner already has a loaded thread",
        ));
    }
    Ok(())
}

pub(super) async fn require_observed_thread(
    client: &CodexSharedClient,
    id: &str,
) -> Result<(), CodexSharedError> {
    if loaded_thread(&loaded(client).await?, Some(id))?.as_deref() != Some(id) {
        return Err(CodexSharedError::unsupported(
            "observed TUI thread disappeared during attachment",
        ));
    }
    Ok(())
}

pub(super) async fn wait_for_tui_thread<F, Fut>(
    client: &CodexSharedClient,
    expected: Option<&str>,
    child: &mut Child,
    alive: &mut F,
) -> Result<String, CodexSharedError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), CodexSharedError>>,
{
    loop {
        child_alive(child)?;
        alive().await?;
        let result = loaded(client).await?;
        child_alive(child)?;
        alive().await?;
        if let Some(id) = loaded_thread(&result, expected)? {
            return Ok(id);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub(super) async fn inject_initial_context(
    client: &CodexSharedClient,
    id: &str,
    context: &str,
    lease: Option<RecoveryRequestLease<'_>>,
) -> Result<(), CodexSharedError> {
    // This observed ID is not yet a client binding. Acknowledged developer
    // context materializes a fresh rollout without submitting a model turn.
    let result = client
        .attachment_request(
            "thread/inject_items",
            json!({
                "threadId":id,"items":[{"type":"message","role":"developer",
                "content":[{"type":"input_text","text":context}]}]
            }),
            id,
            lease,
            None,
        )
        .await?;
    if result != json!({}) {
        return Err(CodexSharedError::unsupported(
            "unexpected startup context acknowledgement",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn canonical_home_spelling_normalizes_drive_and_unc_without_loss() {
        for (canonical, ordinary) in [
            (r"\\?\C:\owned\codex", r"C:\owned\codex"),
            (r"\\?\UNC\server\share\codex", r"\\server\share\codex"),
            (r"C:\owned\codex", r"C:\owned\codex"),
            (r"\\server\share\codex", r"\\server\share\codex"),
            (r"\\?\C:\owned\é", r"C:\owned\é"),
        ] {
            assert_eq!(
                windows_home_spelling(Path::new(canonical)).unwrap(),
                PathBuf::from(ordinary)
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn default_socket_limit_counts_provider_spelling_without_verbatim_overhead() {
        for ordinary in [r"C:\", r"\\server\share\"] {
            let suffix_bytes = Path::new(ordinary)
                .join("app-server-control")
                .join("app-server-control.sock")
                .as_os_str()
                .as_encoded_bytes()
                .len();
            // Adding a directory adds one separator to the existing suffix.
            let home = PathBuf::from(format!("{ordinary}{}", "a".repeat(106 - suffix_bytes)));
            let text = home.to_str().unwrap();
            let verbatim = if let Some(unc) = text.strip_prefix(r"\\") {
                format!(r"\\?\UNC\{unc}")
            } else {
                format!(r"\\?\{text}")
            };
            assert!(default_socket(Path::new(&verbatim)).is_err());
            let normalized = windows_home_spelling(Path::new(&verbatim)).unwrap();
            let socket = default_socket(&normalized).unwrap();
            assert_eq!(socket.as_os_str().as_encoded_bytes().len(), 107);
            assert_eq!(normalized, home);
            assert!(default_socket(&PathBuf::from(format!("{text}a"))).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn canonical_home_spelling_rejects_unpaired_utf16() {
        use std::os::windows::ffi::OsStringExt;
        let mut units: Vec<u16> = r"\\?\C:\owned\".encode_utf16().collect();
        units.push(0xd800);
        let path = PathBuf::from(std::ffi::OsString::from_wide(&units));
        assert!(windows_home_spelling(&path).is_err());
    }

    #[test]
    fn local_version_rejects_older_shared_owner_versions_and_adjacent_alphas() {
        for version in ["0.154.0-alpha.6", "0.154.0", "0.155.0+build.1", "1.0.0"] {
            assert!(require_local_version(version).is_ok(), "{version}");
        }
        for version in [
            "0.153.4",
            "0.153.99",
            "0.154.0-alpha.7",
            "0.154.0-alpha.6+build",
            "00.154.0",
        ] {
            assert!(require_local_version(version).is_err(), "{version}");
        }
    }

    #[test]
    fn socket_capacity_reserves_nul_and_counts_multibyte_encoding() {
        assert!(validate_socket_bytes(&[b'a'; 107], 108).is_ok());
        assert!(validate_socket_bytes(&[b'a'; 108], 108).is_err());
        assert!(validate_socket_bytes("é".repeat(54).as_bytes(), 108).is_err());
        assert!(validate_socket_bytes(b"a\0b", 108).is_err());
        assert!(validate_socket_bytes(&[b'a'; 104], 104).is_err());
    }

    #[test]
    fn exclusive_membership_rejects_wrong_identity_ambiguity_and_pagination() {
        assert_eq!(
            loaded_thread(&json!({"data":[],"nextCursor":null}), None).unwrap(),
            None
        );
        assert_eq!(
            loaded_thread(&json!({"data":["a"],"nextCursor":null}), Some("a"))
                .unwrap()
                .as_deref(),
            Some("a")
        );
        for result in [
            json!({"data":["b"]}),
            json!({"data":["a","b"]}),
            json!({"data":["a"],"nextCursor":"more"}),
            json!({"data":[null]}),
            json!({}),
        ] {
            assert!(loaded_thread(&result, Some("a")).is_err(), "{result}");
        }
    }

    #[test]
    fn effective_policy_mismatch_never_qualifies_for_binding() {
        let args: Vec<String> = [
            "app-server",
            "-c",
            "model=\"selected\"",
            "-c",
            "approval_policy=\"on-request\"",
            "-c",
            "sandbox_mode=\"workspace-write\"",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let policy = ExpectedPolicy::from_server_args(&args).unwrap();
        let response = json!({"model":"selected", "approvalPolicy":"on-request", "sandbox":{"type":"workspaceWrite"}, "approvalsReviewer":"user"});
        assert!(policy.validate(&response).is_ok());
        for (key, value) in [
            ("model", json!("default")),
            ("approvalPolicy", json!("never")),
            ("sandbox", json!({"type":"dangerFullAccess"})),
            ("sandbox", json!({"type":"readOnly"})),
            ("approvalsReviewer", json!("auto_review")),
        ] {
            let mut changed = response.clone();
            changed[key] = value;
            assert!(policy.validate(&changed).is_err());
        }
        assert!(policy.validate(&json!({})).is_err());
    }

    #[test]
    fn selected_luna_and_low_effort_must_both_match() {
        let args: Vec<String> = [
            "app-server",
            "-c",
            "model=\"gpt-5.6-luna\"",
            "-c",
            "model_reasoning_effort=\"low\"",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let policy = ExpectedPolicy::from_server_args(&args).unwrap();
        assert_eq!(
            policy.background_resume_params("fresh-seed"),
            json!({"threadId":"fresh-seed", "model":"gpt-5.6-luna", "approvalsReviewer":"user",
                "config":{"model_reasoning_effort":"low"}})
        );
        assert!(policy
            .validate(&json!({"model":"gpt-5.6-luna", "reasoningEffort":"low", "approvalsReviewer":"user"}))
            .is_ok());
        for response in [
            json!({"model":"gpt-5.6-luna", "reasoningEffort":"high", "approvalsReviewer":"user"}),
            json!({"model":"unexpected-model", "reasoningEffort":"low", "approvalsReviewer":"user"}),
            json!({"model":"gpt-5.6-luna", "reasoningEffort":null, "approvalsReviewer":"user"}),
            json!({"model":"gpt-5.6-luna", "approvalsReviewer":"user"}),
        ] {
            assert!(policy.validate(&response).is_err());
        }
        assert_eq!(
            ExpectedPolicy::from_server_args(&[])
                .unwrap()
                .background_resume_params("inherit-defaults"),
            json!({"threadId":"inherit-defaults", "approvalsReviewer":"user"})
        );
        let mut inherited = ExpectedPolicy::from_server_args(&[
            "-c".into(),
            "model_reasoning_effort=\"low\"".into(),
        ])
        .unwrap();
        inherited
            .expect_launch_model(Some("historical-model"))
            .unwrap();
        assert!(inherited
            .validate(&json!({"model":"historical-model","reasoningEffort":"low","approvalsReviewer":"user"}))
            .is_ok());
        assert!(inherited
            .validate(
                &json!({"model":"changed-model","reasoningEffort":"low","approvalsReviewer":"user"})
            )
            .is_err());
        assert!(inherited
            .expect_launch_model(Some("changed-model"))
            .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn joined_socket_cleanup_preserves_a_replacement_entry() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        let first = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let owned = OwnedSocket::capture(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let second = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(owned.remove_after_exit().is_err());
        assert!(path.exists());
        drop((first, second));
    }
}
