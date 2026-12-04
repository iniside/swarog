use super::*;

const HTTP: u16 = 18080;
const QUIC: u16 = 19100;
const SERVER: u32 = 4242;
const POSTMASTER: u32 = 977;

fn rules(ruleset: &str) -> Vec<&str> {
    ruleset.lines().map(str::trim).filter(|line| line.starts_with("tcp ") || line.starts_with("udp ")).collect()
}

#[test]
fn the_v4_ruleset_replaces_only_its_table_and_guards_only_the_two_ports() {
    let text = ruleset("203.0.113.7".parse().unwrap(), HTTP, QUIC);
    assert!(text.starts_with("table inet swarog_loadgen\ndelete table inet swarog_loadgen\ntable inet swarog_loadgen {\n"), "{text}");
    assert!(text.contains("type filter hook input priority filter; policy accept;"), "{text}");
    assert_eq!(
        rules(&text),
        [
            "tcp dport 18080 ip saddr 203.0.113.7 accept",
            "tcp dport 18080 drop",
            "udp dport 19100 ip saddr 203.0.113.7 accept",
            "udp dport 19100 drop",
        ]
    );
    assert_eq!(text.matches("table ").count(), 3, "no other table is named: {text}");
    assert_eq!(text.matches("chain ").count(), 1, "{text}");
    assert!(!text.contains("policy drop"), "{text}");
}

#[test]
fn the_v6_ruleset_matches_the_v6_source_on_a_non_default_http_port() {
    let text = ruleset("2001:db8::7".parse().unwrap(), 28080, QUIC);
    assert!(text.contains("policy accept;"), "{text}");
    assert_eq!(
        rules(&text),
        ["tcp dport 28080 ip6 saddr 2001:db8::7 accept", "tcp dport 28080 drop", "udp dport 19100 ip6 saddr 2001:db8::7 accept", "udp dport 19100 drop"]
    );
}

#[test]
fn the_owner_is_the_first_word_of_ssh_client() {
    assert_eq!(owner_address("203.0.113.7 51234 22\n").unwrap(), "203.0.113.7".parse::<IpAddr>().unwrap());
    assert_eq!(owner_address("2001:db8::7 51234 22").unwrap(), "2001:db8::7".parse::<IpAddr>().unwrap());
    assert_eq!(owner_address("::ffff:203.0.113.7 51234 22").unwrap(), "203.0.113.7".parse::<IpAddr>().unwrap());
    assert!(owner_address("\n").unwrap_err().contains("empty"));
    assert!(owner_address("bench 1 22").unwrap_err().contains("not an IP address"));
}

#[test]
fn the_scripts_run_as_root_or_through_sudo_without_a_prompt() {
    let script = listeners_script(&[SERVER, POSTMASTER]);
    assert!(script.starts_with("for pid in 4242 977; do "), "{script}");
    assert!(script.contains("then nsenter -t \"$pid\" -n ss -Hltunp; else sudo -n nsenter -t \"$pid\" -n ss -Hltunp; fi"), "{script}");
}

fn line(netid: &str, local: &str, pid: u32) -> String {
    let state = if netid == "tcp" { "LISTEN" } else { "UNCONN" };
    format!("{netid}   {state} 0      4096   {local}   0.0.0.0:*    users:((\"proc\",pid={pid},fd=7))\n")
}

fn verdict(lines: &[String], http: u16) -> Result<(), String> {
    listener_verdict(&lines.concat(), &[SERVER, POSTMASTER], http, QUIC)
}

#[test]
fn loopback_and_the_guarded_ports_pass() {
    let lines = [
        line("tcp", "0.0.0.0:18080", SERVER),
        line("udp", "[::]:19100", SERVER),
        line("tcp", "127.0.0.1:15432", POSTMASTER),
        line("udp", "[::1]:41000", POSTMASTER),
        line("tcp", "[::ffff:127.0.0.1]:9000", SERVER),
        line("tcp", "127.0.0.53%lo:53", SERVER),
        line("tcp", "*:18080", SERVER),
        line("tcp", "0.0.0.0:22", 1),
    ];
    assert_eq!(verdict(&lines, HTTP), Ok(()));
}

#[test]
fn a_wildcard_on_any_other_port_is_refused() {
    for local in ["0.0.0.0:9090", "[::]:9090", "*:9090", "10.0.0.5:9090"] {
        let err = verdict(&[line("tcp", "127.0.0.1:15432", POSTMASTER), line("tcp", local, SERVER)], HTTP).unwrap_err();
        assert!(err.contains(&format!("tcp {local}")), "{local}: {err}");
    }
    let postgres = verdict(&[line("tcp", "0.0.0.0:15432", POSTMASTER)], HTTP).unwrap_err();
    assert!(postgres.contains("tcp 0.0.0.0:15432"), "{postgres}");
}

#[test]
fn a_guarded_port_over_the_other_protocol_is_refused() {
    assert!(verdict(&[line("udp", "0.0.0.0:18080", SERVER)], HTTP).is_err());
    assert!(verdict(&[line("tcp", "[::]:19100", SERVER)], HTTP).is_err());
}

#[test]
fn a_non_default_http_port_moves_the_guarded_tcp_port() {
    assert_eq!(verdict(&[line("tcp", "0.0.0.0:28080", SERVER)], 28080), Ok(()));
    assert!(verdict(&[line("tcp", "0.0.0.0:18080", SERVER)], 28080).unwrap_err().contains("tcp 0.0.0.0:18080"));
}

#[test]
fn seeing_no_socket_of_the_pids_is_an_error() {
    let unnamed = "tcp   LISTEN 0      4096   0.0.0.0:9090   0.0.0.0:*\n";
    assert!(listener_verdict(unnamed, &[SERVER], HTTP, QUIC).unwrap_err().contains("needs root"));
    assert!(verdict(&[line("tcp", "0.0.0.0:9090", 42420)], HTTP).unwrap_err().contains("needs root"));
}
