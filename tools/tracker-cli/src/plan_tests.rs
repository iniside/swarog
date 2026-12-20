use super::*;
use planmarkdown::{MAX_DOC_BODY_BYTES, MAX_DOC_STEPS, MAX_STEP_TEXT_BYTES, MAX_STEP_TITLE_BYTES, MAX_TITLE_BYTES};

const FILE: &str = "2026-12-13-2100-demo-plan.md";

const GOOD: &str = "# Demo plan\n\nStatus: draft\n\n## Context\n\nText.\n\n## Steps\n\n### Step 1: first [core-implementer, opus, medium]\n\nDo one.\n\n### Step 2 (TRK-7): second [docs-writer, sonnet]\n\nDo two.\n\n#### Notes\n\nkept in step two\n\n### Step 2a: third [test-author]\n\nDo three.\n\n## After\n\nDone.\n";

fn errors(text: &str) -> Vec<String> {
    parse("f.md", FILE, text, None).unwrap_err()
}

/// Replaces the step section of GOOD with `steps`.
fn with_steps(steps: &str) -> String {
    format!("# Demo plan\n\nStatus: draft\n\n## Steps\n\n{steps}")
}

#[test]
fn good_plan_parses_into_title_status_slug_and_steps() {
    let plan = parse("f.md", FILE, GOOD, None).unwrap();
    let (md, steps) = (&plan.markdown, &plan.markdown.plan.steps);
    assert_eq!(
        (md.plan.title.as_str(), plan.slug.as_str(), plan.doc_type),
        ("Demo plan", "demo", "plan")
    );
    let ids: Vec<_> = steps
        .iter()
        .map(|s| (s.id.as_str(), s.key.as_deref(), s.title.as_str()))
        .collect();
    assert_eq!(
        ids,
        [
            ("1", None, "first"),
            ("2", Some("TRK-7"), "second"),
            ("2a", None, "third")
        ]
    );
    assert_eq!(steps[0].tags, ["core-implementer", "opus", "medium"]);
    let text = |n: usize| &md.text[md.spans.steps[n].start..md.spans.steps[n].end];
    assert_eq!(md.spans.steps[0].line, 11);
    assert_eq!(text(0), "\nDo one.\n\n");
    assert_eq!(text(1), "\nDo two.\n\n#### Notes\n\nkept in step two\n\n");
    assert_eq!(text(2), "\nDo three.\n\n");
    assert_eq!(steps[1].body, "Do two.\n\n#### Notes\n\nkept in step two");
}

#[test]
fn crlf_parses_like_lf() {
    let crlf = GOOD.replace('\n', "\r\n");
    let plan = parse("f.md", FILE, &crlf, None).unwrap();
    assert_eq!(plan, parse("f.md", FILE, GOOD, None).unwrap());
    assert!(!plan.markdown.text.contains('\r'));
}

#[test]
fn forbidden_heading_forms_are_errors_with_their_line() {
    for (heading, line) in [
        ("### Krok 1: x [a]", 7),
        ("### Task 1: x [a]", 7),
        ("### Phase 1: x [a]", 7),
        ("### Step 2.1: x [a]", 7),
        ("### Step 1 — x [a]", 7),
        ("### Step 01: x [a]", 7),
        ("### Step 1: x", 7),
        ("### Step 1: x []", 7),
        ("### Step 1: x [a,,b]", 7),
        ("### Step 1: x [a b]", 7),
        ("### Step 1: [a]", 7),
        ("### Step 1 (trk-7): x [a]", 7),
        ("### Step 1 (TRK-07): x [a]", 7),
        ("### Step 1 (TRK): x [a]", 7),
        ("### Step 1 (7): x [a]", 7),
        ("### Step 1 (TR1-7): x [a]", 7),
        ("### Step 1 (T-7): x [a]", 7),
        ("### Step 1 (ABCDEFGHIJK-7): x [a]", 7),
        ("### Step 1 (TRK-9223372036854775808): x [a]", 7),
        ("### Step 4294967296: x [a]", 7),
        ("### Step 1ab: x [a]", 7),
    ] {
        let found = errors(&with_steps(&format!("{heading}\n\ntext\n")));
        assert_eq!(found.len(), 1, "{heading}: {found:?}");
        assert!(found[0].starts_with(&format!("f.md:{line}: ")), "{heading}: {found:?}");
    }
    let found = errors(&with_steps("## Step 1: x [a]\n"));
    assert!(found[0].starts_with("f.md:7: a step heading is `###`"), "{found:?}");
}

#[test]
fn a_step_heading_outside_steps_and_a_missing_steps_section_are_errors() {
    let found = errors("# T\n\nStatus: draft\n\n## Other\n\n### Step 1: x [a]\n");
    assert_eq!(
        found,
        [
            "f.md:1: missing `## Steps` section",
            "f.md:7: a step heading belongs inside `## Steps`"
        ]
    );
}

#[test]
fn duplicate_and_repeated_key_ids_are_errors_and_order_is_free() {
    let dup = errors(&with_steps("### Step 1: a [t]\n### Step 1: b [t]\n"));
    assert_eq!(dup, ["f.md:8: step id 1 repeats line 7"]);
    // Position is the order: non-ascending unique ids parse, a repeat is the only error.
    let down = errors(&with_steps(
        "### Step 2: a [t]\n### Step 1: b [t]\n### Step 2a: c [t]\n### Step 2: d [t]\n",
    ));
    assert_eq!(down, ["f.md:10: step id 2 repeats line 7"]);
    assert!(parse(
        "f.md",
        FILE,
        &with_steps("### Step 3b: a [t]\n### Step 3a: b [t]\n"),
        None
    )
    .is_ok());
    let keys = errors(&with_steps("### Step 1 (TRK-1): a [t]\n### Step 2 (TRK-1): b [t]\n"));
    assert_eq!(keys, ["f.md:8: key TRK-1 repeats line 7"]);
    assert!(parse(
        "f.md",
        FILE,
        &with_steps("### Step 9: a [t]\n### Step 10: b [t]\n"),
        None
    )
    .is_ok());
}

#[test]
fn title_status_and_file_name_are_checked() {
    assert_eq!(
        errors("Status: draft\n\n## Steps\n"),
        ["f.md:1: missing `# <title>` line"]
    );
    assert!(parse("f.md", FILE, "# T\n\n## Steps\n", None).is_ok());
    let bad = parse("f.md", "notes.md", GOOD, None).unwrap_err();
    assert_eq!(bad, ["f.md:1: file name must be YYYY-MM-DD-HHMM-<slug>-plan.md"]);
    assert!(slug_of("2026-12-13-2100-Demo-plan.md").is_err());
    assert_eq!(slug_of("2026-12-13-2100-a-b-2-plan.md").unwrap(), "a-b-2");
}

#[test]
fn keys_and_ids_match_the_server() {
    for ok in [
        "### Step 0: x [a]",
        "### Step 4294967295: x [a]",
        "### Step 1 (TR-7): x [a]",
        "### Step 1 (ABCDEFGHIJ-9223372036854775807): x [a]",
    ] {
        assert!(
            parse("f.md", FILE, &with_steps(&format!("{ok}\n")), None).is_ok(),
            "{ok}"
        );
    }
}

#[test]
fn the_document_title_is_capped_at_255_bytes() {
    let at = format!("# {}\n\nStatus: draft\n\n## Steps\n", "t".repeat(MAX_TITLE_BYTES));
    assert!(parse("f.md", FILE, &at, None).is_ok());
    let over = format!("# {}\n\nStatus: draft\n\n## Steps\n", "t".repeat(MAX_TITLE_BYTES + 1));
    assert_eq!(errors(&over), ["f.md:1: the title is 256 bytes, over 255"]);
}

#[test]
fn a_fence_closes_on_its_own_character_and_length_and_an_open_one_is_an_error() {
    let mixed = with_steps("### Step 1: a [t]\n\n```\n~~~\n### Krok 2\n```\n");
    assert_eq!(parse("f.md", FILE, &mixed, None).unwrap().markdown.plan.steps.len(), 1);
    let longer = with_steps("### Step 1: a [t]\n\n````\n```\n### Krok 2\n````\n");
    assert_eq!(parse("f.md", FILE, &longer, None).unwrap().markdown.plan.steps.len(), 1);
    let open = with_steps("### Step 1: a [t]\n\n```\n### Step 2: b [t]\n");
    assert_eq!(errors(&open), ["f.md:9: code fence not closed"]);
    let wrong = with_steps("### Step 1: a [t]\n\n```\n~~~\n");
    assert_eq!(errors(&wrong), ["f.md:9: code fence not closed"]);
}

#[test]
fn headings_inside_code_fences_are_text() {
    let text = with_steps("### Step 1: a [t]\n\n```\n### Krok 2\n## Step 9\n```\n");
    let plan = parse("f.md", FILE, &text, None).unwrap();
    assert_eq!(plan.markdown.plan.steps.len(), 1);
    assert!(plan.markdown.plan.steps[0].body.contains("### Krok 2"));
}

#[test]
fn size_limits_are_errors() {
    let big_step = with_steps(&format!("### Step 1: a [t]\n{}\n", "x".repeat(MAX_STEP_TEXT_BYTES)));
    assert_eq!(errors(&big_step).len(), 1);
    assert!(errors(&big_step)[0].starts_with("f.md:7: step 1's text is "));
    let long_title = with_steps(&format!("### Step 1: {} [t]\n", "y".repeat(MAX_STEP_TITLE_BYTES - 2)));
    assert_eq!(errors(&long_title), ["f.md:7: `1: <title>` is over 255 bytes"]);
    let edge = with_steps(&format!("### Step 1: {} [t]\n", "y".repeat(MAX_STEP_TITLE_BYTES - 3)));
    assert!(parse("f.md", FILE, &edge, None).is_ok());
    let body = format!("{GOOD}{}", "z".repeat(MAX_DOC_BODY_BYTES));
    assert!(errors(&body)[0].starts_with("f.md:1: the file is "));
    let many: String = (1..=MAX_DOC_STEPS + 1)
        .map(|n| format!("### Step {n}: s [t]\n"))
        .collect();
    assert_eq!(
        errors(&with_steps(&many)),
        [format!("f.md:5: {} steps, over {MAX_DOC_STEPS}", MAX_DOC_STEPS + 1)]
    );
}

#[test]
fn a_tag_outside_the_list_is_an_error_and_no_list_allows_any() {
    let allowed: Vec<String> = [
        "core-implementer",
        "opus",
        "medium",
        "docs-writer",
        "sonnet",
        "test-author",
    ]
    .map(String::from)
    .to_vec();
    assert!(parse("f.md", FILE, GOOD, Some(&allowed)).is_ok());
    let text = with_steps("### Step 1: a [core-implementer, gpt-9]\n");
    let found = parse("f.md", FILE, &text, Some(&allowed)).unwrap_err();
    assert_eq!(found, ["f.md:7: tag `gpt-9` is not in .agents/shared/plan-tags.toml"]);
    assert!(parse("f.md", FILE, &text, None).is_ok());
}

#[test]
fn tags_toml_collects_every_array_string_and_skips_comments() {
    let toml = "# tags\nagents = [\"a\", \"b\"] # inline\nmodels = [\n  \"opus\", # c = [\"no\"]\n  \"x.y\",\n]\nnote = \"not [\\\"a tag\\\"]\"\n[table]\nefforts = [\"low\"]\n";
    assert_eq!(parse_tags(toml).unwrap(), ["a", "b", "opus", "x.y", "low"]);
    assert!(parse_tags("agents = [\"a\"").is_err());
    assert_eq!(parse_tags("").unwrap(), Vec::<String>::new());
}

#[test]
fn the_repos_own_tags_file_parses_and_allows_what_its_plans_use() {
    let text = include_str!("../../../.agents/shared/plan-tags.toml");
    let tags = parse_tags(text).unwrap();
    for tag in [
        "core-implementer",
        "docs-writer",
        "test-author",
        "opus",
        "sonnet",
        "medium",
    ] {
        assert!(tags.iter().any(|known| known == tag), "{tag}");
    }
}

#[test]
fn load_allowed_reads_the_git_roots_file_only_when_present() {
    let dir = crate::test_support::TempDir::new();
    let sub = dir.path.join("docs").join("plans");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(dir.path.join(".git")).unwrap();
    let file = sub.join(FILE);
    std::fs::write(&file, GOOD).unwrap();
    assert_eq!(load_allowed(&file).unwrap(), None);
    std::fs::create_dir_all(dir.path.join(".agents/shared")).unwrap();
    std::fs::write(dir.path.join(TAGS_FILE), "agents = [\"core-implementer\"]\n").unwrap();
    assert_eq!(load_allowed(&file).unwrap(), Some(vec!["core-implementer".to_string()]));
    std::fs::write(dir.path.join(TAGS_FILE), "agents = [").unwrap();
    assert!(load_allowed(&file).is_err());
}

#[test]
fn load_allowed_finds_the_root_by_git_or_lore_and_accepts_any_tag_without_one() {
    let list = "agents = [\"core-implementer\"]\n";
    for marker in [".git", ".lore"] {
        let dir = crate::test_support::TempDir::new();
        let sub = dir.path.join("docs");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(dir.path.join(marker)).unwrap();
        std::fs::create_dir_all(dir.path.join(".agents/shared")).unwrap();
        std::fs::write(dir.path.join(TAGS_FILE), list).unwrap();
        assert_eq!(
            load_allowed(&sub.join(FILE)).unwrap(),
            Some(vec!["core-implementer".to_string()]),
            "{marker}"
        );
    }
    let dir = crate::test_support::TempDir::new();
    std::fs::create_dir_all(dir.path.join(".agents/shared")).unwrap();
    std::fs::write(dir.path.join(TAGS_FILE), list).unwrap();
    assert_eq!(load_allowed(&dir.path.join(FILE)).unwrap(), None);
}

#[test]
fn version_line_under_status_parses_and_absent_is_zero() {
    let with = GOOD.replace("Status: draft\n", "Status: draft\nVersion: 12\n");
    let plan = parse("f.md", FILE, &with, None).unwrap();
    assert_eq!(
        (
            plan.markdown.plan.version,
            &plan.markdown.spans.status_lines[..],
            plan.markdown.spans.version_line
        ),
        (12, &[3][..], Some(4))
    );
    let plan = parse("f.md", FILE, GOOD, None).unwrap();
    assert_eq!(
        (
            plan.markdown.plan.version,
            &plan.markdown.spans.status_lines[..],
            plan.markdown.spans.version_line
        ),
        (0, &[3][..], None)
    );
}

#[test]
fn a_file_without_status_parses_with_version_under_the_title() {
    let text = "# Demo plan\nVersion: 7\n\n## Steps\n\n### Step 1: a [x]\n";
    let plan = parse("f.md", FILE, text, None).unwrap();
    let spans = &plan.markdown.spans;
    assert_eq!(
        (
            plan.markdown.plan.version,
            spans.title_line,
            spans.status_lines.len(),
            spans.version_line
        ),
        (7, 1, 0, Some(2))
    );
    assert!(plan.warnings.is_empty());
    let bare = parse("f.md", FILE, "# Demo plan\n\n## Steps\n\n### Step 1: a [x]\n", None).unwrap();
    assert_eq!(
        (bare.markdown.plan.version, bare.markdown.spans.version_line),
        (0, None)
    );
}

#[test]
fn a_status_line_is_a_warning_and_the_old_version_position_still_parses() {
    let with = GOOD.replace("Status: draft\n", "Status: draft\nVersion: 12\n");
    let plan = parse("f.md", FILE, &with, None).unwrap();
    assert_eq!(plan.markdown.plan.version, 12);
    assert_eq!(plan.warnings.len(), 1);
    assert!(
        plan.warnings[0].starts_with("f.md:3: ") && plan.warnings[0].contains("tracker doc status"),
        "{:?}",
        plan.warnings
    );
    // Any status value is accepted: it is not read.
    let odd = GOOD.replace("Status: draft", "Status: nonsense");
    assert!(parse("f.md", FILE, &odd, None).is_ok());
}

#[test]
fn malformed_or_misplaced_version_lines_are_errors_with_their_line() {
    for (text, line, message) in [
        (
            GOOD.replace("Status: draft\n", "Status: draft\nVersion: -1\n"),
            4,
            "not a non-negative integer",
        ),
        (
            GOOD.replace("Status: draft\n", "Status: draft\nVersion: x\n"),
            4,
            "not a non-negative integer",
        ),
        (
            GOOD.replace("Status: draft\n", "Status: draft\nVersion:\n"),
            4,
            "not a non-negative integer",
        ),
        (
            GOOD.replace("Status: draft\n", "Status: draft\nVersion: 99999999999999999999\n"),
            4,
            "does not fit an i64",
        ),
        (
            GOOD.replace("Status: draft\n", "Status: draft\n\nVersion: 1\n"),
            5,
            "directly under",
        ),
        (
            GOOD.replace("Status: draft\n", "Status: draft\nVersion: 1\nVersion: 2\n"),
            5,
            "a second",
        ),
    ] {
        let found = errors(&text);
        assert!(
            found
                .iter()
                .any(|e| e.starts_with(&format!("f.md:{line}: ")) && e.contains(message)),
            "{found:?}"
        );
    }
}

#[test]
fn priority_and_area_lines_are_read_anywhere_in_the_header() {
    let text =
        "# Demo plan\n\nArea: tracker\nStatus: draft\nVersion: 3\nPriority: next\n\n## Steps\n\n### Step 1: a [x]\n";
    let plan = parse("f.md", FILE, text, None).unwrap();
    let md = &plan.markdown.plan;
    assert_eq!(
        (md.priority.as_str(), md.area.as_str(), md.version),
        ("next", "tracker", 3)
    );
    let bare = parse("f.md", FILE, GOOD, None).unwrap().markdown.plan;
    assert_eq!((bare.priority.as_str(), bare.area.as_str()), ("", ""));
}

#[test]
fn a_duplicate_or_empty_priority_or_area_line_is_an_error() {
    let head = |lines: &str| format!("# Demo plan\n\nStatus: draft\n{lines}\n## Steps\n\n### Step 1: a [x]\n");
    assert_eq!(
        errors(&head("Priority: now\nPriority: later\n")),
        ["f.md:5: a second `Priority:` line"]
    );
    assert_eq!(errors(&head("Area: a\nArea: b\n")), ["f.md:5: a second `Area:` line"]);
    assert_eq!(errors(&head("Priority:\n")), ["f.md:4: the `Priority:` line is empty"]);
    assert_eq!(errors(&head("Area:   \n")), ["f.md:4: the `Area:` line is empty"]);
    // After the first `##` heading they are body text, not header lines.
    let body = "# Demo plan\n\nStatus: draft\n\n## Steps\n\n### Step 1: a [x]\n\nArea:\n";
    assert_eq!(parse("f.md", FILE, body, None).unwrap().markdown.plan.area, "");
}
