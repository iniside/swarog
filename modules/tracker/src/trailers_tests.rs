use trackerapi::MAX_MODEL_BYTES;

use crate::trailers::parse;

const SWAROG: &str = "feat(tracker): task type and links (tracker-f1-12-commit-provenance step 2)\n\nBody text here.\n\nModel: claude-opus-4\nAgent: core-implementer\nTask: SWA-12\nKind: review-fix\nCo-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>\nClaude-Session: https://claude.ai/code/session_01\n";

#[test]
fn swarog_style_commit() {
    let p = parse(SWAROG);
    assert_eq!(
        p.subject,
        "feat(tracker): task type and links (tracker-f1-12-commit-provenance step 2)"
    );
    assert_eq!(p.model.as_deref(), Some("claude-opus-4"));
    assert_eq!(p.agent_type.as_deref(), Some("core-implementer"));
    assert_eq!(p.task.as_deref(), Some("SWA-12"));
    assert_eq!(p.kind.as_deref(), Some("review-fix"));
    assert_eq!(p.session.as_deref(), Some("https://claude.ai/code/session_01"));
    assert_eq!(p.plan.as_deref(), Some("tracker-f1-12-commit-provenance"));
    assert_eq!(p.step.as_deref(), Some("2"));
    assert_eq!(p.trailers.len(), 6);
    assert_eq!(p.trailers[0], ("Model".to_string(), "claude-opus-4".to_string()));
}

#[test]
fn no_trailers() {
    for m in ["fix(x): one", "fix(x): one\n\nJust a body.", "Note: x"] {
        let p = parse(m);
        assert!(p.trailers.is_empty(), "{m}");
        assert!(p.model.is_none() && p.session.is_none());
    }
    assert_eq!(parse("").subject, "");
}

#[test]
fn half_trailer_paragraph_is_none() {
    let p = parse("fix(x): one\n\nModel: x\nthis is prose\n");
    assert!(p.trailers.is_empty());
    assert!(p.model.is_none());
}

#[test]
fn model_wins_over_co_authored_by() {
    let p = parse("fix(x): one\n\nCo-Authored-By: Claude Sonnet 5.5 <n@a.com>\nModel: m1\n");
    assert_eq!(p.model.as_deref(), Some("m1"));
    let p = parse("fix(x): one\n\nCo-Authored-By: Claude Sonnet 5.5 <n@a.com>\n");
    assert_eq!(p.model.as_deref(), Some("Claude Sonnet 5.5"));
}

#[test]
fn bad_task_is_none() {
    for t in ["nonsense", "SWA-0", "SWA-01", "SWA-"] {
        let p = parse(&format!("fix(x): one\n\nTask: {t}\n"));
        assert!(p.task.is_none(), "{t}");
        assert_eq!(p.trailers.len(), 1);
    }
}

#[test]
fn subject_suffix_steps() {
    for (s, step) in [("7a", "7a"), ("1.2", "1.2"), ("A", "A"), ("3", "3")] {
        let p = parse(&format!("fix(x): one (my-plan step {s})"));
        assert_eq!(p.plan.as_deref(), Some("my-plan"), "{s}");
        assert_eq!(p.step.as_deref(), Some(step), "{s}");
    }
    let p = parse("fix(x): one (my-plan steps 3-4)");
    assert_eq!(p.step.as_deref(), Some("3-4"));
    for bad in [
        "fix(x): one (my-plan step)",
        "fix(x): one (My-Plan step 1)",
        "fix(x): one (my-plan step 1) more",
        "fix(x): one (my-plan step 1x2z!)",
    ] {
        let p = parse(bad);
        assert!(p.plan.is_none() && p.step.is_none(), "{bad}");
    }
}

#[test]
fn values_cut_on_char_boundary() {
    let model = "é".repeat(MAX_MODEL_BYTES);
    let p = parse(&format!("fix(x): one\n\nModel: {model}\nAgent: {}\n", "ł".repeat(300)));
    let m = p.model.unwrap();
    assert!(m.len() <= MAX_MODEL_BYTES && m.len() >= MAX_MODEL_BYTES - 1);
    assert!(m.chars().all(|c| c == 'é'));
    let a = p.agent_type.unwrap();
    assert_eq!(a.len(), 256);
}

#[test]
fn long_subject_is_cut_on_char_boundary() {
    let p = parse(&format!("{}\n\nModel: m\n", "é".repeat(400)));
    assert!(p.subject.len() <= 256 && p.subject.len() >= 255);
    assert!(p.subject.chars().all(|c| c == 'é'));
    assert_eq!(p.model.as_deref(), Some("m"));
}

#[test]
fn whitespace_only_line_is_a_break() {
    let p = parse("fix(x): one\n\nbody\n \nModel: m");
    assert_eq!(p.model.as_deref(), Some("m"));
    assert_eq!(p.trailers.len(), 1);
}

#[test]
fn indented_line_continues_the_previous_value() {
    let p = parse("fix(x): one\n\nModel: a\n\t b  \nAgent: c\n");
    assert_eq!(p.model.as_deref(), Some("a b"));
    assert_eq!(p.agent_type.as_deref(), Some("c"));
    assert_eq!(p.trailers.len(), 2);
    assert!(parse("fix(x): one\n\n  Model: a\nAgent: c\n").trailers.is_empty());
}

#[test]
fn token_rule_is_the_hooks() {
    let p = parse("fix(x): one\n\nModel : x\n2FA: y\n");
    assert_eq!(p.model.as_deref(), Some("x"));
    assert_eq!(
        p.trailers,
        vec![
            ("Model".to_string(), "x".to_string()),
            ("2FA".to_string(), "y".to_string())
        ]
    );
    for bad in ["Model:x", "Model:", "-Model: x", "Mo del: x"] {
        let p = parse(&format!("fix(x): one\n\n{bad}\n"));
        assert!(p.trailers.is_empty() && p.model.is_none(), "{bad}");
    }
}

#[test]
fn crlf_and_case_insensitive_keys() {
    let p = parse("fix(x): one\r\n\r\nbody\r\n\r\nmodel: m\r\nAGENT: a\r\n");
    assert_eq!(p.model.as_deref(), Some("m"));
    assert_eq!(p.agent_type.as_deref(), Some("a"));
    assert_eq!(p.subject, "fix(x): one");
}

#[test]
fn first_wins_when_a_key_repeats() {
    let p = parse("fix(x): one\n\nModel: first\nModel: second\n");
    assert_eq!(p.model.as_deref(), Some("first"));
    assert_eq!(p.trailers.len(), 2);
}
