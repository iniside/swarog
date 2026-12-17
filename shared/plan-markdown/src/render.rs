//! [`render`]: a [`Plan`] as the one canonical plan file layout.

use crate::{Plan, STEPS_SECTION};

/// The plan file: `# <title>`, `Version:` (when above 0), a blank line, `Priority:` and `Area:` (when set) and
/// a blank line, then each section as `## <title>`, a blank line and its body; the steps follow the intro
/// of the `Steps` section (a `Steps` section is added last when the plan has none), each as its heading, a
/// blank line and its body. Every body ends with one newline and the file ends with one newline.
pub fn render(plan: &Plan) -> String {
    let mut out = format!("# {}\n", plan.title);
    if plan.version > 0 {
        out.push_str(&format!("Version: {}\n", plan.version));
    }
    out.push('\n');
    if !plan.priority.is_empty() {
        out.push_str(&format!("Priority: {}\n", plan.priority));
    }
    if !plan.area.is_empty() {
        out.push_str(&format!("Area: {}\n", plan.area));
    }
    if !plan.priority.is_empty() || !plan.area.is_empty() {
        out.push('\n');
    }
    let steps = |out: &mut String| {
        for step in &plan.steps {
            let key = step.key.as_ref().map(|key| format!(" ({key})")).unwrap_or_default();
            out.push_str(&format!(
                "### Step {}{key}: {} [{}]\n\n",
                step.id,
                step.title,
                step.tags.join(", ")
            ));
            block(out, &step.body);
        }
    };
    for section in &plan.sections {
        out.push_str(&format!("## {}\n\n", section.title));
        block(&mut out, &section.body);
        if section.title == STEPS_SECTION {
            steps(&mut out);
        }
    }
    if !plan.sections.iter().any(|section| section.title == STEPS_SECTION) {
        out.push_str(&format!("## {STEPS_SECTION}\n\n"));
        steps(&mut out);
    }
    let end = out.trim_end().len();
    out.truncate(end);
    out.push('\n');
    out
}

/// A plan file for comparing: LF lines without trailing whitespace, one blank line where there are several, no
/// blank lines at either end, and no header `Version:` or `Status:` line.
pub fn normalised(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut header = true;
    for line in text.lines() {
        let line = line.trim_end();
        header &= !line.starts_with("## ");
        if header && (line.starts_with("Version:") || line.starts_with("Status:")) {
            continue;
        }
        if line.is_empty() && out.last().is_none_or(|last| last.is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last() == Some(&"") {
        out.pop();
    }
    out.join("\n")
}

/// Where `text` leaves the layout [`render`] gives `plan` (both [`normalised`]), as `after <line>: the file has
/// <line>, the server's format has <line>`; `None` when they agree. A plan sync is refused while they differ.
pub fn format_difference(text: &str, plan: &Plan) -> Option<String> {
    let (file, server) = (normalised(text), normalised(&render(plan)));
    if file == server {
        return None;
    }
    let (file, server): (Vec<&str>, Vec<&str>) = (file.split('\n').collect(), server.split('\n').collect());
    let at = file
        .iter()
        .zip(&server)
        .position(|(a, b)| a != b)
        .unwrap_or(file.len().min(server.len()));
    let shown = |line: Option<&&str>| match line {
        None => "the end of the plan".to_string(),
        Some(&"") => "a blank line".to_string(),
        Some(line) => format!("`{line}`"),
    };
    let after = match at {
        0 => "at the start".to_string(),
        _ => format!("after {}", shown(file.get(at - 1))),
    };
    Some(format!(
        "{after}: the file has {}, the server's format has {}",
        shown(file.get(at)),
        shown(server.get(at))
    ))
}

/// A body and the blank line after it; nothing for an empty body.
fn block(out: &mut String, body: &str) {
    if !body.is_empty() {
        out.push_str(body);
        out.push_str("\n\n");
    }
}
