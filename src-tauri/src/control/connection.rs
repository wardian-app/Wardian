//! Control request framing and local peer authorization.
use super::{dispatch_request, error_payload, ControlError};
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use wardian_core::control::ControlRequest;

#[cfg(unix)]
pub(super) fn is_unix_owner_peer(stream: &tokio::net::UnixStream) -> bool {
    // SAFETY: geteuid reads the current effective OS principal.
    let owner = unsafe { libc::geteuid() };
    stream
        .peer_cred()
        .is_ok_and(|credentials| credentials.uid() == owner)
}

pub(super) async fn handle<T>(
    stream: T,
    app: AppHandle,
    is_owner_peer: fn(&T) -> bool,
) -> std::io::Result<()>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;

    let result = match parse_request(&line, || is_owner_peer(reader.get_ref())) {
        Ok(req) => dispatch_request(req, &app).await,
        Err(error) => Err(error),
    };
    let payload = match result {
        Ok(json) => json,
        Err(error) => error_payload(&error)?,
    };
    let stream = reader.get_mut();
    stream.write_all(payload.as_bytes()).await?;
    stream.write_all(b"\n").await?;
    stream.flush().await?;
    Ok(())
}

fn parse_request(
    line: &str,
    is_owner_peer: impl FnOnce() -> bool,
) -> Result<ControlRequest, ControlError> {
    let req = serde_json::from_str::<ControlRequest>(line)
        .map_err(|e| ControlError::bad_request(format!("malformed control request JSON: {e}")))?;
    if matches!(
        req,
        ControlRequest::AgentPauseRecoveryStatus { .. } | ControlRequest::AgentRecoverPause { .. }
    ) && !is_owner_peer()
    {
        return Err(ControlError::coded(
            "pause_recovery_owner_required",
            "Pause recovery requires a local peer with the Desktop owner's OS identity",
        ));
    }
    Ok(req)
}
