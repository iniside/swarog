//! `tracker`: the agent tracker's command-line client. It speaks plain JSON over HTTP to the
//! gateway and depends on no workspace crate but the shared `planmarkdown` plan format.

mod agent;
mod args;
mod auth;
mod claims;
mod commits;
mod config;
mod doc;
mod doc_export;
mod doc_read;
mod git;
mod http;
mod items;
mod login;
mod lore;
mod lore_steps;
mod main_commit;
mod milestones;
mod mr;
mod output;
mod plan;
mod plan_cmd;
mod projects;
mod review_cmd;
mod roadmaps;
mod routes;
mod session;
mod slots;
mod step;
mod step_finish;
mod step_start;
mod step_submit;

#[cfg(test)]
mod test_support;

use std::io::Write;

use serde_json::Value;

pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
/// `create` found duplicates and created nothing.
pub const EXIT_DUPLICATES: i32 = 3;

/// Why a command did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// Bad arguments: exit 2.
    Usage(String),
    /// Refused by the server or failed locally: exit 1. `status` is the HTTP status when a
    /// server answered; `message` is its body text as sent.
    Failed { status: Option<u16>, message: String },
    /// `create` found likely duplicates and created nothing: exit 3. `json` is the `CreateResult` as sent.
    Duplicates { text: String, json: Value },
    /// A step command stopped in a state with its own exit code (110 and above); `next` is the one
    /// command allowed next, none when the step waits or is over.
    Step {
        code: i32,
        state: String,
        next: Option<String>,
        message: String,
    },
}

impl Fail {
    pub fn usage(message: impl Into<String>) -> Self {
        Fail::Usage(message.into())
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Fail::Failed {
            status: None,
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Fail::Usage(message)
            | Fail::Failed { message, .. }
            | Fail::Duplicates { text: message, .. }
            | Fail::Step { message, .. } => message,
        }
    }
}

pub struct Ctx<'a> {
    pub env: &'a config::Env,
    pub json: bool,
    /// `--profile`, when given.
    pub profile: Option<String>,
    /// `--session`, when given.
    pub session: Option<String>,
    /// `--config-dir`, when given.
    pub config_dir: Option<String>,
}

impl<'a> Ctx<'a> {
    pub fn session_key(&self) -> Option<session::SessionKey> {
        session::resolve(self.session.as_deref(), self.env)
    }

    pub fn store(&self) -> Result<config::Store, Fail> {
        config::Store::open_with(self.env, self.config_dir.as_deref())
    }
}

const USAGE: &str = "\
usage: tracker [--profile <name>] [--session <id>] [--config-dir <dir>] [--json] <command>
       tracker help [<words>...] | tracker <words>... --help|-h   (the commands starting with those words)

commands:
  profile add <name> --gateway <origin> --api-key-file <path> [--client-id <id>] [--project <key>]
  profile list
  profile use <name>
  profile set-key   (reads the api key, one line, from stdin)
  profile set-project <key | ->   (the selected profile's default project, one it can read; - clears it)
  login
  logout
  agent create <role>
  agent list
  agent session <agent> --profile <target> [--from <caller>] [--client-id <id>] [--lore-client <id>] [--replace]
  agent disable|enable|delete <agent>
  project show [--project <key>]
  project repository [--project <key>] <repo-id | ->
  milestone list [--project <key>]   (the project's milestones: each with state, due date, done/total, the not-done counts and its
         roadmap, then the count of open items on none)
  milestone show <milestone> [--project <key>]   (a title, matched ignoring case, or an id)
  milestone create <title> [--due <YYYY-MM-DD>] [--body <text> | --body-file <path|->] [--roadmap <name|id>] [--project <key>]
            [--on-behalf-of <user>] [--model <m>]
  milestone edit <milestone> (--expected-version <n> | --current) [--title <t>] [--due <d>] [--body <text> | --body-file <path|->]
            [--roadmap <name|id>] [--clear description|due|roadmap]... [--project <key>] [--on-behalf-of <user>] [--model <m>]
  milestone close|reopen|delete <milestone> (--expected-version <n> | --current) [--project <key>] [--on-behalf-of <user>] [--model <m>]
  roadmap list [--project <key>]   (each roadmap with state, open and closed milestones, done/total and the next due date, then the
         milestones on no roadmap)
  roadmap show <roadmap> [--project <key>]   (a name, matched ignoring case, or an id)
  roadmap create <name> [--body <text> | --body-file <path|->] [--project <key>] [--on-behalf-of <user>] [--model <m>]
  roadmap edit <roadmap> (--expected-version <n> | --current) [--name <n>] [--body <text> | --body-file <path|->]
            [--clear description] [--project <key>] [--on-behalf-of <user>] [--model <m>]
  roadmap archive|reopen|delete <roadmap> (--expected-version <n> | --current) [--project <key>] [--on-behalf-of <user>] [--model <m>]
         (delete leaves the roadmap's milestones on no roadmap)
  mr list [--repo <id> | --project <key>] [--state open|draft|merged|closed|all]
  mr show <id>
  mr rules [--repo <id> | --project <key>]
  mr set-rules [--repo <id> | --project <key>] [--review on|off] [--round-limit <n>] [--approvals <n>] [--override on|off]
  mr set-checks [--repo <id> | --project <key>] <context>... | --none   (replaces the checks a merge needs; --none requires
         none; needs lorehub admin or owner and a key that allows review.setRequiredChecks, which agent role keys do not)
  mr set-approvals [--repo <id> | --project <key>] <branch> <n> | --clear <branch>   (the approvals one target branch
         asks for in place of the repository's; a branch: an id, or a name resolved in a working copy of the repository;
         needs lorehub admin or owner and a key that allows review.setBranchApprovals, which agent role keys do not)
  mr set-owners [--repo <id> | --project <key>] <pattern> <handle>... | --clear <pattern>   (the owners of one path
         pattern, every other rule kept; needs lorehub admin or owner and a key that allows review.setPathOwners, which
         agent role keys do not)
  mr create [--repo <id> | --project <key>] --source <b> --target <b> --title <t> [--description-file <path|->]
         [--draft] [--reviewer <handle>]...   (a branch: an id, or a name resolved in a working copy of the repository)
  mr ready|close|reopen <id>
  mr edit <id> [--title <t>] [--description-file <path|->]
  mr reviewers <id> <handle>...
  mr comment <id> [--file <f> [--line <l> [--side old|new]]] [--agent <type>] [--model <m>] <body>
         (agent and model default to the ones `review start` saved for this session)
  mr comment <id> --draft [--file <f> [--line <l> [--side old|new]]] <body>
         (saves the comment unsent: only you see it, at most 50 per merge request; --agent and --model are refused, the
         review that sends it declares them)
  mr drafts <id> [--delete <draft-id>]   (your unsent draft comments on the merge request, oldest first; or deletes one)
  mr send-drafts <id> [--head <h>] [--agent <type>] [--model <m>] [<body>]
         (sends your drafts and the body as a review with no verdict, also the way of the request's author; --head refuses
         a source head that moved)
  mr resolve <id> <comment-id>
  mr approve <id> --head <h> [--with-drafts] [--agent <type>] [--model <m>] [body]
  mr request-changes <id> --head <h> [--with-drafts] [--agent <type>] [--model <m>] <body>
         (--with-drafts sends your drafts with the verdict and sends nothing when they cannot be read; without it the
         verdict prints how many stay unsent)
  mr merge <id> --task <item> --agent <type> [--model <m>] [--override <reason>]
  review start <mr> --agent <type> --model <m>   (the reviewer's first command: saves the merge request's source head, your
         agent type and model for this session; --model else TRACKER_MODEL)
  review pass|reject <mr> [--body-file <path|->] [--with-drafts]
         (the verdict at the saved head; 122 when the head moved; reject needs a body; --with-drafts as on mr approve)
  step start <item> --agent <type> --model <m> [--take-over]   (the first command of a step: claims the task, creates and
         switches to branch swg-<n>; saves the files already modified or untracked as the session's baseline; refuses staged
         changes and a wrong branch; in slot mode another session's claim or step file on the task is 114 unless
         --take-over moves them to this session)
  step submit <item> [-m <message>] [--include <path>]... [--extend <path>]... [--extend-area <area>]... [--why <reason>]
         [--desc <text>] [--reviewer <h>]... [--agent <type>] [--repo <id>]
         (stages the changed files outside the baseline, checks them against the task's area, commits them with the step's
         trailers on swg-<n>, pushes, then opens the merge request (title: first line of -m; description: --desc, a Closes line,
         an Out of scope section) or updates the one it has, makes a draft ready, and logs the step event; 123 for a closed request)
  step finish <item> --co-author <who> [--override <reason>] [--agent <type>]   (the last command of a step: merges the
         request when review allows it, then git-commits the merge revision's files with its message plus Co-Authored-By;
         a request already merged is only copied, a copy already in git exits 0)
  step status <item>   (the step's state and its one next command)
  step show <item> [--json]   (a plan step's task: plan slug and version, step id, tags, area and its paths, state, title, body)
  step comments <item>   (the open threads of the step's merge request: id · file:line · author · text)
  slot list [--format json]   (the slot leases: slot, path, state, session, task, since)
  slot release <n> [--force]   (clears the slot's task when its working copy has no change outside the never paths;
         --force clears it regardless and leaves the slot's branch and edits as they are)
  slot config [--root <dir>] [--store <dir>] [--remote <url>] [--limit <n>] [--sweep <program>] [--clear <field>]...
         (shows or saves slot settings in config.json; TRACKER_SLOT_* env vars override them)
  main run -- <program> <args...>   (runs one command in the current directory under the main-folder lock; exits with its code)
  main commit --message-file <f> --paths-file <f>   (under the main-folder lock: git add and commit of the listed paths,
         skipped when a recent first-parent commit has the message, then lore sync, stage --targets, commit, push)
  ready [--project <key>] [--limit <n>]
  claim <item> [--ttl <secs>] [--for <handle>] [--model <model>]
  unclaim [--claim <item>]
  renew [--claim <item>] [--ttl <secs>]
  mine [--cursor <cursor>] [--limit <n>]
  create <title> --type <t> [--project <key>] [--priority <p>] [--flag <f>]... [--area <name|id>] [--milestone <title|id>]
         [--owner <h>] [--delegate <h>] [--distinct-because <why>] [--body <text> | --body-file <path|->] [--claim <item> | --no-claim]
  doc check <plan-file> [--project <key>]   (the plan file's format, then its step keys against the server)
  doc sync <plan-file> [--project <key>] [--expected-version <n>] [--model <m>] [--on-behalf-of <u>]
         (syncs at the file's `Version:`, 0 when absent; writes new step keys and the new `Version:` into the file)
  doc export <slug> --out <file> [--project <key>]   (writes the document's composed body to the file in one atomic write)
  doc show <slug> [--project <key>]
  doc list [--project <key>] [--type <t>] [--query <q>] [--cursor <c>] [--limit <n>]
  doc history <slug> [--project <key>] [--cursor <c>] [--limit <n>]
  doc decide <slug> --what <text> --quote <text> [--by <handle>] [--project <key>] [--model <m>] [--on-behalf-of <u>]
  doc status <slug> <status> [--from <status>] [--project <key>] [--model <m>] [--on-behalf-of <u>]
         (sets the document's status: draft, waiting for approval, in progress or done; without --from the current status
         is read first and sent as the expected one, with --from a stale value is a Conflict naming the stored status)
  plan section <slug> <title> (--body <text> | --body-file <path|->) [--project <key>] [--expected-version <n>]
  plan remove-section <slug> <title> [--project <key>] [--expected-version <n>]
  plan add-step <slug> <id> <title> [--body <text> | --body-file <path|->] --tag <t> [--tag <t>]... [--after <id>] [--project <key>]
         [--expected-version <n>]
  plan remove-step <slug> <id> [--project <key>] [--expected-version <n>]
  plan move-step <slug> <id> [--after <id>] [--project <key>] [--expected-version <n>]
  plan tags <slug> <id> --tag <t> [--tag <t>]... [--project <key>] [--expected-version <n>]
         (edit a structured plan on the server; without --expected-version the current version is read first; the tags are
         checked against .agents/shared/plan-tags.toml at the git or Lore root of the current directory; move-step without --after
         places the step first)
  show <item>
  list [--project <key>] [--query <q>] [--fields <a,b>] [--cursor <c>] [--limit <n>]
  comment <item> (--body <text> | --body-file <path|->)
  decide <item> --what <text> --quote <text> [--by <handle>]
  decisions [--project <key>] [--item <item>] [--by <handle>] [--cursor <c>] [--limit <n>]
  commits [--project <key>] [--model <m>] [--agent <a>] [--kind <k>] [--task <item>] [--item <item>] [--plan <slug>] [--by <user-id>]
         [--limit <n>] [--cursor <c>]   (pushed commits, newest push first)
  state <item> <state> (--expected-version <n> | --current) [--subject <q>] [--what <t> --quote <t> [--by <h>]]
  set-fields <item> (--expected-version <n> | --current) [--title <t>] [--body <text> | --body-file <path|->]
         [--type <t>] [--priority <p>] [--flag <f>]... [--area <name|id>] [--milestone <title|id>] [--owner <h>]
         [--delegate <h>] [--clear <field>]...
  link <item> <kind> <to-kind> <to>
  unlink <item> <kind> <to-kind> <to>
  lore [--profile <name>] [--task <item>] [--agent <type>] [--model <m>] -- <lore args...>   (runs LORE_BIN, else lore on PATH,
    as the profile's Lore session; the `--` is required; its exit code is the Lore CLI's own, a signal-killed child exits 1;
    commit, revision commit and revision amend get Task:, Agent: and Model: trailers: --task, else the profile's one claim)

Writes name the user they act for with --on-behalf-of, else TRACKER_ON_BEHALF_OF, else the profile's, and the
model with --model, else TRACKER_MODEL. set-fields leaves a field not given unchanged; its repeated
--flag values are the whole new set and --clear (delegate, area, flags, body, priority or milestone) empties a field; --milestone puts the item on a milestone of its project
(a second call after the fields, never together with --clear milestone). create --milestone creates the item on the milestone or not at all. create exits 3 when it found likely duplicates and created nothing.
step commands exit 0 or with their state's code: 110 staged changes at start, or uncommitted work on the task branch
without the session's baseline, or a newly taken slot with uncommitted changes, 111 working copy on the wrong branch, 112 files outside the task's area in enforce mode,
113 a never path (*.pyc, __pycache__/, .claude/launch.json, .claude/settings.local.json, target/, .env*, *.pem, *.key),
114 task claimed by someone else (for submit and a finish that merges: you hold no live claim on it), 115 no free slot
(slot limit reached), 120 waiting for review,
121 changes requested, 123 merge request draft or closed or its source branch deleted, 124 waiting for required checks (step status and finish;
`mr show` prints them; --override does not lift them, neither here nor in mr merge), 130 merge conflict, 132 push refused because main moved,
140 git copy blocked by staged changes outside the merge; with --json that is the error document with `state`
and `next` beside `error`. While someone else holds a live claim on the task, step status reports 114 before any
merge-request state. The step's merge request is, among the requests linked to the task, the one whose source branch
is swg-<n> (`lore branch info` in the current directory), else the newest whose description has the line
`Closes <key>`. step status reads the git log of the current directory once the request is merged.

profile add's client id defaults to tracker-cli (the dev seed's); on a deployed host pass the --client-id the
installer prints. A profile agent session creates takes --client-id, else the calling profile's;
a target already holding a session is refused unless --replace. --lore-client also stores a session for that
client in the profile's Lore token slot, which `lore` hands the Lore CLI in LORE_IDENTITY_TOKEN.
mr commands act on --repo, else the repository the project links; set-rules writes at the revision it read.
mr create adopts your open draft of the same source and target (the first push of a branch opens one) instead
of opening a second. approve and request-changes take the source head `mr show` printed; a moved head is refused.
mr merge merges and pushes through the Lore CLI in the current directory when review allows it
(--override records your override at the source head only when review blocks the merge); the working copy is left on the target.
The merge revision's message is `Merge <source>: <title>`, the description, then Task:, Agent: and Model: trailers from
--task, --agent and --model (checked and trimmed as lore's); without --model, the model of your own claim on --task.
mr writes refuse a profile whose key was inherited. adopting leaves the draft's reviewers unless --reviewer is given.
<agent> is an agent's id or its Name#1234 handle.
A claim's token is kept in the session's claim file, named by --session, else TRACKER_SESSION_ID,
else CODEX_THREAD_ID, else ANTIGRAVITY_ROOT_CONVERSATION_ID, else ANTIGRAVITY_CONVERSATION_ID,
else CLAUDE_CODE_SESSION_ID. unclaim and renew act on --claim, else TRACKER_CLAIM, else the
file's one live claim.
";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let env = config::Env::from_process();
    let code = run(&argv, &env, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(code);
}

pub fn run(argv: &[String], env: &config::Env, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let err: &mut dyn Write = &mut output::Terminal::new(err);
    let args = match args::parse(argv) {
        Ok(args) => args,
        Err(fail) => return report(&fail, false, out, err),
    };
    let mut terminal;
    let out: &mut dyn Write = if args.json {
        out
    } else {
        terminal = output::Terminal::new(out);
        &mut terminal
    };
    let ctx = Ctx {
        env,
        json: args.json,
        profile: args.profile.clone(),
        session: args.session.clone(),
        config_dir: args.config_dir.clone(),
    };
    match dispatch(&ctx, &args, out, err) {
        Ok(code) => code,
        Err(fail) => report(&fail, ctx.json, out, err),
    }
}

/// The exit code of a command that succeeded: 0, or the child's for `lore`.
fn dispatch(ctx: &Ctx, args: &args::Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Fail> {
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    if args.help {
        return help(&words[..args.separator.unwrap_or(words.len())], out, err);
    }
    match words.as_slice() {
        ["help", rest @ ..] => {
            args.only(&[])?;
            help(rest, out, err)
        }
        ["lore", rest @ ..] => lore::lore(ctx, args, rest, &lore::Process),
        ["main", "run", rest @ ..] => slots::main_run(ctx, args, rest, err),
        ["main", "commit", rest @ ..] => main_commit::main_commit(ctx, args, rest, out, err),
        _ => command(ctx, args, &words, out, err).map(|()| 0),
    }
}

fn command(ctx: &Ctx, args: &args::Args, words: &[&str], out: &mut dyn Write, err: &mut dyn Write) -> Result<(), Fail> {
    match words {
        [] => {
            args.only(&[])?;
            help(&[], out, err).map(|_| ())
        }
        ["profile", "add", rest @ ..] => config::profile_add(ctx, args, rest, out),
        ["profile", "list", rest @ ..] => config::profile_list(ctx, args, rest, out),
        ["profile", "use", rest @ ..] => config::profile_use(ctx, args, rest, out),
        ["profile", "set-key", rest @ ..] => config::profile_set_key(ctx, args, rest, out),
        ["profile", "set-project", rest @ ..] => projects::profile_set_project(ctx, args, rest, out),
        ["login", rest @ ..] => login::login(ctx, args, rest, out, err),
        ["logout", rest @ ..] => login::logout(ctx, args, rest, out),
        ["agent", "create", rest @ ..] => agent::create(ctx, args, rest, out),
        ["agent", "list", rest @ ..] => agent::list(ctx, args, rest, out),
        ["agent", "session", rest @ ..] => agent::session(ctx, args, rest, out),
        ["agent", verb @ ("disable" | "enable" | "delete"), rest @ ..] => agent::change(ctx, args, verb, rest, out),
        ["project", "show", rest @ ..] => projects::show(ctx, args, rest, out),
        ["project", "repository", rest @ ..] => projects::repository(ctx, args, rest, out),
        ["milestone", "list", rest @ ..] => milestones::list(ctx, args, rest, out),
        ["milestone", "show", rest @ ..] => milestones::show(ctx, args, rest, out),
        ["milestone", "create", rest @ ..] => milestones::create(ctx, args, rest, out),
        ["milestone", "edit", rest @ ..] => milestones::edit(ctx, args, rest, out),
        ["milestone", verb @ ("close" | "reopen"), rest @ ..] => milestones::change_state(ctx, args, verb, rest, out),
        ["milestone", "delete", rest @ ..] => milestones::delete(ctx, args, rest, out),
        ["roadmap", "list", rest @ ..] => roadmaps::list(ctx, args, rest, out),
        ["roadmap", "show", rest @ ..] => roadmaps::show(ctx, args, rest, out),
        ["roadmap", "create", rest @ ..] => roadmaps::create(ctx, args, rest, out),
        ["roadmap", "edit", rest @ ..] => roadmaps::edit(ctx, args, rest, out),
        ["roadmap", verb @ ("archive" | "reopen"), rest @ ..] => roadmaps::change_state(ctx, args, verb, rest, out),
        ["roadmap", "delete", rest @ ..] => roadmaps::delete(ctx, args, rest, out),
        ["mr", "list", rest @ ..] => mr::list(ctx, args, rest, out),
        ["mr", "show", rest @ ..] => mr::show(ctx, args, rest, out),
        ["mr", "rules", rest @ ..] => mr::rules(ctx, args, rest, out),
        ["mr", "set-rules", rest @ ..] => mr::set_rules(ctx, args, rest, out),
        ["mr", "set-checks", rest @ ..] => mr::set_checks(ctx, args, rest, out),
        ["mr", "set-approvals", rest @ ..] => mr::set_approvals(ctx, args, rest, out, &lore::Process),
        ["mr", "set-owners", rest @ ..] => mr::set_owners(ctx, args, rest, out),
        ["mr", "create", rest @ ..] => mr::create(ctx, args, rest, out, &lore::Process),
        ["mr", "ready", rest @ ..] => mr::ready(ctx, args, rest, out),
        ["mr", "edit", rest @ ..] => mr::edit(ctx, args, rest, out),
        ["mr", "reviewers", rest @ ..] => mr::reviewers(ctx, args, rest, out),
        ["mr", "comment", rest @ ..] => mr::comment(ctx, args, rest, out),
        ["mr", "drafts", rest @ ..] => mr::drafts(ctx, args, rest, out),
        ["mr", "send-drafts", rest @ ..] => mr::send_drafts(ctx, args, rest, out),
        ["mr", "resolve", rest @ ..] => mr::resolve(ctx, args, rest, out),
        ["mr", "approve", rest @ ..] => mr::approve(ctx, args, rest, out),
        ["mr", "request-changes", rest @ ..] => mr::request_changes(ctx, args, rest, out),
        ["mr", "close", rest @ ..] => mr::close(ctx, args, rest, out),
        ["mr", "reopen", rest @ ..] => mr::reopen(ctx, args, rest, out),
        ["mr", "merge", rest @ ..] => mr::merge(ctx, args, rest, out, &lore::Process),
        ["review", "start", rest @ ..] => review_cmd::start(ctx, args, rest, out),
        ["review", "pass", rest @ ..] => review_cmd::verdict(ctx, args, rest, out, "approve"),
        ["review", "reject", rest @ ..] => review_cmd::verdict(ctx, args, rest, out, "request_changes"),
        ["step", "status", rest @ ..] => step::status(ctx, args, rest, out, &git::Git(None), &lore::Process),
        ["step", "start", rest @ ..] => step_start::start(ctx, args, rest, out, err, &lore::Process),
        ["step", "submit", rest @ ..] => {
            step_submit::submit(ctx, args, rest, out, err, &lore::Process, &git::Git(None))
        }
        ["step", "finish", rest @ ..] => {
            step_finish::finish(ctx, args, rest, out, err, &lore::Process, &git::Git(None))
        }
        ["step", "show", rest @ ..] => step::show(ctx, args, rest, out),
        ["step", "comments", rest @ ..] => step::comments(ctx, args, rest, out, &lore::Process),
        ["slot", "list", rest @ ..] => slots::list(ctx, args, rest, out),
        ["slot", "release", rest @ ..] => slots::release(ctx, args, rest, out, &lore::Process),
        ["slot", "config", rest @ ..] => slots::config_cmd(ctx, args, rest, out),
        ["create", rest @ ..] => items::create(ctx, args, rest, out),
        ["show", rest @ ..] => items::show(ctx, args, rest, out),
        ["list", rest @ ..] => items::list(ctx, args, rest, out),
        ["comment", rest @ ..] => items::comment(ctx, args, rest, out),
        ["decide", rest @ ..] => items::decide(ctx, args, rest, out),
        ["decisions", rest @ ..] => items::decisions(ctx, args, rest, out),
        ["state", rest @ ..] => items::state(ctx, args, rest, out),
        ["set-fields", rest @ ..] => items::set_fields(ctx, args, rest, out),
        ["link", rest @ ..] => items::link(ctx, args, rest, out),
        ["unlink", rest @ ..] => items::unlink(ctx, args, rest, out),
        ["doc", "check", rest @ ..] => doc::check(ctx, args, rest, out),
        ["doc", "sync", rest @ ..] => doc::sync(ctx, args, rest, out),
        ["doc", "export", rest @ ..] => doc_export::export(ctx, args, rest, out),
        ["doc", "show", rest @ ..] => doc_read::show(ctx, args, rest, out),
        ["doc", "list", rest @ ..] => doc_read::list(ctx, args, rest, out),
        ["doc", "history", rest @ ..] => doc_read::history(ctx, args, rest, out),
        ["doc", "decide", rest @ ..] => doc_read::decide(ctx, args, rest, out),
        ["doc", "status", rest @ ..] => doc_read::status(ctx, args, rest, out),
        ["plan", "section", rest @ ..] => plan_cmd::run(plan_cmd::Kind::Section, ctx, args, rest, out),
        ["plan", "remove-section", rest @ ..] => plan_cmd::run(plan_cmd::Kind::RemoveSection, ctx, args, rest, out),
        ["plan", "add-step", rest @ ..] => plan_cmd::run(plan_cmd::Kind::AddStep, ctx, args, rest, out),
        ["plan", "remove-step", rest @ ..] => plan_cmd::run(plan_cmd::Kind::RemoveStep, ctx, args, rest, out),
        ["plan", "move-step", rest @ ..] => plan_cmd::run(plan_cmd::Kind::MoveStep, ctx, args, rest, out),
        ["plan", "tags", rest @ ..] => plan_cmd::run(plan_cmd::Kind::Tags, ctx, args, rest, out),
        ["commits", rest @ ..] => commits::commits(ctx, args, rest, out),
        ["ready", rest @ ..] => claims::ready(ctx, args, rest, out),
        ["claim", rest @ ..] => claims::claim(ctx, args, rest, out),
        ["unclaim", rest @ ..] => claims::unclaim(ctx, args, rest, out),
        ["renew", rest @ ..] => claims::renew(ctx, args, rest, out),
        ["mine", rest @ ..] => claims::mine(ctx, args, rest, out),
        _ => Err(Fail::usage(format!("unknown command `{}`", words.join(" ")))),
    }
}

/// Help for the commands that start with `words`: their USAGE lines with continuation lines (exit 0),
/// the whole USAGE for no words. Words matching no command print `no command` and the command list
/// on stderr (exit 2).
fn help(words: &[&str], out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Fail> {
    let stdout = |written: std::io::Result<()>| written.map_err(|err| Fail::failed(format!("stdout: {err}")));
    if words.is_empty() {
        return stdout(out.write_all(USAGE.as_bytes())).map(|()| 0);
    }
    let entries = command_entries();
    let matched: Vec<&Vec<&str>> = entries.iter().filter(|entry| names_command(entry[0], words)).collect();
    if matched.is_empty() {
        let _ = writeln!(err, "tracker: no command `{}`\n\ncommands:", words.join(" "));
        for line in entries.iter().flatten() {
            let _ = writeln!(err, "{line}");
        }
        return Ok(EXIT_USAGE);
    }
    for line in matched.into_iter().flatten() {
        stdout(writeln!(out, "{line}"))?;
    }
    Ok(0)
}

/// USAGE's command list, one entry per command: its line, then the deeper-indented continuation lines.
fn command_entries() -> Vec<Vec<&'static str>> {
    let mut entries: Vec<Vec<&str>> = Vec::new();
    let list = USAGE
        .lines()
        .skip_while(|line| *line != "commands:")
        .skip(1)
        .take_while(|line| !line.is_empty());
    for line in list {
        match entries.last_mut() {
            Some(entry) if line.starts_with("   ") => entry.push(line),
            _ => entries.push(vec![line]),
        }
    }
    entries
}

/// Whether a command line starts with `words`; a word may name one of `a|b|c`.
fn names_command(line: &str, words: &[&str]) -> bool {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    tokens.len() >= words.len()
        && words
            .iter()
            .zip(&tokens)
            .all(|(word, token)| token.split('|').any(|name| name == *word))
}

/// Writes a command's result: `json` with `--json`, else `text`.
pub fn emit(ctx: &Ctx, out: &mut dyn Write, text: &str, json: &Value) -> Result<(), Fail> {
    let written = if ctx.json {
        writeln!(out, "{json}")
    } else {
        writeln!(out, "{text}")
    };
    written.map_err(|err| Fail::failed(format!("stdout: {err}")))
}

/// Prints a failure and returns its exit code: a usage error to stderr (exit 2); a refusal as
/// the server's text on stderr, or with `--json` as `{"error":{"status","message"}}` on stdout (exit 1); a step
/// failure the same way with `"state"` and `"next"` beside `"error"` and `next:` after the text, exiting with its code.
pub fn report(fail: &Fail, json: bool, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match fail {
        Fail::Usage(message) => {
            let _ = writeln!(err, "tracker: {message} (see `tracker help`)");
            EXIT_USAGE
        }
        Fail::Duplicates { text, json: document } => {
            if json {
                let _ = writeln!(out, "{document}");
            } else {
                let _ = writeln!(err, "{text}");
            }
            EXIT_DUPLICATES
        }
        Fail::Failed { status, message } => {
            if json {
                let _ = writeln!(out, "{}", http::error_json(*status, message));
            } else {
                let _ = writeln!(err, "{message}");
            }
            EXIT_FAILED
        }
        Fail::Step {
            code,
            state,
            next,
            message,
        } => {
            if json {
                let mut document = http::error_json(None, message);
                document["state"] = Value::from(state.as_str());
                document["next"] = next.as_deref().map_or(Value::Null, Value::from);
                let _ = writeln!(out, "{document}");
            } else {
                // One line each, whatever names the message carries: `next:` is read by programs.
                let _ = writeln!(err, "{}", output::line(message));
                if let Some(next) = next {
                    let _ = writeln!(err, "next: {}", output::line(next));
                }
            }
            *code
        }
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod main_tests;
