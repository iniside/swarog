//! The exposure precondition of `loadgen run --remote`: the nft table the run owns on the stack host, which closes the
//! run's HTTP and QUIC ports to everyone but the owner, and the check that the server and Postgres listen on nothing
//! else outside loopback.

use std::io::{BufRead, BufReader, Write};
use std::net::IpAddr;
use std::process::Stdio;

use crate::host::{ssh_script, Host};
use crate::remote::{self, Remote};

/// The run's own nft table. The install replaces only it, and it stays on the host after the run.
pub const TABLE: &str = "inet swarog_loadgen";

/// `command` as root: directly when the ssh user is root, else through `sudo -n`, which fails instead of prompting.
fn as_root(command: &str) -> String {
    format!("if [ \"$(id -u)\" = 0 ]; then {command}; else sudo -n {command}; fi")
}

/// The owner's address from `$SSH_CLIENT` (`<client ip> <client port> <server port>`) of the install's ssh session.
/// An IPv4-mapped IPv6 address is the IPv4 address, as the packets carry it.
pub fn owner_address(ssh_client: &str) -> Result<IpAddr, String> {
    let first = ssh_client.split_whitespace().next().ok_or_else(|| "loadgen run: $SSH_CLIENT is empty on the host, so the run cannot tell the owner's address".to_string())?;
    let address: IpAddr = first.parse().map_err(|err| format!("loadgen run: $SSH_CLIENT {first:?} on the host is not an IP address: {err}"))?;
    Ok(match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
        IpAddr::V4(_) => address,
    })
}

/// The `nft -f` input that atomically replaces the run's table (declaring it first makes the delete succeed when it is
/// absent): an input-hook chain with `policy accept` whose only rules accept the HTTP port over TCP and the QUIC port
/// over UDP from `owner` and drop them from everywhere else.
pub fn ruleset(owner: IpAddr, http_port: u16, quic_port: u16) -> String {
    let family = if owner.is_ipv4() { "ip" } else { "ip6" };
    format!(
        "table {TABLE}\ndelete table {TABLE}\ntable {TABLE} {{\n\tchain input {{\n\t\ttype filter hook input priority filter; policy accept;\n\
\t\ttcp dport {http_port} {family} saddr {owner} accept\n\t\ttcp dport {http_port} drop\n\
\t\tudp dport {quic_port} {family} saddr {owner} accept\n\t\tudp dport {quic_port} drop\n\t}}\n}}\n"
    )
}

/// Installs the run's table on the host in one ssh session: the host prints that session's `$SSH_CLIENT`, then
/// `nft -f -` reads the ruleset built for that address.
pub fn install(remote: &Remote, http_port: u16, quic_port: u16) -> Result<(), String> {
    let script = format!("printf '%s\\n' \"$SSH_CLIENT\" && {}", as_root("nft -f -"));
    let shown = format!("ssh {} {script}", remote.alias);
    let mut child = ssh_script(&remote.alias, &script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("loadgen run: start {shown}: {err}"))?;
    let mut line = String::new();
    let read = match child.stdout.take() {
        Some(stdout) => BufReader::new(stdout).read_line(&mut line).map_err(|err| format!("loadgen run: read $SSH_CLIENT from {shown}: {err}")),
        None => Err(format!("loadgen run: {shown} has no stdout")),
    };
    let fed = read.and_then(|_| owner_address(&line)).and_then(|owner| match child.stdin.take() {
        // Dropping stdin at the end of the arm closes it, so nft reads the whole ruleset and ends.
        Some(mut stdin) => stdin.write_all(ruleset(owner, http_port, quic_port).as_bytes()).map_err(|err| format!("loadgen run: send the ruleset to {shown}: {err}")),
        None => Err(format!("loadgen run: {shown} has no stdin")),
    });
    if fed.is_err() {
        let _ = child.kill();
    }
    let output = child.wait_with_output().map_err(|err| format!("loadgen run: wait for {shown}: {err}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    fed.map_err(|err| format!("{err}\n{}", stderr.trim()))?;
    if !output.status.success() {
        return Err(format!("loadgen run: {shown} exited with {}: {}", output.status, stderr.trim()));
    }
    Ok(())
}

/// The host shell command that lists every listening TCP socket and unconnected UDP socket, with its owning
/// processes, in the network namespace of each pid.
pub fn listeners_script(pids: &[u32]) -> String {
    let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    format!("for pid in {pids}; do {} || exit 1; done", as_root("nsenter -t \"$pid\" -n ss -Hltunp"))
}

/// Reads each container's `.State.Pid` on `host` (the server binary and the postmaster are pid 1 of their
/// containers), lists their live sockets and refuses any non-loopback listener outside the run's ports.
pub fn check_listeners(host: &Host, containers: &[(&str, String)], http_port: u16, quic_port: u16) -> Result<(), String> {
    let mut pids = Vec::new();
    for (service, id) in containers {
        let reply = remote::run(host.command("docker", &["inspect", "-f", "{{.State.Pid}}", id], &[], &[], None), None)?;
        match reply.trim().parse::<u32>() {
            Ok(pid) if pid > 0 => pids.push(pid),
            _ => return Err(format!("loadgen run: the {service} container{} has pid {:?}; it is not running", host.on(), reply.trim())),
        }
    }
    let listed = remote::run(host.command("sh", &["-c", &listeners_script(&pids)], &[], &[], None), None)?;
    listener_verdict(&listed, &pids, http_port, quic_port)
}

/// The verdict over `ss -Hltunp` output: every socket owned by one of `pids` listens on a loopback address, or is the
/// HTTP port over TCP or the QUIC port over UDP (the two the run's nft table guards). A wildcard (`*`, `0.0.0.0`,
/// `[::]`) is not loopback. Seeing no socket of `pids` at all is an error: `ss` names a socket's process only for root.
pub fn listener_verdict(ss: &str, pids: &[u32], http_port: u16, quic_port: u16) -> Result<(), String> {
    let mut owned = 0;
    let mut refused = Vec::new();
    for line in ss.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (Some(netid), Some(local)) = (fields.first(), fields.get(4)) else { continue };
        if !socket_pids(line).iter().any(|pid| pids.contains(pid)) {
            continue;
        }
        owned += 1;
        let (address, port) = local.rsplit_once(':').unwrap_or((local, ""));
        let guarded = match (*netid, port.parse::<u16>()) {
            ("tcp", Ok(port)) => port == http_port,
            ("udp", Ok(port)) => port == quic_port,
            _ => false,
        };
        if !guarded && !is_loopback(address) {
            refused.push(format!("{netid} {local}"));
        }
    }
    if owned == 0 {
        return Err(format!("loadgen run: ss listed no socket of pids {pids:?}, so the listener check saw nothing; it needs root on the host"));
    }
    if !refused.is_empty() {
        return Err(format!(
            "loadgen run: the server or Postgres listens outside loopback on a port the run's nft table does not guard ({}); the stack is going down",
            refused.join(", ")
        ));
    }
    Ok(())
}

/// The pids in the `users:((\"name\",pid=N,fd=M),...)` column of one `ss -p` line.
fn socket_pids(line: &str) -> Vec<u32> {
    line.split("pid=").skip(1).filter_map(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).collect()
}

/// `127.0.0.1`, `127.0.0.53%lo`, `[::1]`, `[::ffff:127.0.0.1]`: loopback. Anything that is not an address (`*`) is not.
fn is_loopback(address: &str) -> bool {
    let bare = address.split('%').next().unwrap_or(address).trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
        Ok(address) => address.is_loopback(),
        Err(_) => false,
    }
}

#[cfg(test)]
#[path = "exposure_tests.rs"]
mod tests;
