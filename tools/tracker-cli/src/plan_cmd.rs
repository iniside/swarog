//! `tracker plan section|remove-section|add-step|remove-step|move-step|tags <slug> ...`: one `tracker.editPlan` call each, at
//! `--expected-version` or else the version read first. The tags of `add-step` and `tags` are checked against the
//! `plan-tags.toml` at the git or Lore root of the current directory when there is one.

use std::io::Write;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::args::{self, Args};
use crate::http::Session;
use crate::items::{body, model, on_behalf_of};
use crate::routes::route;
use crate::{emit, plan, projects, Ctx, Fail};

/// The kinds of `plan` command, each sending the `PlanEditOp` of its name.
#[derive(Clone, Copy)]
pub enum Kind {
    Section,
    RemoveSection,
    AddStep,
    RemoveStep,
    MoveStep,
    Tags,
}

impl Kind {
    fn op(self) -> &'static str {
        match self {
            Kind::Section => "section",
            Kind::RemoveSection => "remove_section",
            Kind::AddStep => "add_step",
            Kind::RemoveStep => "remove_step",
            Kind::MoveStep => "move_step",
            Kind::Tags => "tags",
        }
    }

    /// The flags the kind reads besides the common ones.
    fn flags(self) -> &'static [&'static str] {
        match self {
            Kind::Section => &["body", "body-file"],
            Kind::AddStep => &["body", "body-file", "tag", "after"],
            Kind::MoveStep => &["after"],
            Kind::Tags => &["tag"],
            Kind::RemoveSection | Kind::RemoveStep => &[],
        }
    }

    /// The words after the slug, as the fields they name.
    fn words(self) -> &'static [&'static str] {
        match self {
            Kind::Section | Kind::RemoveSection => &["title"],
            Kind::AddStep => &["id", "title"],
            Kind::RemoveStep | Kind::MoveStep | Kind::Tags => &["id"],
        }
    }
}

/// The tags checked against the allowed list of the repo holding the current directory; no list allows any.
fn check_tags(tags: &[&str]) -> Result<(), Fail> {
    let cwd = std::env::current_dir().map_err(|err| Fail::usage(format!("the current directory: {err}")))?;
    check_tags_in(&cwd, tags)
}

/// [`check_tags`] for the repo holding `start`.
fn check_tags_in(start: &Path, tags: &[&str]) -> Result<(), Fail> {
    // The file need not exist: its parent, `start`, is where the search for the repo root starts.
    let allowed = plan::load_allowed(&start.join(".tracker-plan-cwd")).map_err(Fail::usage)?;
    check_against(tags, allowed.as_deref())
}

fn check_against(tags: &[&str], allowed: Option<&[String]>) -> Result<(), Fail> {
    let Some(allowed) = allowed else { return Ok(()) };
    match tags.iter().find(|tag| !allowed.iter().any(|a| a == **tag)) {
        Some(tag) => Err(Fail::usage(format!(
            "tag `{tag}` is not in {}: {}",
            plan::TAGS_FILE,
            allowed.join(", ")
        ))),
        None => Ok(()),
    }
}

/// The `PlanEdit` the arguments name; every field the op does not read is left out.
fn build(kind: Kind, args: &Args, words: &[&str]) -> Result<Value, Fail> {
    let mut edit = Map::new();
    edit.insert("op".into(), json!(kind.op()));
    for (name, word) in kind.words().iter().zip(words) {
        edit.insert((*name).into(), json!(word));
    }
    if matches!(kind, Kind::Section | Kind::AddStep) {
        match (body(args)?, kind) {
            (Some(text), _) => {
                edit.insert("body".into(), json!(text));
            }
            (None, Kind::Section) => return Err(Fail::usage("the section needs --body or --body-file")),
            (None, _) => {}
        }
    }
    if matches!(kind, Kind::AddStep | Kind::Tags) {
        let tags = args.values("tag");
        if tags.is_empty() {
            return Err(Fail::usage(format!(
                "plan {} needs at least one --tag",
                kind.op().replace('_', "-")
            )));
        }
        check_tags(&tags)?;
        edit.insert("tags".into(), json!(tags));
    }
    if let (Kind::AddStep | Kind::MoveStep, Some(after)) = (kind, args.value("after")?) {
        edit.insert("after".into(), json!(after));
    }
    Ok(Value::Object(edit))
}

#[cfg(test)]
#[path = "plan_cmd_tests.rs"]
mod plan_cmd_tests;

pub fn run(kind: Kind, ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    let mut allowed = vec!["project", "expected-version", "on-behalf-of", "model"];
    allowed.extend(kind.flags());
    args.only(&allowed)?;
    let (slug, words) = rest.split_first().ok_or_else(|| Fail::usage("expected a plan slug"))?;
    if words.len() != kind.words().len() {
        return Err(Fail::usage(format!(
            "plan {} takes a slug and {}",
            kind.op().replace('_', "-"),
            kind.words().join(" and ")
        )));
    }
    let edit = build(kind, args, words)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let version = match args::int(args, "expected-version")? {
        Some(version) => version,
        None => {
            let current = projects::call(
                &session,
                &project,
                route("tracker.getDocument"),
                &json!({ "slug": slug }),
            )?;
            current["document"]["version"]
                .as_i64()
                .ok_or_else(|| Fail::failed(format!("document {slug} in {project} has no version")))?
        }
    };
    let request = json!({
        "slug": slug,
        "expected_version": version,
        "edit": edit,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = match projects::call(&session, &project, route("tracker.editPlan"), &request) {
        Err(Fail::Failed {
            status: Some(409),
            message,
        }) if message.starts_with("expected_version:") => {
            return Err(Fail::failed(format!(
                "plan {slug} changed since version {version}; read it again (tracker doc export) and retry: {message}"
            )))
        }
        other => other?,
    };
    let text = format!(
        "plan {slug}: {} done in {project} (version {})",
        kind.op().replace('_', "-"),
        answer["version"]
    );
    emit(ctx, out, &text, &answer)
}
