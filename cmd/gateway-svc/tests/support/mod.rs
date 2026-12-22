//! Spawning the real gateway-svc binary.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};

pub struct GatewayProcess {
    child: Child,
    log: PathBuf,
}

impl GatewayProcess {
    pub fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_else(|e| format!("<unreadable log: {e}>"))
    }

    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("poll gateway child")
    }
}

impl Drop for GatewayProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn fresh_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gateway-svc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    dir
}

pub fn free_tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe tcp port")
        .local_addr()
        .expect("tcp local addr")
        .port()
}

pub fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .expect("probe udp port")
        .local_addr()
        .expect("udp local addr")
        .port()
}

/// The real binary with `env` on top of a front with no peers.
pub fn spawn_gateway<V: AsRef<OsStr>>(dir: &Path, mode: &str, env: &[(&str, V)], quic_port: u16) -> GatewayProcess {
    let log = dir.join("gateway.log");
    let out = std::fs::File::create(&log).expect("create gateway log");
    let err = out.try_clone().expect("clone gateway log handle");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gateway-svc"));
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        if key.starts_with("TLS_")
            || key.starts_with("CLIENT_")
            || key.starts_with("RATE_LIMIT_")
            || key.starts_with("EDGE_CA_")
            || key.starts_with("ACME_")
            || key.ends_with("_HTTP_ADDR")
            || key == "ORCHESTRATOR_URL"
        {
            cmd.env_remove(&key);
        }
    }
    cmd.env("TLS_MODE", mode)
        .env("PORT", format!("127.0.0.1:{}", free_tcp_port()))
        .env("EDGE_ADDR", format!("127.0.0.1:{}", free_udp_port()))
        .env("CLIENT_EDGE_ADDR", format!("127.0.0.1:{quic_port}"))
        .env("GATEWAY_DEV_VERIFIER", "1")
        .env("APIKEYS_DEV_ALLOW", "1");
    for (key, value) in env {
        cmd.env(key, value);
    }
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn gateway-svc binary");
    GatewayProcess { child, log }
}
