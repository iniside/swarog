use super::*;

/// The program and its arguments, as the OS receives them.
pub fn argv(command: &Command) -> Vec<String> {
    std::iter::once(command.get_program()).chain(command.get_args()).map(|word| word.to_string_lossy().into_owned()).collect()
}

fn remote() -> Host {
    Host::Ssh { alias: "bench".to_string(), dir: "/srv/swarog loadgen".to_string() }
}

#[test]
fn quote_keeps_every_byte_as_one_shell_word() {
    assert_eq!(quote("plain"), "'plain'");
    assert_eq!(quote("it's a test"), "'it'\\''s a test'");
    assert_eq!(quote(""), "''");
}

#[test]
fn a_local_command_is_the_program_itself() {
    let env = vec![("A".to_string(), "1 2".to_string())];
    let command = Host::Local.command("docker", &["ps", "-q"], &env, &["GONE"], Some(Path::new("root")));
    assert_eq!(argv(&command), ["docker", "ps", "-q"]);
    assert_eq!(command.get_current_dir(), Some(Path::new("root")));
    let envs: Vec<_> = command.get_envs().map(|(key, value)| (key.to_os_string(), value.map(|v| v.to_os_string()))).collect();
    assert!(envs.contains(&("A".into(), Some("1 2".into()))));
    assert!(envs.contains(&("GONE".into(), None)));
    assert!(Host::Local.command("docker", &[], &[], &[], None).get_current_dir().is_none());
}

#[test]
fn an_ssh_command_quotes_each_word_and_passes_env_before_the_program() {
    let env = vec![("LOADGEN_API_KEY".to_string(), "it's key".to_string())];
    let command = remote().command("docker", &["exec", "SELECT 'a b'"], &env, &["LOADGEN_SERVER_HOST"], Some(Path::new("ignored")));
    assert_eq!(
        argv(&command),
        [
            "ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3",
            "bench", "cd", "--", "'/srv/swarog loadgen'", "&&", "exec", "env", "-u", "'LOADGEN_SERVER_HOST'",
            "'LOADGEN_API_KEY=it'\\''s key'", "'docker'", "'exec'", "'SELECT '\\''a b'\\'''",
        ]
    );
    assert!(command.get_current_dir().is_none(), "the remote directory is the host's, not a local one");
    assert_eq!(command.get_envs().count(), 0, "nothing reaches ssh's own environment");
    assert_eq!(remote().on(), " on bench");
    assert_eq!(Host::Local.on(), "");
}
