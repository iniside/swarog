use super::*;

fn env(pairs: &[(&str, &str)]) -> Env {
    Env::from_pairs(pairs)
}

#[test]
fn tracker_session_id_wins_over_both_harnesses() {
    let env = env(&[
        ("CLAUDE_CODE_SESSION_ID", "claude"),
        ("CODEX_THREAD_ID", "codex"),
        ("TRACKER_SESSION_ID", "mine"),
    ]);
    assert_eq!(
        key(&env),
        Some(SessionKey {
            var: "TRACKER_SESSION_ID",
            value: "mine".into()
        })
    );
}

#[test]
fn codex_comes_before_the_claude_session_it_inherits() {
    let env = env(&[("CLAUDE_CODE_SESSION_ID", "claude"), ("CODEX_THREAD_ID", "codex")]);
    assert_eq!(
        key(&env),
        Some(SessionKey {
            var: "CODEX_THREAD_ID",
            value: "codex".into()
        })
    );
}

#[test]
fn empty_values_fall_through_to_the_next_variable() {
    let env = env(&[
        ("TRACKER_SESSION_ID", ""),
        ("CODEX_THREAD_ID", ""),
        ("CLAUDE_CODE_SESSION_ID", "claude"),
    ]);
    assert_eq!(
        key(&env),
        Some(SessionKey {
            var: "CLAUDE_CODE_SESSION_ID",
            value: "claude".into()
        })
    );
}

#[test]
fn no_variable_means_no_key() {
    assert_eq!(key(&env(&[("TRACKER_CONFIG_DIR", "x")])), None);
}

#[test]
fn the_stem_keeps_the_value_inside_the_claim_directory() {
    let key = SessionKey {
        var: "TRACKER_SESSION_ID",
        value: "../a b.c/Z_9-".into(),
    };
    assert_eq!(key.stem(), "%2E%2E%2Fa%20b%2Ec%2FZ_9-");
}
