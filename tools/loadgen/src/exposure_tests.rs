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
fn the_dial_family_is_v6_only_for_a_v6_literal() {
    assert_eq!(dial_family("203.0.113.7"), Family::V4);
    assert_eq!(dial_family("bench.example.net"), Family::V4);
    assert_eq!(dial_family("[2001:db8::7]"), Family::V6);
}

#[test]
fn the_install_session_is_forced_onto_the_dial_family() {
    let bench = Remote { alias: "bench".to_string(), dir: "/opt/swarog-loadgen".to_string() };
    for (family, option) in [(Family::V4, "AddressFamily=inet"), (Family::V6, "AddressFamily=inet6")] {
        let argv = crate::host::tests::argv(&install_command(&bench, family));
        let alias = argv.iter().position(|word| word == "bench").unwrap();
        let at = argv.iter().position(|word| word == option).unwrap();
        assert!(at < alias && argv[at - 1] == "-o", "{argv:?}");
        assert!(argv[alias + 1].starts_with("printf '%s\\n' \"$SSH_CLIENT\" && "), "{argv:?}");
    }
}

#[test]
fn an_owner_of_the_other_family_than_the_dial_is_refused() {
    assert_eq!(owner_for("203.0.113.7 51234 22", Family::V4).unwrap(), "203.0.113.7".parse::<IpAddr>().unwrap());
    assert_eq!(owner_for("::ffff:203.0.113.7 51234 22", Family::V4).unwrap(), "203.0.113.7".parse::<IpAddr>().unwrap());
    assert!(owner_for("2001:db8::7 51234 22", Family::V4).unwrap_err().contains("drop every generator packet"));
    assert!(owner_for("203.0.113.7 51234 22", Family::V6).unwrap_err().contains("drop every generator packet"));
    assert_eq!(owner_for("2001:db8::7 51234 22", Family::V6).unwrap(), "2001:db8::7".parse::<IpAddr>().unwrap());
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

fn listed(lines: &[String], http: u16) -> Result<(), String> {
    listener_verdict(&lines.concat(), &[SERVER, POSTMASTER], http, QUIC)
}

/// `lines` with the postmaster's loopback listener, so both pids are seen.
fn verdict(lines: &[String], http: u16) -> Result<(), String> {
    let mut all = vec![line("tcp", "127.0.0.1:15432", POSTMASTER)];
    all.extend_from_slice(lines);
    listed(&all, http)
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
    let postgres = listed(&[line("tcp", "0.0.0.0:18080", SERVER), line("tcp", "0.0.0.0:15432", POSTMASTER)], HTTP).unwrap_err();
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
    assert!(listed(&[line("tcp", "0.0.0.0:9090", 42420)], HTTP).unwrap_err().contains("needs root"));
}

#[test]
fn each_pid_needs_a_socket_of_its_own() {
    let server_only = listed(&[line("tcp", "0.0.0.0:18080", SERVER)], HTTP).unwrap_err();
    assert!(server_only.contains("[977]") && server_only.contains("needs root"), "{server_only}");
    let postgres_only = listed(&[line("tcp", "127.0.0.1:15432", POSTMASTER)], HTTP).unwrap_err();
    assert!(postgres_only.contains("[4242]"), "{postgres_only}");
}

#[test]
fn an_unreadable_line_of_a_pid_is_refused() {
    for odd in [
        "tcp LISTEN users:((\"proc\",pid=4242,fd=7))\n".to_string(),
        line("tcp", "0.0.0.0", SERVER),
        line("tcp", "127.0.0.1:port", SERVER),
        line("raw", "127.0.0.1:1", SERVER),
    ] {
        let lines = [line("tcp", "0.0.0.0:18080", SERVER), odd.clone()];
        assert!(verdict(&lines, HTTP).unwrap_err().contains("unreadable line"), "{odd}");
    }
}
