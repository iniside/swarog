use super::*;

const FIXTURES: [(&str, &str); 6] = [
    (
        "2026-12-15-1040",
        include_str!("../fixtures/2026-12-15-1040-tracker-repo-project-plan.md"),
    ),
    (
        "2026-12-15-1405",
        include_str!("../fixtures/2026-12-15-1405-tracker-item-fields-plan.md"),
    ),
    (
        "2026-12-15-1416",
        include_str!("../fixtures/2026-12-15-1416-lore-mr-flow-in-core-agents-plan.md"),
    ),
    (
        "2026-12-15-1620",
        include_str!("../fixtures/2026-12-15-1620-doc-status-and-portal-fixes-plan.md"),
    ),
    (
        "2026-12-15-2003",
        include_str!("../fixtures/2026-12-15-2003-agent-step-workflow-plan.md"),
    ),
    (
        "2026-12-16-1125",
        include_str!("../fixtures/2026-12-16-1125-structured-plans-plan.md"),
    ),
];

fn errors(text: &str) -> Vec<String> {
    parse(text, None)
        .unwrap_err()
        .into_iter()
        .map(|e| format!("{}: {}", e.line, e.message))
        .collect()
}

/// The text as the round trip compares it: no trailing whitespace on a line and no trailing newlines; blank lines stay.
fn normalised(text: &str) -> String {
    text.replace("\r\n", "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end_matches('\n')
        .to_string()
}

#[test]
fn the_round_trip_compare_sees_a_dropped_blank_line() {
    let text = "# T\n\npara one\n\npara two\n";
    assert_eq!(normalised(text), normalised("# T\n\npara one  \n\npara two\n\n"));
    assert_ne!(normalised(text), normalised("# T\n\npara one\npara two\n"));
    assert_ne!(normalised(text), normalised("# T\npara one\n\npara two\n"));
}

#[test]
fn the_six_plan_fixtures_round_trip() {
    for (name, text) in FIXTURES {
        let parsed = parse(text, None).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(!parsed.plan.steps.is_empty(), "{name}");
        let rendered = render(&parsed.plan);
        assert_eq!(normalised(&rendered), normalised(text), "{name}");
        // The render is canonical: parsing it gives the same plan, rendering that the same text.
        let again = parse(&rendered, None).unwrap_or_else(|e| panic!("{name} render: {e:?}"));
        assert_eq!(again.plan, parsed.plan, "{name}");
        assert_eq!(render(&again.plan), rendered, "{name}");
    }
}

fn generated() -> Plan {
    let step = |id: &str, key: Option<&str>, body: &str| Step {
        id: id.into(),
        key: key.map(String::from),
        title: format!("title {id}"),
        tags: vec!["core-implementer".into(), "opus".into()],
        body: body.into(),
    };
    Plan {
        title: "Generated".into(),
        priority: "next".into(),
        area: "tracker".into(),
        version: 7,
        sections: vec![
            Section {
                title: "Context".into(),
                body: "Prose.\n\n### Not a step\n\nmore".into(),
            },
            Section {
                title: "Steps".into(),
                body: "Intro to the steps.".into(),
            },
            Section {
                title: "After".into(),
                body: "".into(),
            },
        ],
        steps: vec![
            step("3", None, "Do three.\n\n#### Notes\n\nkept"),
            step("1", Some("SWG-1"), ""),
            step("2a", None, "~~~\n## not a heading\n~~~"),
        ],
    }
}

#[test]
fn a_generated_plan_parses_back_to_itself() {
    let plan = generated();
    let text = render(&plan);
    assert_eq!(parse(&text, None).unwrap().plan, plan, "{text}");
    let bare = Plan {
        priority: String::new(),
        area: String::new(),
        version: 0,
        ..generated()
    };
    assert_eq!(parse(&render(&bare), None).unwrap().plan, bare);
}

#[test]
fn a_plan_without_a_steps_section_renders_one_last() {
    let plan = Plan {
        sections: vec![],
        ..generated()
    };
    let parsed = parse(&render(&plan), None).unwrap();
    assert_eq!(
        parsed.plan.sections,
        [Section {
            title: "Steps".into(),
            body: String::new()
        }]
    );
    assert_eq!(parsed.plan.steps, plan.steps);
}

#[test]
fn a_render_ends_every_body_with_one_newline() {
    let text = render(&generated());
    assert!(text.contains("kept\n\n### Step 1 (SWG-1): title 1 [core-implementer, opus]\n\n### Step 2a: title 2a [core-implementer, opus]\n\n~~~\n## not a heading\n~~~\n\n## After\n"), "{text}");
    assert!(text.ends_with("## After\n"), "{text}");
    assert!(
        text.starts_with("# Generated\nVersion: 7\n\nPriority: next\nArea: tracker\n\n## Context\n\nProse."),
        "{text}"
    );
}

#[test]
fn a_deeper_heading_in_a_prose_section_is_its_text_not_a_step() {
    let text =
        "# T\n\n## Context\n\nintro\n\n### Step 1: not a step\n\ntext\n\n## Steps\n\n### Step 1: a [x]\n\nbody\n";
    // A step-looking heading outside `## Steps` is still an error; a plain `###` is prose.
    assert_eq!(errors(text), ["7: a step heading belongs inside `## Steps`"]);
    let plain = "# T\n\n## Context\n\nintro\n\n### Background\n\ntext\n\n## Steps\n\n### Step 1: a [x]\n\nbody\n";
    let parsed = parse(plain, None).unwrap();
    assert_eq!(parsed.plan.sections[0].body, "intro\n\n### Background\n\ntext");
    assert_eq!(parsed.plan.steps.len(), 1);
    assert_eq!(parsed.plan.steps[0].body, "body");
}

#[test]
fn a_fence_holding_a_section_heading_does_not_split_the_section() {
    let text = "# T\n\n## Context\n\n```\n## Steps\n### Step 9: x [t]\n```\n\nafter\n\n## Steps\n\n### Step 1: a [x]\n";
    let parsed = parse(text, None).unwrap();
    assert_eq!(parsed.plan.sections.len(), 2);
    assert_eq!(
        parsed.plan.sections[0].body,
        "```\n## Steps\n### Step 9: x [t]\n```\n\nafter"
    );
    assert_eq!(parsed.plan.steps.len(), 1);
}

#[test]
fn tags_and_keys_are_parsed() {
    let text = "# T\n\n## Steps\n\n### Step 1 (SWG-5): a title [core-implementer, opus, medium]\n\nx\n";
    let step = &parse(text, None).unwrap().plan.steps[0];
    assert_eq!(
        (step.id.as_str(), step.key.as_deref(), step.title.as_str()),
        ("1", Some("SWG-5"), "a title")
    );
    assert_eq!(step.tags, ["core-implementer", "opus", "medium"]);
    let allowed = vec!["opus".to_string()];
    assert_eq!(
        parse(text, Some(&allowed)).unwrap_err()[0].message,
        "tag `core-implementer` is not in .agents/shared/plan-tags.toml"
    );
}

#[test]
fn free_text_before_the_first_section_is_refused() {
    assert_eq!(errors("# T\n\nsome words\n\n## Steps\n"), ["3: text before the first `##` section: only the title and the `Version:`, `Priority:` and `Area:` lines go there"]);
    assert_eq!(errors("# T\n\n### Sub\n\n## Steps\n").len(), 1);
    // The header lines, the legacy Status line and blank lines are not free text.
    let header = "# T\nVersion: 2\n\nStatus: draft\nPriority: now\nArea: tracker\n\n## Steps\n";
    let parsed = parse(header, None).unwrap();
    assert_eq!(
        (
            parsed.plan.version,
            parsed.spans.version_line,
            parsed.spans.status_lines.clone()
        ),
        (2, Some(2), vec![4])
    );
}

#[test]
fn intro_text_under_steps_is_kept_apart_from_the_steps() {
    let text = "# T\n\n## Steps\n\nRun them in order.\n\nNo skipping.\n\n### Step 1: a [x]\n\nbody\n";
    let parsed = parse(text, None).unwrap();
    assert_eq!(
        parsed.plan.sections,
        [Section {
            title: "Steps".into(),
            body: "Run them in order.\n\nNo skipping.".into()
        }]
    );
    assert_eq!(parsed.plan.steps[0].body, "body");
}

#[test]
fn ids_need_not_ascend_but_must_be_unique() {
    let text = "# T\n\n## Steps\n\n### Step 3: a [x]\n### Step 1: b [x]\n### Step 2a: c [x]\n### Step 2: d [x]\n";
    let parsed = parse(text, None).unwrap();
    let ids: Vec<&str> = parsed.plan.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["3", "1", "2a", "2"]);
    let dup = "# T\n\n## Steps\n\n### Step 1: a [x]\n### Step 2: b [x]\n### Step 1: c [x]\n";
    assert_eq!(errors(dup), ["7: step id 1 repeats line 5"]);
}

#[test]
fn spans_locate_the_title_version_and_step_text() {
    let text = "# T\nVersion: 4\n\n## Steps\n\n### Step 1: a [x]\n\nbody\n\n### Step 2: b [x]\nlast\n";
    let parsed = parse(&text.replace('\n', "\r\n"), None).unwrap();
    assert_eq!((parsed.spans.title_line, parsed.spans.version_line), (1, Some(2)));
    let spans: Vec<(usize, &str)> = parsed
        .steps()
        .map(|(_, s)| (s.line, &parsed.text[s.start..s.end]))
        .collect();
    assert_eq!(spans, [(6, "\nbody\n\n"), (10, "last\n")]);
}

#[test]
fn a_render_is_in_the_server_format_and_every_fixture_is_too() {
    assert_eq!(format_difference(&render(&generated()), &generated()), None);
    for (name, text) in FIXTURES {
        let parsed = parse(text, None).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(format_difference(text, &parsed.plan), None, "{name}");
    }
}

#[test]
fn a_missing_blank_line_after_the_title_names_where_the_formats_part() {
    let text = "# T\nVersion: 1\nPriority: next\n\n## Steps\n\n### Step 1: a [x]\n";
    let plan = parse(text, None).unwrap().plan;
    assert_eq!(
        format_difference(text, &plan).as_deref(),
        Some("after `# T`: the file has `Priority: next`, the server's format has a blank line")
    );
    let fixed = text.replace("Version: 1\n", "Version: 1\n\n");
    assert_eq!(format_difference(&fixed, &parse(&fixed, None).unwrap().plan), None);
}

#[test]
fn trailing_spaces_extra_blank_lines_and_the_version_line_are_not_differences() {
    let text = "# T\nVersion: 3\n\n\n## Steps   \n\n\n### Step 1: a [x]\n\nbody  \n\n\n";
    assert_eq!(format_difference(text, &parse(text, None).unwrap().plan), None);
}
