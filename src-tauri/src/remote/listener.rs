//! One joined remote listener per desktop runtime.
use super::models::RemoteGatewayConfig;
use axum::Router;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex},
    task::JoinHandle,
};

const INITIAL_BIND_RETRY: Duration = Duration::from_secs(1);
const MAX_BIND_RETRY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct RemoteListener {
    state: Mutex<ListenerState>,
}

#[derive(Default)]
struct ListenerState {
    closed: bool,
    running: Option<RunningListener>,
}

struct RunningListener {
    config: RemoteGatewayConfig,
    bind_failure: watch::Receiver<Option<String>>,
    stop: watch::Sender<bool>,
    task: JoinHandle<Result<(), String>>,
    notice: Option<JoinHandle<()>>,
}

impl Drop for RunningListener {
    fn drop(&mut self) {
        // Cancellation of a settings request must not detach an unowned server.
        self.task.abort();
        if let Some(notice) = &self.notice {
            notice.abort();
        }
    }
}

impl RemoteListener {
    /// Replace the listener. A failed bind owns both recovery and its notice
    /// until replacement or shutdown joins the task.
    pub async fn configure<F>(
        &self,
        config: RemoteGatewayConfig,
        addr: SocketAddr,
        router: Router,
        report_bind_failure: impl FnOnce(String) -> F + Send + 'static,
    ) -> Result<(), String>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut state = self.state.lock().await;
        if state.closed {
            return Err("Remote gateway is shutting down".into());
        }
        if let Some(running) = state.running.as_mut().filter(|running| {
            config.enabled
                && same_binding(&running.config, &config)
                && !*running.stop.borrow()
                && !running.task.is_finished()
        }) {
            // Requests read the client-origin allowlist from the saved
            // configuration, so an allowlist edit needs no new listener and
            // must not drop connected clients.
            running.config = config;
            return Ok(());
        }
        stop_running(&mut state).await?;
        if !config.enabled {
            return Ok(());
        }
        let (listener, failure) = match bind_uninheritable(addr) {
            Ok(listener) => (Some(listener), None),
            Err(error) => (None, Some(bind_error(addr, &error))),
        };
        let (bind_status, bind_failure) = watch::channel(failure.clone());
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let listener = match listener {
                Some(listener) => listener,
                None => tokio::select! {
                    biased;
                    _ = stopping.wait_for(|stop| *stop) => return Ok(()),
                    listener = retry_bind(addr, &bind_status) => listener,
                },
            };
            bind_status.send_replace(None);
            axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = stopping.wait_for(|value| *value).await;
                })
                .await
                .map_err(|error| error.to_string())
        });
        let notice = failure.map(|failure| tokio::spawn(report_bind_failure(failure)));
        state.running = Some(RunningListener {
            config,
            bind_failure,
            stop,
            task,
            notice,
        });
        Ok(())
    }

    /// Read the bind failure for the saved configuration's active retry task.
    pub async fn bind_failure(&self, config: &RemoteGatewayConfig) -> Option<String> {
        let state = self.state.lock().await;
        state
            .running
            .as_ref()
            .filter(|running| running.config == *config && !*running.stop.borrow())
            .and_then(|running| running.bind_failure.borrow().clone())
    }

    /// Fence late startup/settings work and join the task that owns the socket.
    pub async fn shutdown(&self) -> Result<(), String> {
        let mut state = self.state.lock().await;
        state.closed = true;
        stop_running(&mut state).await
    }
}

fn bind_error(addr: SocketAddr, error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::AddrInUse {
        return format!("Loopback port {} is already in use.", addr.port());
    }
    format!("Remote gateway could not bind {addr}. {error}")
}

async fn retry_bind(addr: SocketAddr, status: &watch::Sender<Option<String>>) -> TcpListener {
    let mut delay = INITIAL_BIND_RETRY;
    loop {
        tokio::time::sleep(delay).await;
        match bind_uninheritable(addr) {
            Ok(listener) => return listener,
            Err(error) => {
                status.send_replace(Some(bind_error(addr, &error)));
                delay = (delay * 2).min(MAX_BIND_RETRY);
            }
        }
    }
}

/// Whether two configurations can share one running server. Only the
/// client-origin allowlist may differ: every request that consults it reloads
/// it from storage, and saving revokes authority for removed origins.
fn same_binding(running: &RemoteGatewayConfig, saved: &RemoteGatewayConfig) -> bool {
    let without_allowlist = |config: &RemoteGatewayConfig| RemoteGatewayConfig {
        client_origin_allowlist: Vec::new(),
        ..config.clone()
    };
    without_allowlist(running) == without_allowlist(saved)
}

/// Bind a listening socket that child processes cannot inherit.
///
/// `TcpListener::bind` creates its Windows socket with plain `socket()`, which
/// is inheritable. Every agent, terminal or tool the desktop starts while remote
/// access is enabled would then hold a copy of the listening socket. After the
/// gateway closes its own handle, the port keeps listening with nobody
/// accepting: connections hang without a response, and the next bind by a
/// settings save or a restarted desktop fails with `AddrInUse`. `TcpSocket` is
/// created through `socket2`, which sets `WSA_FLAG_NO_HANDLE_INHERIT` on Windows
/// and close-on-exec on Unix. Everything else matches `TcpListener::bind`:
/// Unix keeps `SO_REUSEADDR`, so recently closed connections do not block a
/// rebind, while Windows leaves it unset because there it lets another socket
/// take over a port still in use; the backlog stays at 128.
fn bind_uninheritable(addr: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    let socket = if addr.is_ipv4() {
        tokio::net::TcpSocket::new_v4()?
    } else {
        tokio::net::TcpSocket::new_v6()?
    };
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(128)
}

async fn stop_running(state: &mut ListenerState) -> Result<(), String> {
    let result =
        if let Some(running) = state.running.as_mut() {
            let _ = running.stop.send(true);
            // Finish the durable local write independently of the HTTP drain
            // deadline, which only bounds requests held open by clients.
            if let Some(notice) = &mut running.notice {
                let _ = notice.await;
                running.notice = None;
            }
            // Retain the slot until joined, including if this caller is cancelled.
            let result =
                match tokio::time::timeout(std::time::Duration::from_secs(2), &mut running.task)
                    .await
                {
                    Ok(result) => result,
                    Err(_) => {
                        running.task.abort();
                        (&mut running.task).await
                    }
                };
            match result {
                Ok(result) => result,
                Err(error) if error.is_cancelled() => Ok(()),
                Err(error) => Err(format!("Remote gateway task failed: {error}")),
            }
        } else {
            Ok(())
        };
    state.running = None;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ignore_bind_failure(_: String) {}

    fn config(port: u16) -> RemoteGatewayConfig {
        RemoteGatewayConfig {
            schema_version: 1,
            enabled: true,
            canonical_origin: "https://wardian.example".into(),
            client_origin_allowlist: Vec::new(),
            loopback_host: "127.0.0.1".into(),
            loopback_port: port,
            gateway_identity_public_key: "test".into(),
            gateway_identity_fingerprint: "test".into(),
        }
    }

    async fn unused_addr() -> SocketAddr {
        tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
    }

    fn health_router() -> Router {
        Router::new().route("/health", axum::routing::get(|| async { "ok" }))
    }

    /// Send one keep-alive request and read its complete 200 response.
    async fn get_health(stream: &mut tokio::net::TcpStream) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        let mut buffer = [0_u8; 512];
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !response.ends_with(b"ok") {
                let read = stream.read(&mut buffer).await.unwrap();
                assert_ne!(
                    read, 0,
                    "the gateway closed the connection without a response"
                );
                response.extend_from_slice(&buffer[..read]);
            }
        })
        .await
        .expect("the gateway accepted the connection but never answered");
        assert!(response.starts_with(b"HTTP/1.1 200"));
    }

    /// Kills the child when the test ends, including on a failed assertion.
    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A process that outlives the settings save, like the agent providers and
    /// terminals the desktop starts while remote access is enabled.
    fn long_lived_child() -> ChildGuard {
        #[cfg(windows)]
        let mut command = {
            let mut command = std::process::Command::new("ping.exe");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = std::process::Command::new("sleep");
            command.arg("60");
            command
        };
        ChildGuard(
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_child_started_while_listening_cannot_hold_the_port_after_a_save() {
        let runtime = RemoteListener::default();
        let addr = unused_addr().await;
        let first = config(addr.port());
        runtime
            .configure(first.clone(), addr, health_router(), ignore_bind_failure)
            .await
            .unwrap();
        // Keep one accepted connection open while the child starts.
        let mut open = tokio::net::TcpStream::connect(addr).await.unwrap();
        get_health(&mut open).await;
        let _child = long_lived_child();

        let mut replacement = first.clone();
        replacement.canonical_origin = "https://new.wardian.example".into();
        runtime
            .configure(
                replacement.clone(),
                addr,
                health_router(),
                ignore_bind_failure,
            )
            .await
            .unwrap();
        let mut fresh = tokio::net::TcpStream::connect(addr).await.unwrap();
        get_health(&mut fresh).await;

        runtime.shutdown().await.unwrap();
        drop(open);
        drop(fresh);
        let _rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
    }

    #[tokio::test]
    async fn allowlist_saves_keep_the_running_server_and_its_clients() {
        let runtime = RemoteListener::default();
        let addr = unused_addr().await;
        let mut settings = config(addr.port());
        runtime
            .configure(settings.clone(), addr, health_router(), ignore_bind_failure)
            .await
            .unwrap();
        let mut connected = tokio::net::TcpStream::connect(addr).await.unwrap();
        get_health(&mut connected).await;

        for origin in ["https://client.example", "https://other.example"] {
            settings.client_origin_allowlist.push(origin.into());
            runtime
                .configure(settings.clone(), addr, health_router(), ignore_bind_failure)
                .await
                .unwrap();
            // A replaced server would close this idle keep-alive connection.
            get_health(&mut connected).await;
        }
        settings.client_origin_allowlist.clear();
        runtime
            .configure(settings.clone(), addr, health_router(), ignore_bind_failure)
            .await
            .unwrap();
        get_health(&mut connected).await;
        assert_eq!(
            runtime.state.lock().await.running.as_ref().unwrap().config,
            settings
        );

        // Any other change still replaces the listener on the same port, which
        // closes the previous server's idle connection.
        settings.canonical_origin = "https://new.wardian.example".into();
        runtime
            .configure(settings, addr, health_router(), ignore_bind_failure)
            .await
            .unwrap();
        let mut buffer = [0_u8; 64];
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tokio::io::AsyncReadExt::read(&mut connected, &mut buffer),
        )
        .await
        .expect("the replaced server closes its idle connection");
        assert!(matches!(read, Ok(0) | Err(_)));
        let mut fresh = tokio::net::TcpStream::connect(addr).await.unwrap();
        get_health(&mut fresh).await;
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn repeated_save_replace_disable_and_exit_release_real_sockets() {
        let runtime = RemoteListener::default();
        let addr = unused_addr().await;
        let first = config(addr.port());
        runtime
            .configure(first.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        runtime
            .configure(first.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        assert!(tokio::net::TcpListener::bind(addr).await.is_err());
        let mut replacement = first.clone();
        replacement.canonical_origin = "https://new.wardian.example".into();
        runtime
            .configure(replacement, addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        assert!(tokio::net::TcpStream::connect(addr).await.is_ok());
        let mut disabled = first.clone();
        disabled.enabled = false;
        runtime
            .configure(disabled, addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        let rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
        drop(rebound);
        runtime
            .configure(first.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        runtime.shutdown().await.unwrap();
        runtime.shutdown().await.unwrap();
        let _rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
        assert!(runtime
            .configure(first, addr, Router::new(), ignore_bind_failure)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn foreign_listener_is_preserved_and_binding_can_retry() {
        let runtime = RemoteListener::default();
        let foreign = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = foreign.local_addr().unwrap();
        let settings = config(addr.port());
        runtime
            .configure(settings.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        assert_eq!(
            runtime.bind_failure(&settings).await.as_deref(),
            Some(format!("Loopback port {} is already in use.", addr.port()).as_str())
        );
        let retry_task_id = async || {
            let state = runtime.state.lock().await;
            state.running.as_ref().unwrap().task.id()
        };
        let original_retry = retry_task_id().await;
        let mut updated = settings.clone();
        updated
            .client_origin_allowlist
            .push("https://client.example".into());
        runtime
            .configure(updated.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        assert_eq!(retry_task_id().await, original_retry);
        assert_eq!(runtime.bind_failure(&settings).await, None);
        assert!(runtime.bind_failure(&updated).await.is_some());
        assert!(tokio::net::TcpStream::connect(addr).await.is_ok());
        drop(foreign);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while tokio::net::TcpStream::connect(addr).await.is_err() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the configured gateway should recover without another save");
        assert_eq!(runtime.bind_failure(&updated).await, None);
        runtime.shutdown().await.unwrap();
        let _rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn disabling_remote_access_cancels_a_pending_bind_retry() {
        let runtime = RemoteListener::default();
        let foreign = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = foreign.local_addr().unwrap();
        let mut settings = config(addr.port());
        runtime
            .configure(settings.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        assert!(runtime.bind_failure(&settings).await.is_some());
        settings.enabled = false;
        runtime
            .configure(settings.clone(), addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        drop(foreign);
        tokio::time::advance(MAX_BIND_RETRY).await;
        let _rebound = TcpListener::bind(addr).await.unwrap();
        settings.enabled = true;
        assert_eq!(runtime.bind_failure(&settings).await, None);
    }

    #[tokio::test]
    async fn concurrent_configurations_have_one_owned_listener() {
        let runtime = RemoteListener::default();
        let addr = unused_addr().await;
        let settings = config(addr.port());
        let (a, b) = tokio::join!(
            runtime.configure(settings.clone(), addr, Router::new(), ignore_bind_failure),
            runtime.configure(settings, addr, Router::new(), ignore_bind_failure)
        );
        a.unwrap();
        b.unwrap();
        runtime.shutdown().await.unwrap();
        let _rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_joins_a_bind_failure_notice() {
        let runtime = RemoteListener::default();
        let foreign = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = foreign.local_addr().unwrap();
        let (started, notification_started) = tokio::sync::oneshot::channel();
        let (complete, notification_complete) = tokio::sync::oneshot::channel();
        runtime
            .configure(
                config(addr.port()),
                addr,
                Router::new(),
                move |failure| async move {
                    started.send(failure).unwrap();
                    notification_complete.await.unwrap();
                },
            )
            .await
            .unwrap();
        assert!(notification_started
            .await
            .unwrap()
            .contains("already in use"));

        let shutdown = runtime.shutdown();
        tokio::pin!(shutdown);
        assert!(tokio::time::timeout(Duration::from_secs(3), &mut shutdown)
            .await
            .is_err());
        complete.send(()).unwrap();
        shutdown.await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_drain_cannot_reuse_a_stopping_server() {
        use tokio::io::AsyncWriteExt;
        let runtime = RemoteListener::default();
        let addr = unused_addr().await;
        let first = config(addr.port());
        let entered = std::sync::Arc::new(tokio::sync::Notify::new());
        let finish = std::sync::Arc::new(tokio::sync::Notify::new());
        let router = Router::new().route(
            "/",
            axum::routing::get({
                let entered = entered.clone();
                let finish = finish.clone();
                move || {
                    let entered = entered.clone();
                    let finish = finish.clone();
                    async move {
                        entered.notify_one();
                        finish.notified().await;
                        "done"
                    }
                }
            }),
        );
        runtime
            .configure(first.clone(), addr, router, ignore_bind_failure)
            .await
            .unwrap();
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        let mut replacement = first.clone();
        replacement.canonical_origin = "https://new.wardian.example".into();
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(25),
            runtime.configure(replacement, addr, Router::new(), ignore_bind_failure)
        )
        .await
        .is_err());
        // The original config must join the stopping server, not return success
        // while its in-flight request prevents shutdown from completing.
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(25),
            runtime.configure(first.clone(), addr, Router::new(), ignore_bind_failure)
        )
        .await
        .is_err());
        finish.notify_one();
        runtime
            .configure(first, addr, Router::new(), ignore_bind_failure)
            .await
            .unwrap();
        assert!(tokio::net::TcpStream::connect(addr).await.is_ok());
        runtime.shutdown().await.unwrap();
        let _rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
    }
}
