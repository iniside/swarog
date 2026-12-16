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
            out.push_str(&format!("### Step {}{key}: {} [{}]\n\n", step.id, step.title, step.tags.join(", ")));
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

/// A body and the blank line after it; nothing for an empty body.
fn block(out: &mut String, body: &str) {
    if !body.is_empty() {
        out.push_str(body);
        out.push_str("\n\n");
    }
}
