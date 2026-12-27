#![cfg(target_os = "linux")]

use anyhow::{ensure, Context, Result};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use tauri_plugin_notification::NotificationExt;

const CASE_ENV: &str = "WARDIAN_DBUS_SMOKE_CHILD";
const TITLE: &str = "Wardian Linux fixture";
const BODY: &str = "Synthetic notification on the isolated bus";
const CASES: [&str; 4] = [
    "file-manager",
    "portal-early",
    "portal-cancel",
    "notification",
];

#[test]
fn linux_dbus_smoke() -> Result<()> {
    if let Ok(case) = std::env::var(CASE_ENV) {
        return isolated_case(&case);
    }

    // Keep the fixture on the regular Linux coverage path without changing Cargo's
    // dependency graph. The Ubuntu job already installs the GLib development files.
    let scratch = tempfile::Builder::new()
        .prefix("wardian-dbus-")
        .tempdir_in("/tmp")?;
    let peer = scratch.path().join("peer");
    build_peer(&peer)?;
    let test = std::env::current_exe()?;

    for case in CASES {
        let dir = scratch.path().join(case);
        fs::create_dir(&dir)?;
        let socket = dir.join("bus");
        let config = dir.join("bus.conf");
        fs::write(
            &config,
            format!(
                r#"<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>"#,
                socket.display()
            ),
        )?;

        // The system-bus override prevents fallback to the machine's default
        // socket. dbus-run-session owns the private daemon.
        let mut launcher = Command::new("/usr/bin/timeout");
        launcher
            .args(["--kill-after=2s", "15s", "/usr/bin/dbus-run-session"])
            .arg("--dbus-daemon=/usr/bin/dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .arg("--")
            .arg(&test)
            .args(["--exact", "linux_dbus_smoke", "--nocapture"])
            .current_dir(&dir)
            .env_clear()
            .env(CASE_ENV, case)
            .env("HOME", &dir)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("DBUS_SYSTEM_BUS_ADDRESS", disabled_system_bus(&dir))
            .env("PATH", dir.join("no-tools"));
        if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
            launcher.env("LLVM_PROFILE_FILE", profile);
        }
        let status = launcher
            .status()
            .with_context(|| format!("start private D-Bus case {case}"))?;
        ensure!(
            status.success(),
            "private D-Bus case {case} failed: {status}"
        );
        let completed = fs::read_to_string(dir.join("completed"))
            .with_context(|| format!("missing completion receipt for private D-Bus case {case}"))?;
        ensure!(completed == case, "wrong completion receipt for {case}");
    }
    Ok(())
}

fn build_peer(output: &Path) -> Result<()> {
    let flags = Command::new("pkg-config")
        .args(["--cflags", "--libs", "gio-unix-2.0"])
        .output()
        .context("find GIO development flags for the private D-Bus peer")?;
    ensure!(
        flags.status.success(),
        "pkg-config gio-unix-2.0 failed: {}",
        String::from_utf8_lossy(&flags.stderr)
    );
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/linux_dbus_smoke/peer.c");
    let status = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-o"])
        .arg(output)
        .arg(source)
        .args(std::str::from_utf8(&flags.stdout)?.split_whitespace())
        .status()
        .context("compile the private GIO D-Bus peer")?;
    ensure!(
        status.success(),
        "private GIO peer compiler failed: {status}"
    );
    Ok(())
}

fn disabled_system_bus(dir: &Path) -> String {
    format!("unix:path={}", dir.join("no-system-bus").display())
}

fn isolated_case(case: &str) -> Result<()> {
    ensure!(CASES.contains(&case), "unknown private D-Bus case {case}");
    let dir = std::env::current_dir()?;
    let socket = format!("unix:path={}", dir.join("bus").display());
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
    let private_address = address == socket
        || address.split_once(",guid=").is_some_and(|(path, guid)| {
            path == socket && guid.len() == 32 && guid.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    ensure!(private_address, "refusing an unexpected D-Bus address");
    ensure!(
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS")? == disabled_system_bus(&dir)
            && !dir.join("no-system-bus").exists()
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none()
            && std::env::var_os("PATH").as_deref() == Some(dir.join("no-tools").as_os_str()),
        "private D-Bus case inherited desktop or tool access"
    );

    let paths = [dir.join("first item.txt"), dir.join("second item.txt")];
    for path in &paths {
        fs::write(path, b"synthetic input\n")?;
    }

    let mut server = Peer::start(dir.join("../peer"), case, &paths)?;
    server.expect("ready")?;
    match case {
        "file-manager" => {
            reveal(&paths).context("FileManager1 reveal from current-thread Tokio")?;
            server.expect("show-items")?;
        }
        "portal-early" => {
            reveal(&paths).context("portal reveal with Response before method reply")?;
            server.expect("early-response")?;
        }
        "portal-cancel" => {
            let reveal = std::thread::spawn(move || reveal(&paths));
            server.expect("method-reply")?;
            server.cancel()?;
            server.expect("cancel-response")?;
            let error = reveal
                .join()
                .expect("portal caller panicked")
                .expect_err("portal method reply alone must never complete a cancelled reveal");
            ensure!(
                matches!(&error, tauri_plugin_opener::Error::Portal(_))
                    && error.to_string() == "Portal request was cancelled",
                "expected portal cancellation, got {error:?}"
            );
        }
        "notification" => {
            let app = tauri::test::mock_builder()
                .plugin(tauri_plugin_notification::init())
                .build(tauri::test::mock_context(tauri::test::noop_assets()))?;
            app.notification()
                .builder()
                .title(TITLE)
                .body(BODY)
                .icon("wardian-test-icon")
                .show()?;
            // The plugin schedules delivery. Only the peer's receipt proves it.
            server.expect("notify")?;
        }
        _ => unreachable!(),
    }
    server.finish()?;
    fs::write(dir.join("completed"), case)?;
    Ok(())
}

fn reveal(paths: &[PathBuf; 2]) -> std::result::Result<(), tauri_plugin_opener::Error> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build a single-thread Tokio runtime")
        .block_on(async { tauri_plugin_opener::reveal_items_in_dir(paths) })
}

struct Peer {
    child: Child,
    events: BufReader<ChildStdout>,
}

impl Peer {
    fn start(program: PathBuf, case: &str, paths: &[PathBuf; 2]) -> Result<Self> {
        let mut child = Command::new(program)
            .arg(case)
            .args(paths)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("start the private D-Bus peer")?;
        let events = BufReader::new(child.stdout.take().expect("piped peer stdout"));
        Ok(Self { child, events })
    }

    fn expect(&mut self, expected: &str) -> Result<()> {
        let mut line = String::new();
        let n = self.events.read_line(&mut line)?;
        ensure!(
            n != 0 && line.trim_end() == expected,
            "expected peer event {expected}, got {:?}",
            line.trim_end()
        );
        Ok(())
    }

    fn cancel(&mut self) -> Result<()> {
        let stdin = self.child.stdin.as_mut().expect("piped peer stdin");
        stdin.write_all(b"cancel\n")?;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        drop(self.child.stdin.take());
        let status = self.child.wait()?;
        ensure!(status.success(), "private D-Bus peer failed: {status}");
        Ok(())
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
