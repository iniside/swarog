//! `tracker step status|comments` and the state every step command starts from. The state is composed
//! here from the task (`tracker.getItem`), its merge request (see [`merge_request`], read with
//! `review.get`) and, once merged, the git log; nothing stores it.

use std::io::Write;
use std::process::Command;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::auth::now_secs;
use crate::claims::{items, rfc3339_secs};
use crate::http::Session;
use crate::lore::{my_claims, Runner};
use crate::routes::route;
use crate::{emit, mr, Ctx, Fail};

pub const EXIT_STAGED: i32 = 110;
pub const EXIT_WRONG_BRANCH: i32 = 111;
pub const EXIT_OUT_OF_SCOPE: i32 = 112;
pub const EXIT_NEVER: i32 = 113;
pub const EXIT_CLAIMED: i32 = 114;
pub const EXIT_WAITING: i32 = 120;
pub const EXIT_CHANGES_REQUESTED: i32 = 121;
pub const EXIT_NOT_OPEN: i32 = 123;

const PAGE_LIMIT: i64 = 100;

/// The git commit messages of the current checkout, newest first.
pub trait GitLog {
    /// Every message of the history that holds `Task: <key>` (any case), however old.
    fn messages(&self, key: &str) -> Result<Vec<String>, Fail>;
}

/// `git log` in `dir`, the current directory when none.
pub struct Git<'a>(pub Option<&'a std::path::Path>);

impl GitLog for Git<'_> {
    fn messages(&self, key: &str) -> Result<Vec<String>, Fail> {
        let mut command = Command::new("git");
        if let Some(dir) = self.0 {
            command.current_dir(dir);
        }
        let output = command
            .args(["log", "--fixed-strings", "--regexp-ignore-case", &format!("--grep=Task: {key}"), "--format=%B%x00"])
            .output()
            .map_err(|err| Fail::failed(format!("git log: {err}")))?;
        if !output.status.success() {
            return Err(Fail::failed(format!("git log exited {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim())));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text.split('\0').map(str::trim).filter(|message| !message.is_empty()).map(str::to_string).collect())
    }
}

/// Branch ids by name.
pub trait Branches {
    /// The id of branch `name`; none when there is no such branch.
    fn id(&self, name: &str) -> Result<Option<String>, Fail>;
}

/// `lore branch info` in the Lore working copy of the current directory.
pub struct LoreBranches<'a> {
    pub ctx: &'a Ctx<'a>,
    pub runner: &'a dyn Runner,
}

impl Branches for LoreBranches<'_> {
    fn id(&self, name: &str) -> Result<Option<String>, Fail> {
        mr::branch_id(self.ctx, self.runner, name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Unclaimed,
    ClaimedByOther,
    InProgress,
    Draft,
    Closed,
    WaitingForReview,
    ChangesRequested,
    MergeAllowed,
    Merged,
    NotCopied,
    Done,
    TaskClosed,
}

impl StepState {
    pub fn name(self) -> &'static str {
        match self {
            StepState::Unclaimed => "unclaimed",
            StepState::ClaimedByOther => "claimed-by-other",
            StepState::InProgress => "in-progress",
            StepState::Draft => "draft",
            StepState::Closed => "closed",
            StepState::WaitingForReview => "waiting-for-review",
            StepState::ChangesRequested => "changes-requested",
            StepState::MergeAllowed => "merge-allowed",
            StepState::Merged => "merged",
            StepState::NotCopied => "not-copied",
            StepState::Done => "done",
            StepState::TaskClosed => "task-closed",
        }
    }

    pub fn code(self) -> i32 {
        match self {
            StepState::ClaimedByOther => EXIT_CLAIMED,
            StepState::WaitingForReview => EXIT_WAITING,
            StepState::ChangesRequested => EXIT_CHANGES_REQUESTED,
            StepState::Draft | StepState::Closed => EXIT_NOT_OPEN,
            _ => 0,
        }
    }

    /// The one command allowed next, for task `key`; none when the step waits or is over.
    pub fn next(self, key: &str) -> Option<String> {
        let verb = match self {
            StepState::Unclaimed => "start",
            StepState::InProgress | StepState::Draft => "submit",
            StepState::ChangesRequested => "comments",
            StepState::MergeAllowed | StepState::Merged | StepState::NotCopied => "finish",
            // A closed request ends the step for the agent: a person closed it, the owner decides.
            StepState::ClaimedByOther | StepState::Closed | StepState::WaitingForReview | StepState::Done | StepState::TaskClosed => return None,
        };
        Some(format!("tracker step {verb} {key}"))
    }
}

/// A step task as the CLI sees it: the task, its merge request's `review.get` view and the state they give.
#[derive(Debug)]
pub struct Step {
    pub key: String,
    pub item: Value,
    pub view: Option<Value>,
    pub state: StepState,
}

impl Step {
    pub fn next(&self) -> Option<String> {
        self.state.next(&self.key)
    }

    /// One line on the state, naming the merge request by its number.
    pub fn message(&self) -> String {
        let number = self.view.as_ref().map_or(0, |view| view["merge_request"]["number"].as_i64().unwrap_or(0));
        let what = match self.state {
            StepState::Unclaimed => "open and unclaimed".to_string(),
            StepState::ClaimedByOther => format!("claimed by {}", text(&self.item, "claimed_by")),
            StepState::InProgress => "in progress, no merge request".to_string(),
            StepState::Draft => format!("merge request !{number} is a draft"),
            StepState::Closed => format!("merge request !{number} was closed by a person: report to the owner, do not reopen or resubmit"),
            StepState::WaitingForReview => format!("merge request !{number} has no verdict at its head"),
            StepState::ChangesRequested => format!("changes requested on merge request !{number}"),
            StepState::MergeAllowed => format!("merge request !{number} may merge"),
            StepState::Merged => format!("merge request !{number} is merged, the task is not done yet"),
            StepState::NotCopied => format!("merge request !{number} is merged, no git commit carries its merge message"),
            StepState::Done => "done".to_string(),
            StepState::TaskClosed => format!("the task is {}", text(&self.item, "state")),
        };
        format!("{}: {what}", self.key)
    }

    /// The state as a failure carrying its code, state and next command; none for a state without a code.
    pub fn refusal(&self) -> Option<Fail> {
        let code = self.state.code();
        (code != 0).then(|| Fail::Step { code, state: self.state.name().to_string(), next: self.next(), message: self.message() })
    }
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

fn get_item(session: &Session, key: &str) -> Result<Value, Fail> {
    session.call(route("tracker.getItem"), &[("key", key)], Some(&json!({})))
}

/// The item's own key, `asked` when the answer carries none.
fn item_key(detail: &Value, asked: &str) -> String {
    match text(&detail["item"], "key") {
        held if held.is_empty() => asked.to_string(),
        held => held,
    }
}

fn review_page(session: &Session, id: &str, cursor: &str, limit: i64) -> Result<Value, Fail> {
    session.call(route("review.get"), &[("id", id)], Some(&json!({ "cursor": cursor, "limit": limit })))
}

/// Whether `description` holds the line `Closes <key>`.
pub(crate) fn closes(description: &str, key: &str) -> bool {
    let line = format!("Closes {key}");
    description.lines().any(|held| held.trim().eq_ignore_ascii_case(&line))
}

/// The task's own merge request as its first `review.get` page of `limit` comments. The tracker links
/// every request that mentions the key (`implemented-by` to `lore-review`), so the links are read
/// newest first and the step's request is the one whose source branch is `swg-<n>` (the key
/// lowercased, the branch `step start` creates); failing that, the newest whose description holds
/// `Closes <key>`.
fn merge_request(session: &Session, detail: &Value, key: &str, branches: &dyn Branches, limit: i64) -> Result<Option<Value>, Fail> {
    let links = detail["links"].as_array().into_iter().flatten();
    let ids: Vec<String> =
        links.filter(|link| text(link, "kind") == "implemented-by" && text(link, "to_kind") == "lore-review").map(|link| text(link, "to")).collect();
    let mut branch: Option<Option<String>> = None;
    let mut closing = None;
    for id in ids.iter().rev() {
        let view = review_page(session, id, "", limit)?;
        let branch = match &branch {
            Some(branch) => branch,
            None => branch.insert(branches.id(&key.to_ascii_lowercase())?),
        };
        if branch.as_deref().is_some_and(|branch| text(&view["merge_request"], "source_branch") == branch) {
            return Ok(Some(view));
        }
        if closing.is_none() && closes(&text(&view["merge_request"], "description"), key) {
            closing = Some(view);
        }
    }
    Ok(closing)
}

fn claimed_by_other(session: &Session, item: &Value) -> Result<bool, Fail> {
    let live = rfc3339_secs(&text(item, "claim_expires_at")).is_some_and(|expires| expires >= now_secs());
    if text(item, "claimed_by").is_empty() || !live {
        return Ok(false);
    }
    let mine = my_claims(session)?;
    let key = text(item, "key");
    Ok(!items(&mine).iter().any(|claim| text(claim, "key").eq_ignore_ascii_case(&key)))
}

/// Whether one of the messages is the merge of the request `title` signed for task `key`.
pub fn copied(messages: &[String], key: &str, title: &str) -> bool {
    let task = format!("Task: {key}");
    let ending = format!(": {title}");
    messages.iter().any(|message| {
        let subject = message.lines().next().unwrap_or_default().trim_end();
        subject.starts_with("Merge ")
            && subject.ends_with(&ending)
            && message.lines().any(|line| line.trim().eq_ignore_ascii_case(&task))
    })
}

/// The task's step state.
pub fn compute(session: &Session, key: &str, git: &dyn GitLog, branches: &dyn Branches) -> Result<Step, Fail> {
    let detail = get_item(session, key)?;
    let item = detail["item"].clone();
    let key = item_key(&detail, key);
    let view = merge_request(session, &detail, &key, branches, 1)?;
    let task_state = text(&item, "state");
    let merge_request = view.as_ref().map(|view| &view["merge_request"]);
    let merged = merge_request.is_some_and(|merge_request| text(merge_request, "state") == "merged");
    let state = if matches!(task_state.as_str(), "obsolete" | "duplicate") {
        StepState::TaskClosed
    } else if merged && task_state != "done" {
        StepState::Merged
    } else if merged {
        let title = merge_request.map(|merge_request| text(merge_request, "title")).unwrap_or_default();
        if copied(&git.messages(&key)?, &key, &title) { StepState::Done } else { StepState::NotCopied }
    } else if task_state == "done" {
        StepState::Done
    } else if claimed_by_other(session, &item)? {
        StepState::ClaimedByOther
    } else if let (Some(view), Some(merge_request)) = (&view, merge_request) {
        let reviewers = view["reviewers"].as_array().cloned().unwrap_or_default();
        if text(merge_request, "state") == "closed" {
            StepState::Closed
        } else if merge_request["draft"].as_i64().unwrap_or(0) != 0 {
            StepState::Draft
        } else if view["merge_allowed"].as_bool().unwrap_or(false) {
            StepState::MergeAllowed
        } else if reviewers.iter().any(|reviewer| text(reviewer, "state") == "changes_requested" && reviewer["current"].as_bool().unwrap_or(false)) {
            StepState::ChangesRequested
        } else {
            StepState::WaitingForReview
        }
    } else if text(&item, "claimed_by").is_empty() || task_state == "open" {
        StepState::Unclaimed
    } else {
        StepState::InProgress
    };
    Ok(Step { key, item, view, state })
}

/// `tracker step status <item>`: the state and the one next command; a state with a code exits with it.
pub fn status(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, git: &dyn GitLog, branches: &dyn Branches) -> Result<(), Fail> {
    args.only(&[])?;
    let key = args::one_word(rest, "an item key")?;
    let session = Session::open(ctx)?;
    let step = compute(&session, key, git, branches)?;
    if let Some(refusal) = step.refusal() {
        return Err(refusal);
    }
    let next = step.next();
    let merge_request = step.view.as_ref().map(|view| view["merge_request"]["id"].clone()).unwrap_or(Value::Null);
    let rendered = format!("{}\nstate  {}\nnext  {}", step.message(), step.state.name(), next.as_deref().unwrap_or("none"));
    let document = json!({
        "task": step.key,
        "task_state": text(&step.item, "state"),
        "merge_request": merge_request,
        "state": step.state.name(),
        "code": 0,
        "next": next,
        "message": step.message(),
    });
    emit(ctx, out, &rendered, &document)
}

/// `tracker step comments <item>`: the open threads of the task's merge request, every comment page read.
pub fn comments(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, branches: &dyn Branches) -> Result<(), Fail> {
    args.only(&[])?;
    let key = args::one_word(rest, "an item key")?;
    let session = Session::open(ctx)?;
    let detail = get_item(&session, key)?;
    let key = item_key(&detail, key);
    let Some(mut page) = merge_request(&session, &detail, &key, branches, PAGE_LIMIT)? else {
        return Err(Fail::failed(format!("{key} has no merge request")));
    };
    let id = text(&page["merge_request"], "id");
    let mut threads = Vec::new();
    let mut cursor = String::new();
    loop {
        let open = page["comments"].as_array().into_iter().flatten();
        threads.extend(open.filter(|comment| text(comment, "thread_root").is_empty() && comment["resolved"].as_i64().unwrap_or(0) == 0).cloned());
        let next = text(&page, "next_cursor");
        if next.is_empty() || next == cursor {
            break;
        }
        cursor = next;
        page = review_page(&session, &id, &cursor, PAGE_LIMIT)?;
    }
    let lines: Vec<String> = threads.iter().map(thread_line).collect();
    let rendered = if lines.is_empty() { "no open threads".to_string() } else { lines.join("\n") };
    emit(ctx, out, &rendered, &json!({ "task": key, "merge_request": id, "threads": threads }))
}

fn thread_line(comment: &Value) -> String {
    let file = text(comment, "file");
    let place = match (file.as_str(), comment["line"].as_i64().unwrap_or(0)) {
        ("", _) => "-".to_string(),
        (file, 0) => file.to_string(),
        (file, line) => format!("{file}:{line}"),
    };
    let body = text(comment, "body").split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{} · {place} · {} · {body}", text(comment, "id"), text(comment, "author_handle"))
}

#[cfg(test)]
#[path = "step_tests.rs"]
mod step_tests;
