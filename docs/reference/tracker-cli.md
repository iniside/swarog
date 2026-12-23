# Tracker CLI

`tracker` (crate `tools/tracker-cli`, binary `tracker`) is the agent tracker's command-line client. It speaks plain
JSON over HTTP to the gateway and depends on no workspace crate in any dependency kind (archcheck rule 24,
`tools/archcheck/src/main.rs`); its route table (`tools/tracker-cli/src/routes.rs`) is the only link to the
contracts and a test checks it against them. Run `tracker help` for the full usage text.

`tracker help <words>...` and `tracker <words>... --help` (or `-h`) print only the usage lines of the commands that
start with those words, each with its continuation lines, and exit 0: `tracker help mr` lists every `mr` command,
`tracker mr create --help` that one. A word matches one name of an `a|b` alternative (`tracker help mr close`). Words
that start no command print "no command" and the command list on stderr and exit 2. A `--help` after the `--` of
`tracker lore` goes to the Lore CLI unchanged.

## Install and profiles

Build with `cargo build -p tracker-cli --release`. Nothing installs the binary.

Config root: `--config-dir <dir>` (non-empty), else `TRACKER_CONFIG_DIR`, else `%APPDATA%\swarog-tracker` on Windows, else
`$XDG_CONFIG_HOME/swarog-tracker`, else `$HOME/.config/swarog-tracker`. It holds `config.json` (default profile and
`slots` settings), `profiles/<name>.json`, `tokens/<name>.json`, `locks/<name>.refresh.lock`,
`claims/<name>/<session>.json`, and `slots/`. Every command accepts global flags `--profile <name>`,
`--session <id>` (one non-empty line), `--config-dir <dir>`, and `--json` (before `--` on `tracker lore`, only
`--profile` is accepted; see Login and agents).

A profile is a gateway origin, an API key, a client id, an optional default project key, cached project uuids and an
optional `on_behalf_of`:

```
tracker profile add <name> --gateway <origin> --api-key-file <path> [--client-id <id>] [--project <key>]
tracker profile list
tracker profile use <name>
tracker profile set-project <key | ->
```

`set-project` writes the default project of the selected profile, which must be logged in: a key it cannot read is refused
and the old default stays. `-` clears the default. `profile list` prints it after the login state.

The profile is `--profile`, else `TRACKER_PROFILE`, else the configured default; with none the CLI refuses and never
uses another account. `--client-id` defaults to `tracker-cli`, the dev seed's client; on a deployed host pass the
client id `scripts/lore-install.sh` prints, together with `/etc/swarog/tracker-cli.key` as the API key file
([lore-deploy](lore-deploy.md)).

## Login and agents

`tracker login` runs the device authorization grant (RFC 8628) for the profile's client and stores the tokens;
`tracker logout` deletes every token file of the profile, the Lore slot included. While it polls for the answer, a transport error, an unreadable answer or a 5xx
doubles the poll interval (while the code lives); an `invalid_grant` after such a retry means the answer was lost, and
the CLI says to run `tracker login` again. Every request sends `X-Api-Key` and `Authorization: Bearer`. An access token with less than 60 s left is refreshed first,
one process at a time per profile (a lock file; a lock older than 30 s is taken over), because every parallel session
of a profile shares one refresh token and a rotated token reused outside the server's grace window kills its family.

A human account owns agent accounts; an agent never logs in itself, and accounts refuses an agent caller on these ops:

```
tracker agent create <role>
tracker agent list
tracker agent session <agent> --profile <target> [--from <caller>] [--client-id <id>] [--lore-client <id>] [--replace]
tracker agent disable|enable|delete <agent>
```

`<agent>` is an id or a `Name#1234` handle. `agent session` writes the minted tokens into profile `<target>`
(created from the caller's gateway, API key and client id when absent), never into the caller's own. A target profile that already holds tokens is refused unless `--replace`, which
overwrites them and revokes nothing on the server (the old refresh family expires on its own). The caller is
`--from`, else `TRACKER_PROFILE`, else the default profile. An agent's access token is refreshed like any other, but its
refresh token family lives at most 30 days; after that the parent runs `agent session` again.

`--lore-client <id>` also mints a session for that client into the profile's second token slot,
`tokens/<target>.lore.json`, and records the id as the profile's `lore_client_id`; that slot refreshes with
`lore_client_id`, the main slot with `client_id`, both under the profile's one refresh lock. Both sessions are
minted before anything is written, then written under the profile's lock in one take. A re-mint without
`--lore-client` drops the profile's Lore slot and `lore_client_id`, and without `--replace` a profile holding either
slot is refused. A profile name may not end in `.lore`.

The Lore portal's My agents page creates, disables, enables and deletes agents and shows the `agent session <id> --profile agent-<8 hex>` command per
agent; the portal never issues the session ([lore-portal](lore-portal.md)).

`tracker lore [--profile <name>] -- <lore args...>` runs `LORE_BIN` (else `lore` on PATH) as the profile's agent: the Lore slot's
access token goes to the child in `LORE_IDENTITY_TOKEN` only, and `LORE_ACCESS_TOKEN` is removed from the child's environment
so an operator's credential cannot override the agent. The `--` must directly follow `lore`; only `--profile` may come before
it (`--json` there is a usage error), and every word after it, `--json` and `--profile` included, goes to Lore unchanged,
except the message of a signed command (below). The exit code is Lore's own (a signal-killed child exits 1). A profile
with an inherited key is refused. A `--repository <dir>` or `--repository=<dir>` among the Lore words, up to a bare `--`,
also sets the child's working directory to `<dir>`: a relative value is made absolute against the tracker's cwd and passed
to Lore in that form, so Lore's own path arguments (`stage`) resolve against that directory. Without one the child runs in
the tracker's cwd.

`tracker lore [--profile <name>] [--task <key>] [--agent <type>] [--model <model>] -- <lore args...>` signs the commits it
makes. Signed are `commit <message>`, `revision commit <message>` and `revision amend <message>` (Lore's message is a
positional argument; its commit has no `-m`; Lore's global value flags may stand before or after the command words, and the
commit's own `--link`, `--layer`, `--link-message` and `--layer-message` values are skipped to find the message). The message
gains trailer lines, joining its last paragraph when that holds only trailers, else a new paragraph: `Task: <key>` (`--task`,
else the profile's one claimed item; none or several claims without `--task` is a usage error), `Agent: <type>` (`--agent`)
and `Model: <model>` (`--model`; not added when the message holds `Co-Authored-By` or `Model:`), each only when given and
not already in the message. A `Task:` the tracker does not know (`tracker.getItem` fails) is refused before Lore runs; a
message already holding `Task:` is checked, not doubled, and one that disagrees with `--task` is a usage error. A flag value
must be one non-empty line and is trimmed. `--task`, `--agent` and `--model` on any other Lore command are a usage error. Every other
command passes through verbatim, merge, cherry-pick and revert and the per-link and per-layer messages unsigned (a known
limit in `docs/todo/tracker.md`). The profile's account is not changed by `--model`; the model is per commit.

## Commands

```
ready [--project <key>] [--limit <n>]
project show [--project <key>]
project repository [--project <key>] <repo-id | ->
milestone list [--project <key>]
milestone show <milestone> [--project <key>]
milestone create <title> [--due <YYYY-MM-DD>] [--body <text> | --body-file <path|->] [--roadmap <name|id>] [--project <key>]
milestone edit <milestone> (--expected-version <n> | --current) [--title <t>] [--due <d>] [--body <text> | --body-file <path|->]
               [--roadmap <name|id>] [--clear description|due|roadmap]... [--project <key>]
milestone close|reopen|delete <milestone> (--expected-version <n> | --current) [--project <key>]
roadmap list [--project <key>]
roadmap show <roadmap> [--project <key>]
roadmap create <name> [--body <text> | --body-file <path|->] [--project <key>]
roadmap edit <roadmap> (--expected-version <n> | --current) [--name <n>] [--body <text> | --body-file <path|->]
             [--clear description]... [--project <key>]
roadmap archive|reopen|delete <roadmap> (--expected-version <n> | --current) [--project <key>]
claim <item> [--ttl <secs>] [--for <handle>] [--model <model>]
unclaim [--claim <item>]
renew [--claim <item>] [--ttl <secs>]
mine [--cursor <cursor>] [--limit <n>]
create <title> --type <t> [--project <key>] [--priority <p>] [--flag <f>]... [--area <name|id>] [--milestone <title|id>]
       [--owner <h>] [--delegate <h>] [--distinct-because <why>] [--body <text> | --body-file <path|->] [--claim <item> | --no-claim]
show <item>
list [--project <key>] [--query <q>] [--fields <a,b>] [--cursor <c>] [--limit <n>]
comment <item> (--body <text> | --body-file <path|->)
decide <item> --what <text> --quote <text> [--by <handle>]
decisions [--project <key>] [--item <item>] [--by <handle>] [--cursor <c>] [--limit <n>]
doc check <plan-file> [--project <key>]
doc sync <plan-file> [--project <key>] [--expected-version <n>] [--model <m>] [--on-behalf-of <u>]
doc show <slug> [--project <key>]
doc list [--project <key>] [--type <t>] [--query <q>] [--cursor <c>] [--limit <n>]
doc history <slug> [--project <key>] [--cursor <c>] [--limit <n>]
doc decide <slug> --what <text> --quote <text> [--by <handle>] [--project <key>]
doc status <slug> <status> [--from <status>] [--project <key>] [--model <m>] [--on-behalf-of <u>]
doc export <slug> --out <file> [--project <key>]
plan section <slug> <title> (--body <text> | --body-file <path|->) [--project <key>] [--expected-version <n>]
plan remove-section <slug> <title> [--project <key>] [--expected-version <n>]
plan add-step <slug> <id> <title> [--body <text> | --body-file <path|->] --tag <t> [--tag <t>]... [--after <id>] [--project <key>]
         [--expected-version <n>]
plan remove-step <slug> <id> [--project <key>] [--expected-version <n>]
plan move-step <slug> <id> [--after <id>] [--project <key>] [--expected-version <n>]
plan tags <slug> <id> --tag <t> [--tag <t>]... [--project <key>] [--expected-version <n>]
commits [--project <key>] [--model <m>] [--agent <a>] [--kind <k>] [--task <item>] [--item <item>] [--plan <slug>]
        [--by <user-id>] [--limit <n>] [--cursor <c>]
state <item> <state> (--expected-version <n> | --current) [--subject <q>] [--what <t> --quote <t> [--by <h>]]
set-fields <item> (--expected-version <n> | --current) [--title <t>] [--body <text> | --body-file <path|->]
           [--type <t>] [--priority <p>] [--flag <f>]... [--area <name|id>] [--milestone <title|id>] [--owner <h>] [--delegate <h>] [--clear <field>]...
link <item> <kind> <to-kind> <to>
unlink <item> <kind> <to-kind> <to>
```

- `create` requires `--type`. It links the new item to the session's claim: `--claim` (or `TRACKER_CLAIM`) names one,
  `--no-claim` sends none, else the claim file's one live claim; with no session key, no claim or several, nothing is
  linked and nothing is refused. `--milestone` (a title ignoring case, or an id) creates the item on that open milestone or
  creates nothing; the output then ends `[<title>]`. A server older than the flag creates the item on no milestone: the command
  exits 1 naming the item and the `set-fields` command that finishes the job.
- Writes name the user they act for with `--on-behalf-of`, else `TRACKER_ON_BEHALF_OF`, else the profile's, and the
  model with `--model`, else `TRACKER_MODEL`.
- `set-fields` sends only the fields given; the repeated `--flag` values are the item's whole new set, and `--clear`
  (`delegate`, `area`, `flags`, `body`, `priority` or `milestone`) empties a field. `--milestone` puts the item on a
  milestone of its project: a title (case-insensitive) or a uuid. A milestone the project lacks or one that is closed is
  refused before any write, and `--milestone` with `--clear milestone` is a usage error. Given with other fields it is a second
  call after the fields; if that call fails, the message ends "(the fields were set, at version <n>)".
- `project show` prints the project's key, name, visibility, linked Lore repository and the actions the caller holds.
  `project repository <repo-id>` links the project to a Lore repository and `-` unlinks it. Linking needs project admin
  plus lorehub `admin` or `owner` on the repository; unlinking needs only project admin; a repository is linked to one
  project at most. The CLI cannot create a project: one is created in the portal, from `/tracker/new` or from the
  repository's Settings ("Issues & Docs", [lore-portal](lore-portal.md)).
- `commits` lists the pushed commits `tracker.commits` holds for the project (`--project`, else the profile's), newest push
  first (the order they were first seen), one line per commit: the first 12 characters of the signature, `seen_at`, model,
  kind, task key and subject, a missing field as `-`; `more:` prints the command with `--cursor` for the next page. It needs
  read on the project. `--by` is the pusher's user id (not a handle), `--agent` the `Agent:` trailer, `--task` the `Task:` key
  `--item` an item the commit's `implemented-by` link names and `--plan` a document slug (matching commits whose subject has the `(<plan> step <id>)` suffix or whose `Task:` is one of that document's steps' tasks). There is no `--repo` filter in the CLI. Every value but the
  pusher is declared in the commit message, not verified.
- `link` and `unlink` of a `lore-revision` take `<repository-id>:<signature>` as `<to>`, 32 and 64 lowercase hex digits; any
  other shape is Invalid. Kind `implemented-by` stays refused for a manual link.
- `list --query` tokens are `field:value` for `state`, `type`, `priority`, `flag`, `area`, `owner`, `delegate`,
  `claimed_for`, `on_behalf_of`, `model`, `milestone` and `plan`; `no:<field>` and `has:<field>` for the same fields but `state` and
  `type`; `linked:<KEY-n>`; `sort:<order>`; and words. Every token must hold. `milestone:` takes a milestone title of the project, case-insensitive and
  double-quoted when it holds a space (`milestone:"Ashfall Alpha"`); a title the project lacks is Invalid and the error names
  the project's titles. `--fields` accepts `milestone` (the milestone's id and title) and `plan` (the slug and title of the
  plan whose step the item is); the default fields leave both out, and the text output
  shows no plan (`--json` does).
- `plan:<slug>` keeps the tasks of the plan's steps; the task of a removed step no longer matches. A slug that is no plan
  of the project, a research or reference document included, is Invalid and the error names plans the project has.
  `has:plan` and `no:plan` keep the items on some plan and on none.
- `-<field>:<value>` leaves out the items `<field>:<value>` keeps, for every field that takes a value, and checks the value
  the same way. An item with no value in the field stays: `-area:store` keeps items with no area. `-has:`, `-no:`, `-linked:`,
  `-sort:` and an unknown field after `-` are Invalid. A `-` token that names no field (`-word`) is a word.
- `sort:` is `new` (newest first, the default), `updated` (last updated first) or `priority` (in priority order, items with
  no priority last); ties run newest first. A query takes one `sort:`. A `--cursor` works only with the sort it came from. Under
  `sort:updated` an item updated between two pages is missing from the later one, never repeated.
- Saved views of the list have no CLI command; the portal keeps them ([lore-portal](lore-portal.md)).
- `milestone list` prints each milestone with state, due date, done/total, the not-done counts and its roadmap, then
  the count of open items on no milestone. `<milestone>` is a title, matched ignoring case, or an id, and closed milestones match.
  `create`, `edit`, `close`, `reopen` and `delete` need write on the project; `--body` is the description, `--due` the due
  date, `--roadmap` puts the milestone on a roadmap and `--clear description|due|roadmap` empties one. `show` always tags an item on a milestone with `[<title>]`;
  `list` does so only with `--fields milestone`.
- A roadmap groups milestones; a milestone is on at most one. `<roadmap>` is a name, matched ignoring case, or an id, and
  archived roadmaps match. `roadmap list` prints each roadmap with state, open and closed milestones, done/total and next
  due (the earliest due date among its open milestones), then the milestones on no roadmap; `show` adds the description
  and the milestones. `create`, `edit`, `archive`, `reopen` and `delete` need write on the project. An archived roadmap
  keeps its milestones and takes no new ones (`roadmap: the roadmap is archived`); `delete` leaves its milestones on no
  roadmap.
- Duplicate pairs have no CLI command or flag; `link` and `unlink` refuse kind `milestone` (Invalid). A merge of two items
  (`tracker.mergeItems`, project admin, portal only) leaves the merged item in state `duplicate` with a `duplicates` link to the
  survivor. The pair states `pending`, `dismissed`, `later` and `merged` belong to the portal's Duplicates page.
- `state` moving an item out of `in-progress` deletes that claim from the local claim file, because the server
  releases a lease when its item leaves `in-progress`.
- `unclaim` for an agent caller records the agent's parent as `on_behalf_of` in the item's history. A key without a
  token (`--claim` or `TRACKER_CLAIM` naming one no claim file of the profile holds) is released by the server only
  for the user the claim is held for or a project admin; `renew` refuses it.

## Plan files

A document is a project's plan, research or reference text; the markdown file stays the text and the tracker holds
its revisions, status and steps. `doc sync` sends the file (`tracker.syncDocument`): the document gets a revision
when title or body changed, each step becomes a `task` item linked `part-of` the document, a step removed from
the file moves its task to `obsolete`, and item keys named in the body outside step headings are linked `addresses`.
Both link kinds are written by sync only; `link` and `unlink` refuse them. A re-sync of an unchanged file changes nothing.

Format, checked by `tracker doc check` (a parse error is `<file>:<line>: <message>`; offline errors exit 2 before any call):

- title `# <title>`, an optional `Version: N` line right under it (the old position, under a `Status:` line, still parses),
  optional `Priority: <p>` and `Area: <name>` lines anywhere in the header
  before the first `##` heading (one value each, for every step of the plan; an empty or repeated one is an error),
  one `## Steps` section; the slug is the file name `YYYY-MM-DD-HHMM-<slug>-plan.md`
  without date and suffix. A `Status:` line is not read: `doc check` prints a warning (exit 0), `doc sync` prints it too
  and sends no status; status lives in the tracker and is set with `doc status`;
- step heading `### Step <id>: <title> [<tags>]`, after sync `### Step <id> (<KEY>-<n>): <title> [<tags>]`; `<id>` is
  `\d+[a-z]?` and unique, the file's order being the step order (ids need not ascend); tags are non-empty comma-separated `[A-Za-z0-9._-]+` tokens, checked against
  `.agents/shared/plan-tags.toml` (found from the nearest ancestor holding `.git` or `.lore`) only when that file exists;
- limits: body 512 KiB, 200 steps, step text 64 KiB, `<id>: <title>` 255 bytes;
- the layout the server renders (`planmarkdown::render`): a blank line after the title and `Version:` lines, `Priority:`
  before `Area:` and a blank line after them, one blank line around every heading. Trailing spaces, extra blank lines and
  the `Version:` line are not compared. A file outside it is refused by `doc check` and by `doc sync` before any call:
  `<file>: not in the server's plan format, after <line>: the file has <line>, the server's format has <line>`.

`doc sync` sends `Priority:` and `Area:` as `priority` and `area` (empty when absent); the server applies them only to
the step tasks it creates, so a value changed by hand later is not brought back.

`create` and `set-fields` take `--area <name|id>`: a uuid is sent as is; any other value is the exact,
case-sensitive name of a live (not archived) area of the project (for `set-fields` the project of the item's key),
resolved through `tracker.areas`; an unknown name is a usage error listing the live areas.

`doc check` then asks the server that every key in the file is a step of this document. `doc sync` refuses an invalid
file and sends nothing; it sends the file's `Version:` as the expected version (absent is 0, a new document;
`--expected-version` overrides), so a copy behind the server gets a Conflict, never the server's current version.
After the call it rewrites the headings that gained a key and the `Version:` line (updated in place, else inserted directly under the title) in one
atomic write, every other byte kept. If that write fails, the error names the new version and each `step id -> key`.
The `Version:` line is written by sync, not by hand.

`doc status <slug> <status> [--from <status>]` sets the document's status (`tracker.setDocumentStatus`; `draft`, `waiting for
approval`, `in progress` or `done`). `--from` is the status the caller expects; without it the CLI reads the current status with
`getDocument` first and sends that, so only a change between the read and the write is a Conflict (naming the stored status); the
same status is Invalid. `doc show` prints the steps with key, state and claim, the last status change when there is one and the recent commits (`--json` for the whole answer);
`doc list` and `doc history` page with a `more:` line; `doc decide` records a decision on the document, as `decide` does for an item.
Commits reach a plan through `commits --plan <slug>` and through a `Task:` naming one of its steps.

Approval is the project admin's: moving a plan into `in progress`, or out of `in progress` or `done`, needs project admin
(`tracker.setDocumentStatus` answers Forbidden to anyone else); every other move needs write. A plan stored with its
structure (one synced by this CLI) in `in progress` or `done` is approved, and `doc sync` of it is a 409 (`plan approved:
change it with tracker plan, then tracker doc export`), printed with the file name and without the behind-the-server hint.

`plan` edits a stored plan on the server (`tracker.editPlan`, write on the project, any status, approved included):
`section` sets the body of a section by title, adding it when absent; `remove-section` removes one (never `Steps`);
`add-step` needs at least one `--tag` and puts the step after `--after <id>`, else first; `remove-step`; `move-step`
(without `--after` first); `tags` replaces a step's tags. An added step gets its task and a removed step's task is
retired; a step id the plan ever had is never reused. Each edit writes a new version and revision. Without
`--expected-version` the CLI reads the current version first; the tags of `add-step` and `tags` are checked against
`plan-tags.toml` like `doc check` does. `doc export <slug> --out <file>` writes the stored body (`getDocument`'s) to the
file in one atomic write; after a `plan` edit it brings the committed plan file back in line. `set-fields` on a step's
task changes the step's title or text in the plan the same way (the plan must read back as the same plan). It writes
only the task item: no new plan version and no `plan_revisions` row, unlike a `plan` edit; the step then reads as edited
after approval when the plan has moved to `in progress` since (derived from the task's history, not stored).

## Merge requests

`tracker mr` calls the review ops with the selected profile. A repository is `--repo <id>`, else the one the
profile's project links (`--project <key>` picks the project); `--repo` with `--project` is a usage error and a project
linking no repository is refused. Every command except `list`, `show` and `rules` acts as the profile's own identity and
refuses a profile whose key `agent session` copied from its caller (see Agent roles).

```
mr list [--repo <id> | --project <key>] [--state open|draft|merged|closed|all]
mr show <id>
mr rules [--repo <id> | --project <key>]
mr set-rules [--repo <id> | --project <key>] [--review on|off] [--round-limit <n>] [--approvals <n>] [--override on|off]
mr set-checks [--repo <id> | --project <key>] <context>... | --none
mr set-approvals [--repo <id> | --project <key>] <branch> <n> | --clear <branch>
mr set-owners [--repo <id> | --project <key>] <pattern> <handle>... | --clear <pattern>
mr create [--repo <id> | --project <key>] --source <b> --target <b> --title <t> [--description-file <path|->]
       [--draft] [--reviewer <handle>]...   (a branch: an id, or a name resolved in a working copy of the repository)
mr ready|close|reopen <id>
mr edit <id> [--title <t>] [--description-file <path|->]
mr reviewers <id> <handle>...
mr comment <id> [--file <f> [--line <l> [--side old|new]]] <body>
mr comment <id> --draft [--file <f> [--line <l> [--side old|new]]] <body>
mr drafts <id> [--delete <draft-id>]
mr send-drafts <id> [--head <h>] [--agent <type>] [--model <m>] [<body>]
mr resolve <id> <comment-id>
mr approve <id> --head <h> [--with-drafts] [body]
mr request-changes <id> --head <h> [--with-drafts] <body>
mr merge <id> --task <item> --agent <type> [--model <m>] [--override <reason>]
```

- `list` reads every page (default `--state open`) and prints each open request with its approvals at the current head.
- `show` prints the id, number, branches, a deleted source branch with when review found it gone and its name when known, state, source head, approvals at the current head, each reviewer with their
  verdict, round and whether it is `current`, `older revision` or `no verdict`, the open thread count, `merge allowed`
  with its blockers, the checks of the source head, and an override when one is recorded. A verdict is given at the source head `show` prints.
- `set-rules` reads the rules and writes them back at the revision it read, so a change made in between is a Conflict. It
  needs lorehub `admin` or `owner` on the repository; no agent role's key allows it.
- Checks: `show` lists under `checks` the required ones in their order (`missing` when never reported) and then the other
  statuses of the head, each with its state, description and URL; `rules` adds the `required checks` line with the list's
  revision and `delete merged branches` on or off (the rule itself is set in the portal). A server without checks answers
  none of these fields and the output has no such lines.
- `set-checks` replaces the whole list with the contexts given (`--none` requires none), at the list revision it reads
  just before, so a change made in between is a Conflict and nothing is written. It needs what `set-rules` needs, with
  `review.setRequiredChecks` in the key's policy.
- Approvals per branch: `rules` adds `branch approvals` with the list's revision and one line per branch, its id and
  number. A server without the numbers answers no such field and nothing is printed.
- `set-approvals` gives one target branch its own number of approvals, 0 to 10, in place of the repository's, or clears
  it. It reads the list and writes it whole at the revision read, so a change made in between is a Conflict and nothing
  is written. A branch is an id or a name, resolved as `create` resolves one; a deleted branch is cleared by its id. It
  needs what `set-rules` needs, with `review.setBranchApprovals` in the key's policy.
- Code owners: `rules` adds `code owners` with the list's revision and one line per rule, its pattern and owners; an
  owner who may no longer review, one whose right was not read and a rule left without an owner are marked. A server
  without code owners answers no such field and nothing is printed.
- `set-owners` sets the owners of one path pattern, or clears its rule; a handle with a space is one quoted argument.
  It reads the list and writes it whole at the revision read, with every other rule as it was, also one a deleted
  account left without an owner, so a change made in between is a Conflict and nothing is written. Patterns that differ
  in case only are one rule. Against a server without code owners nothing is written. It needs what `set-rules` needs,
  with `review.setPathOwners` in the key's policy, which no agent role's key has.
- `create` adopts the open draft of the same source and target (the first push of a branch opens one) instead of opening
  a second: it sets the draft's title and description, replaces its reviewers when any `--reviewer` is given, and makes it
  ready unless `--draft`. Only the draft's author may edit it; another caller gets the 403 naming the draft and its author.
  `--source` and `--target` take a branch id (32 lowercase hex) as given; a name is resolved, as the profile's agent, with
  `lore branch info <name>` (its `ID:` line) in the current directory, after `lore status` shows that directory is a
  working copy of the request's repository. Another repository, no working copy or a failing `lore status` (named by its
  exit code) is a usage error asking for ids; a name `lore branch info` does not know (Lore's not-found exit 79) is an
  error "unknown branch <name>", any other non-zero exit "cannot resolve branch <name>" with the code.
  `edit` keeps the text of the field not given. `reviewers` replaces the whole list.
- `approve` and `request-changes` refuse a `--head` that is no longer the source head (Conflict, nothing recorded).
- Draft comments ([lorehub](lorehub.md)) are comments only their author sees until they are sent. `comment --draft` saves
  one (`draft <id>`; at most 50 per merge request, on an open one) and refuses `--agent` and `--model`: the review that
  sends it declares them. `drafts` lists yours, oldest first (`id  file:line (old)  reply to <thread>  body`), or with
  `--delete` removes one. Commands without these arguments keep posting at once.
- `send-drafts` sends every draft and the optional body as a review with the verdict `comment`: no reviewer row, round or
  gate changes, and the request's author may use it. It needs a draft or a body. A `--head` that moved is a Conflict.
- `--with-drafts` on `approve`, `request-changes`, `review pass` and `review reject` sends your drafts with the verdict,
  as they were read just before. `send-drafts` and `--with-drafts` stop before the review when the drafts cannot be read,
  for any reason (an older server would take the verdict and ignore the list). A draft edited or deleted between the read
  and the send is a Conflict that sends nothing; running the command again is safe, and the CLI does not retry itself.
  The review's agent type and model are stored on every comment it sends. The output says how many were sent
  (`--json`: `sent_drafts`).
- A verdict without `--with-drafts` sends no draft. It then counts yours, waiting at most 3 seconds, and prints how many
  stay unsent (`--json`: `unsent_drafts`). A failed count prints a note (`drafts_note`) and keeps the verdict's exit code.
- `merge` reads `show`'s gate; with `--override <reason>` it records the author's override at the shown source head only when that read says the gate blocks (an already-passing gate is merged without an override or its comment).
  When `merge allowed` is no it stops with the blockers. An override lifts only the review: while a required check is not
  `success`, `--override` is refused before any write. Otherwise, in the current directory's Lore working copy and as
  the profile's agent, it runs `lore branch info <source>` and refuses unless its Latest revision is the reviewed head
  (unreviewed local revisions), then `branch switch <target>`, `branch merge start <source> --message <m>`, and `push`.
  The merge revision's message is the subject "Merge <source name>: <title>" (the whole title, its whitespace runs folded
  to one space; "Merge <source name>" for a blank title), then a blank line and the request's description as written
  (trimmed; left out when blank), then a blank line and a trailer paragraph of `Task: <item>`, `Agent: <type>` and
  `Model: <m>` from `--task`, `--agent` and `--model`. `--task` and `--agent` are required: a missing one is a usage
  error before any request (`--task` is not filled from the profile's claim). Without `--model` the model is the
  `claim_model` of the caller's own claim on `--task` (`tracker.myClaims`, the claims held by or for the caller, a lapsed
  lease included); a task the caller holds no claim on, or a claim without a model, is a usage error asking for
  `--model` before the gate is read. The flags are checked as `lore`'s are (one non-empty line each, trimmed, as `lore`
  trims them; a `--task` key the tracker does not know is refused before the gate is read).
  The trailer paragraph is always the message's last, the paragraph the server reads trailers from, so a description
  that ends in trailer-like lines (`Tests: 5 passed`, `Task: SWG-3`) never becomes the merge revision's trailers. The
  message goes to Lore as one argument and Lore keeps it whole. A Lore
  command that exits non-zero stops the sequence. When the target's Latest is the same before and after the merge start,
  it reports "merge has conflicts"; that message can also mean there was nothing to merge. The working copy is left on
  the target. Review marks the request merged when the push arrives; the command does not wait for that.
  A `lore branch info` output without a `Latest:` line (Lore v0.15.0 and v0.16.0 both print it) is refused, not guessed.
  Squashes and cherry-picks pushed with `lore` are not detected as merges ([lorehub](lorehub.md#merge-detection)); `merge` always
  makes a parent-link merge. The gate is advisory: a developer can still push a merge to the target with plain `lore`.

## Step commands

`tracker step` and `tracker review` run one plan step through a Lore merge request, each command idempotent and resumable.
They run in the repository's Lore working copy (a slot, see Slots, when slots are configured) as the profile's agent (the `lore-merge-request` skill,
`.agents/skills/lore-merge-request/SKILL.md`, says who runs what), need a session key (see Session key and claim files).

```
step start <item> --agent <type> --model <m> [--take-over]
step submit <item> [-m <message>] [--include <path>]... [--extend <path>]... [--extend-area <area>]... [--why <reason>]
       [--desc <text>] [--reviewer <h>]... [--agent <type>] [--repo <id> | --project <key>]
step finish <item> --co-author "<Name> <email>" [--override <reason>] [--agent <type>]
step show <item>
step status <item>
step comments <item>
review start <mr> --agent <type> --model <m>
review pass|reject <mr> [--body-file <path|->] [--with-drafts]
```

`<item>` is the task key, `SWG-<n>`; its branch is `swg-<n>` (the key lowercased). The step's merge request is the
`lore-review` linked `implemented-by` to the task whose source branch is that branch, else the newest whose
description has the line `Closes <key>` (so a merged step whose source branch was deleted is still found); a closed
request is never reopened or replaced.

### Status and the next command

`step status` computes the state from the task, its merge request (`review.get`) and, once merged, the git log of the
current directory; nothing stores it. It prints the state and the one command allowed next (`--json`: `task`,
`task_state`, `merge_request`, `state`, `code`, `next`, `message`). The checks run in the order of the table; a
state with an exit code is printed as that failure.

| State | Exit | Next |
| --- | --- | --- |
| `task-closed` (`obsolete` or `duplicate`) | 0 | none |
| `merged`: request merged, task not yet `done` (`Closes` applies asynchronously) | 0 | `step finish` |
| `not-copied`: merged, no git commit holds the merge message | 0 | `step finish` |
| `done`: merged and copied, or the task is done | 0 | none |
| `claimed-by-other`: someone else holds a live claim | 114 | none, report |
| `closed`: a person closed the request | 123 | none, report to the owner; never reopen or resubmit |
| `draft` | 123 | `step submit` (makes it ready) |
| `source-deleted`: the request is open and its source branch was deleted | 123 | none, report to the owner; a push of a new revision brings the branch back |
| `merge-allowed` | 0 | `step finish` |
| `waiting-for-checks`: the review does not block, a required check is not `success` at the head | 124 | none; a `missing` or `pending` one: stop and report that the build has not finished; a `failure` or `error`: fix the cause and `step submit` |
| `changes-requested`: a reviewer's current verdict | 121 | `step comments` |
| `waiting-for-review`: no verdict at the head, or the code owners are awaited (the message says so) | 120 | none, wait; when the message says nobody can meet a code owner rule, report to the owner: an admin or owner has to change the list |
| `unclaimed`: no merge request, task open or unclaimed | 0 | `step start` |
| `in-progress`: claimed, no merge request | 0 | `step submit` |

Exit codes 110 and above are outside every range Lore uses and mean one thing each (table under Output and exit
codes). A failure carries `state` and `next` beside `error` in `--json`, and `next:` after the text otherwise.
A failing Lore child is never passed through: the step command exits 1 with Lore's code in the message, unless the
code maps to one below.

`step show` prints a plan step's task as its author needs it: the plan's slug and version, the step id and tags, the
area with its path patterns, the state, title and body (`--json` for the whole answer); an item that is no plan step's
task is a usage error. It needs no claim and writes nothing.

`step comments` prints the open threads of the request (top-level, unresolved, every comment page read) as
`<id> · <file>:<line> · <author> · <text>`; `mr resolve` takes the id.

### Start, submit, finish

- `start` reads `lore --json status --scan`: staged changes on `main` are 110 and a branch other than `main` or
  `swg-<n>` is 111. It saves the files already modified or untracked as the session's **baseline** for the task
  (`steps/<profile>/<session>/<TASK>.json` beside the claim files, one file per task so a session holding several tasks keeps
  each baseline, the key upper-cased; a legacy `steps/<profile>/<session>.json` of an older binary is still read, never
  written, when it names the task and no per-task file exists, and an adoption moves it to the per-task path; kept when
  the same task re-runs; a session with no file of its own for the task adopts the newest
  file another session of the profile saved for the same task, moves it and that session's lease to its own session key and
  continues as a re-run, and a file for another task is never adopted; on the task branch with uncommitted work and no
  baseline it is 110), claims the task with `--model` (114 when someone else holds a live
  claim), creates and switches to `swg-<n>`, and logs the event. Each stage is skipped when already done. When slots
  are configured (Slots below) it runs in a slot instead of the cwd; the cwd's staged-change and branch checks do not apply.
- `submit` needs the working copy on `swg-<n>` (else 111) and this session's baseline. The **changed set** is the
  files `status --scan` lists (a move counts as its delete and its add) minus the baseline, plus each `--include`
  (it must be a changed baseline file). A never path in it is 113; staged changes outside it are 110. It stages the set
  by name, commits with `-m` and the `Task:`, `Agent:` and `Model:` trailers (the model of the caller's own claim,
  the agent from `--agent`, else the baseline), adds `Kind: review-fix` while a reviewer's latest verdict is changes
  requested, and pushes; with nothing to commit it pushes only what is not pushed. `-m` is required to commit or to
  open the request, must not hold `Task:`, `Agent:`, `Model:`, `Kind:` or `Co-Authored-By:` lines, and its first
  line is the request's title. Then it creates the request (or adopts the draft the first push opened) on `main`
  with `--desc` as description, a `Closes <key>` line when absent, an `## Out of scope` section (below) and the
  `--reviewer` handles, repository `--repo`, else the project's (`--project`, else the project named by the task key's prefix); a later submit edits the title and
  description of the request it finds and makes a draft ready. A step already merged or done, or a closed task, is
  refused with exit 1; a closed request is 123, someone else's claim 114.
- `finish` needs `--co-author`, the `Co-Authored-By` line of the git copy (the agent's own model identity). A
  request already merged skips the merge; otherwise it needs the state `merge-allowed`, or with `--override
  <reason>` the blocked states `waiting-for-review` and `changes-requested` when the repository rules allow an
  override as `mr merge --override` does (`mr rules`). While a required check is not `success` at the head,
  `--override` is 124 `waiting-for-checks`, also when the review blocks too, and nothing is written. It merges as `mr merge` does, signed with the model of the
  caller's own claim (114 when it holds none) and `--agent` (else the baseline's), then copies the merge into git: the files are those the merge
  revision changes against its first parent (`lore --json revision diff`), the message is the merge revision's with the
  `Co-Authored-By` line, committed as `git add -- <paths>` and `git commit --cleanup=verbatim -m <message> -- <paths>`
  (only those paths; untracked files stay out). Staged changes outside the set are 140. A request merged by an
  earlier run is copied only from a working copy on the target exactly at the merge revision (else 111). The copy is
  **already made** when a git commit whose message holds `Task: <key>` equals the merge message once both lose their
  `Co-Authored-By` lines and git's whitespace cleanup: `finish` then exits 0 with that sha, and `step status` reads
  `done` by the same test. Git runs only `status`, `add`, `commit` and `log`.
  - A merge with conflicts is 130, with no `next`: stop and report, do not resolve it by hand. A push refused because the target moved is 132 with `next` naming
    `tracker lore -- sync <target>@LATEST`; the merge is committed locally, so do not rerun the merge. Recovery
    (sync, resolve, commit, `tracker lore -- push`, then `finish` again, which copies) is manual and untested.
- `start`, `submit` and `finish` log a step event (`tracker.recordStepEvent`: command, exit code, state, a detail
  record, the scope extensions, model and `--on-behalf-of`); a failure to record it prints a warning on stderr and never
  changes the exit code. The reviewer commands write none.

### Scope

A task's scope is its area's path patterns (set in the portal: `tracker.setAreaPaths`, repository-relative globs
matched with `globset`) under the project's mode (`tracker.stepScope`; `warn` when none is set):

- **off**, also for a task with no area or an area without paths: only the never paths are checked.
- **warn**: `submit` passes; the request's `## Out of scope` section lists the branch's files outside the area.
- **enforce**: `submit` refuses the changed files outside the area (112) unless each is covered by `--extend <path
  pattern>` or `--extend-area <area>` (a live area's name, its patterns apply), either with `--why <reason>`. The
  extensions go in the `## Out of scope` section and the step event (`--extend`/`--extend-area` need `--why` and the
  reverse is a usage error).

Never paths, checked in every mode and not extendable: `*.pyc`, `__pycache__/`, `.claude/launch.json`,
`.claude/settings.local.json`, `target/`, `.env*`, `*.pem`, `*.key`. Files in the baseline are never part of a
step unless `--include` names them.

### Review commands

`review start <mr> --agent <type> --model <m>` (`--model` else `TRACKER_MODEL`; both required, one line each) saves the
request's source head and the agent type and model in `reviews/<profile>/<session>.json` beside the claim files.
`review pass|reject`, `mr comment` (without `--draft`) and `mr send-drafts` send the saved agent type and model
(`mr comment`, `mr send-drafts`, `mr approve` and `mr request-changes` also take `--agent` and `--model`, which override them); a session file saved without them
makes `pass|reject` a usage error naming `review start`. `mr show` and `step comments` print them as
`(<agent>, <model>)` after the handle.
`review pass` (approve) and `review reject` (request changes; `--body-file` is required) give the verdict at the
saved head and drop it from the file (`--with-drafts`: see Merge requests); a head that moved since `start` is 122 with `next` `review start <mr>`, and a
verdict without a saved head is a usage error.

## Slots

Slots are enabled when `slots.root` is saved in `<config root>/config.json` (`tracker slot config`) or
`TRACKER_SLOT_ROOT` is set: each orchestrator session's steps run in a slot, a clone of the Lore repository at
`<root>/slot-<n>` over a shared store, so `G:/Projects/swarog` stays on `main` and several sessions run steps at once,
each building in its own `target/`. When neither is set, the step commands work in the cwd as before; plan step 10 of
`parallel-session-slots` removes that mode and makes slot configuration required.

Slot settings live under `slots` in `<config root>/config.json` (`Settings.slots`), shared across harnesses, and each
`TRACKER_SLOT_*` environment variable overrides its matching `config.json` field per field:

| Variable | `config.json` (`slots.*`) | Meaning | On this machine |
| --- | --- | --- | --- |
| `TRACKER_SLOT_ROOT` | `slots.root` | folder holding `slot-<n>` | `G:/lore-work` |
| `TRACKER_SLOT_STORE` | `slots.store` | shared Lore store every clone uses; a usage error when root is set without it | `G:/lore-stores` |
| `TRACKER_SLOT_REMOTE` | `slots.remote` | repository URL cloned; a usage error when root is set without it | `lore://swarog.arcx.dev/swarog` |
| `TRACKER_SLOT_LIMIT` | `slots.limit` | most slots, 1 to 16, default 3 | `3` |
| `TRACKER_SLOT_SWEEP` | `slots.sweep` | program `step finish` runs with `<slot>/target` after freeing the slot; optional | `G:/Projects/swarog/target/debug/targetsweep.exe` |

`SWAROG_ROLLOUT_LOCK` (`G:/Projects/swarog/run/rollout.lock`) belongs to the test tools, see
[testing](testing.md#machine-rollout-lock-and-ad-hoc-tests).

```
slot list [--format text|json]
slot release <n> [--force]
slot config [--root <dir>] [--store <dir>] [--remote <url>] [--limit <n>] [--sweep <program>] [--clear <field>]...
main run -- <program> <args...>
main commit --message-file <file> --paths-file <file>
```

- `slot config` inspects or updates `<config root>/config.json` (`slots`):
  - With no flags it prints each field (`root`, `store`, `remote`, `limit`, `sweep`), its effective value, and its source
    (`env`, `config`, `default` for `limit`, or `-` when unset). With `--json` it prints `enabled` plus `{ "value", "source" }`
    for each field.
  - With `--root`, `--store`, `--remote`, `--limit`, `--sweep`, or repeatable `--clear <field>` (`root`, `store`, `remote`,
    `limit`, `sweep`, or `all`), it updates only the named fields in `config.json` (deleting `slots` when empty) and prints
    the effective configuration. `--clear all` cannot be combined with setting a field, and `--<field>` cannot be combined
    with `--clear <field>` for the same field.

- A **lease** is `<config root>/slots/slot-<n>.json`: `slot`, `path`, `session`, `task`, `profile`, `since` and `state`
  (`cloning` until the clone completes, then `ready`). An empty `task` means the slot is free; `session` stays as the
  slot's affinity. A step's slot is found only through the lease whose `task` is its key. `slots/.lock` (an OS file lock,
  released when the holder dies) guards every change of the leases and is never held while Lore runs.
- The slot for a task is its own lease, else a free one of the same session, else any free one, else a new
  `slot-<n>` (the lowest free number) below the limit, else exit 115 `no-free-slot` whose message lists each slot's session
  and task.
- `slot list` prints one line per lease: slot, path, state, session, task (`-` when free) and since; `--json` or
  `--format json` the leases. `slot release <n>` frees the slot when its `lore --json status --scan` shows no change
  outside the never paths; `--force` frees it regardless and leaves its branch and edits as they are.
- `main run -- <program> <args...>` runs one command in the process cwd under `slots/main.lock`, the main-folder lock
  (an OS file lock; the holder's pid, command and time go to `slots/main.holder`, and a waiter says who holds it after
  2 s), and exits with the command's code (1 when a signal killed it). `step finish` holds the same lock; the main
  session's commit of named paths is `main commit` (the `lore-commit` skill).
- `main commit --message-file <f> --paths-file <f>` is the main session's commit, in the process cwd (slot mode or not), under
  the same lock held for the whole command. The cwd must be the main folder (`.lore` and the git toplevel, else 111
  `not-main-folder`) and on Lore `main` (else 111 `wrong-branch`); both are checked before anything runs. The paths file
  holds one path per line, relative to the main folder or absolute under it; the command writes the Lore `--targets` file
  itself. A first-parent commit among HEAD's last 50 whose message equals the message file's text counts as the git part:
  without one, a path in the file that is not changed in git is 141 `not-changed`, a staged path outside the file is 140
  `staged-outside`, and else `git add -- <paths>` and `git commit --cleanup=verbatim -F <f> -- <paths>` run (the commit-msg
  hook checks the subject). The Lore part is `sync main@LATEST`, `stage --targets`, `commit` with the git message
  unchanged (no trailers added) and `push`, all run with the operator's own lore credentials, not a profile token (no
  `LORE_IDENTITY_TOKEN`, the environment left as it is), resuming where an earlier run stopped: a head revision with the message that
  is pushed is "already committed" (exit 0); one that is not pushed runs only the `push`. A Lore command that fails is 142
  `lore-unfinished` with the rerun as `next`. A refused push (or a remote past the local head) is 132 `push-refused`: the
  git commit and the local Lore revision exist, `next` is `tracker lore -- sync main@LATEST`, then `tracker lore -- push`,
  and the command is not rerun. `git_safety_hook.py` reads the message file for the `Co-Authored-By` trailer, so write it in
  an earlier call.
- `step start` in a slot claims first (114 when another session holds the claim or has a step file for the task; only
  `--take-over` moves the claim, the step file and the lease to this session), then takes the slot. A `cloning` lease
  whose folder has no `.lore` is removed (`lore repository instance delete --repository <dir>`, else the directory is
  deleted) and cloned again with `lore clone <remote> <slot> --branch main --use-shared-store --shared-store-path <store>`.
  A slot newly taken for the task must show no change outside the never paths, else the lease is freed and the exit is
  110 `slot-dirty`; it is then switched to `main` and synced to `main@LATEST`. A re-run, known by this session's step
  file, skips that check. The task branch is created and switched to in the slot, the baseline is the slot's scan, and the
  output gains `slot  <path>` (`--json` and the start event: `slot`). The cwd is not scanned.
- `step submit`, `step status` and `step comments` run Lore in the task's slot when it has a lease; git reads (the task
  log) stay in the cwd.
- `step finish` with a lease takes the main-folder lock after checking that the cwd holds `.lore` and `.git` (else 111
  `not-main-folder`), and holds it until the git copy is made. Unless the request is merged already, it runs in the slot:
  `branch switch main`, `sync main@LATEST`, `branch merge start`, `push` (the sync before `merge start` runs without a slot too).
  In the cwd, the main folder must be on the target branch (else 111 `wrong-branch`, no `next`); it is synced to
  `main@<merge number>`, or to `main@LATEST` when it is already past that number (it only moves forward, so the git copy
  may carry later edits to the same files), and the git copy is made as without slots. Lore exit 44 on that sync (local
  edits to files the merge changes) is 140 `main-folder-dirty`: the merge is pushed, the lease stays, and a rerun after
  the edits are committed or moved continues. Then the lease is freed and the configured sweep program
  (`TRACKER_SLOT_SWEEP`, else `slots.sweep` in `config.json`), when set, runs with
  `<slot>/target`; its failure is a warning on stderr. A step whose git copy exists skips the lock and only frees the
  lease and sweeps. A 132 in a slot names `tracker lore -- --repository <slot> sync|push` and `cd <slot>`.

## Agent roles

Runbook for an implementer and a reviewer agent on one repository:

1. The human account creates two agent accounts (`tracker agent create`).
2. On the repository, the reviewer agent holds the lorehub role `reviewer` (read, presign, review: it may be named a reviewer and give verdicts, but cannot push or open merge requests) and the implementer `developer` or `lead` (`lead`
   also pushes to protected branches).
3. One API key per agent role, under the roles `scripts/lore-install.sh` creates (policies in `scripts/lib/tracker.sh`):
   `apikeysctl create-key --name <k> --role agent-implementer --out <file>`, and the same with `agent-reviewer`.
   `agent-implementer` holds the tracker item ops and the review ops list, openCounts, get, create, edit, ready,
   setReviewers, askOwners, comment, resolve, viewed, viewedFiles, close, reopen, rules and overrideReview; `agent-reviewer` holds
   tracker reads and `tracker.comment`, and the review ops list, openCounts, get, comment, saveDraft, deleteDraft, drafts, resolve, review, viewed, viewedFiles and rules.
   The draft ops belong to a review, so the implementer holds none of them.
   Of the milestone ops the implementer holds `tracker.listMilestones`, `tracker.getMilestone` and `tracker.setItemMilestone`, the
   reviewer the two reads; neither holds the milestone writes (create, edit, close, reopen, delete).
   Of the roadmap ops both hold `tracker.listRoadmaps` and `tracker.getRoadmap` only; neither holds the roadmap writes (create,
   edit, archive or reopen, delete).
   Of the saved view ops both hold `tracker.listViews` only.
   Both hold `tracker.stepScope` and `tracker.stepEvents` and the implementer also `tracker.recordStepEvent`; neither holds `tracker.setAreaPaths`, `tracker.setScopeMode`, `review.setRules` or `review.setRequiredChecks`. The implementer holds `tracker.syncDocument`, `tracker.setDocumentStatus` and `tracker.setFields` (so it can change a step task's title and text; after approval the step reads as edited after approval) but not `tracker.editPlan`, and approval needs project admin besides, so it neither edits the plan with `plan` nor approves it.
4. `tracker agent session <agent> --profile <p> --lore-client <id>` as the human writes both token slots of profile `<p>`
   (`--lore-client` is the Lore login client id). A profile it creates carries the human's API key, marked inherited;
   `tracker --profile <p> profile set-key < <file>` replaces it with the role's key and clears the mark. Until then `mr`
   writes and `tracker lore` refuse the profile.
5. `mr set-rules` is run by a human holding lorehub `admin` or `owner` on the repository, with a key whose role allows
   `review.setRules`; `mr set-checks`, `mr set-approvals` and `mr set-owners` the same way, with
   `review.setRequiredChecks`, `review.setBranchApprovals` and `review.setPathOwners`.

The two roles are used by the existing implementer agents and `core-reviewer`, following the `lore-merge-request` skill (`.agents/skills/lore-merge-request/SKILL.md`).

An API key is not bound to an account: the key in a profile only limits which ops its tokens may call, and nothing ties
it to that profile's agent. A reviewer agent that is given the implementer's profile gets the implementer's ops; only the
LoreHub roles limit pushes.

## Session key and claim files

A lease's token is shown once, in the `claim` answer, and `renew` and `unclaim` need it, so the CLI keeps it in
`claims/<profile>/<session-key>.json`. Explicit `--session <id>` (one non-empty line, trimmed) wins when given;
otherwise the session key is the first set variable of `TRACKER_SESSION_ID`, `CODEX_THREAD_ID`,
`ANTIGRAVITY_ROOT_CONVERSATION_ID`, `ANTIGRAVITY_CONVERSATION_ID`, `CLAUDE_CODE_SESSION_ID` (an empty value counts as
unset).

The chain order serves the nesting we expect:

- `TRACKER_SESSION_ID` overrides any inherited harness variable.
- `CODEX_THREAD_ID` precedes `CLAUDE_CODE_SESSION_ID` because Codex started inside Claude Code inherits
  `CLAUDE_CODE_SESSION_ID` (mirror nesting — Claude Code inside Codex — picks the Codex file unless `--session` or
  `TRACKER_SESSION_ID` is set).
- `ANTIGRAVITY_ROOT_CONVERSATION_ID` precedes `ANTIGRAVITY_CONVERSATION_ID` so Antigravity subagents share the root
  session's claims, step baselines, and slot affinity instead of creating per-subagent session files.

`unclaim` and `renew` act on `--claim`, else `TRACKER_CLAIM`, else the file's one live claim; with none, several or no
session key they refuse with exit 2 and ask for `--claim`. `claim` without a session key is refused (exit 2): pass
`--session <id>` or set one of the session environment variables.

## Output and exit codes

Human text by default, one JSON document with `--json`.

Text output never carries a control, invisible or text-direction character as such (the soft hyphen, U+180E and the
tag characters included): each is written escaped, as `\u{1b}`. Two exceptions pass: the zero-width joiners that
emoji use, and the tag characters of a subdivision flag (a black flag, three to six tag digits or letters, the cancel
tag). Line breaks and tabs stay, and in the server's strings only in the multi-line fields (bodies, a decision's words,
an override's reason): a title, a name or a branch with a line break prints it escaped, on its own line. A name you
pass to a command is matched against the name as the server holds it, so type it as it is, not escaped. `--json`
prints what the server sent. The output of the Lore CLI
(`tracker lore`) and of the program `main run` starts is theirs and passes unchanged.

| Exit | Meaning |
| --- | --- |
| 0 | ok |
| 1 | refused or failed: the server's message verbatim on stderr; `--json`: `{"error":{"status":<http>,"message":"..."}}` on stdout |
| 2 | usage error |
| 3 | `create` found likely duplicates and created nothing (`--json`: the `CreateResult` as sent) |
| 110 | `step start` or `submit`: staged changes (on `main`, or outside the step), or uncommitted work on the task branch with no baseline for this session; `step start` in a slot: the newly taken slot has uncommitted changes (`slot-dirty`) |
| 111 | working copy on the wrong branch (`step finish`: not on the target at the merge revision; with a slot lease: the cwd is not the main folder, or the main folder is not on the target; `main commit`: the cwd is not the main folder, or it is not on `main`) |
| 112 | `step submit` in enforce mode: changed files outside the task's area without an extension |
| 113 | `step submit`: a never path in the changed set |
| 114 | task claimed by someone else with a live lease (`submit`, `finish`: the caller holds no live claim on it; `step start` in a slot: another session's claim or step file, without `--take-over`) |
| 115 | `step start` in a slot: no free slot (the limit is reached) |
| 120 | `step status`, `step finish`: merge request waiting for a verdict at its head, or for a code owner's approval |
| 121 | `step status`, `step finish`: changes requested |
| 122 | `review pass` and `review reject`: the source head moved since `review start` |
| 123 | merge request draft or closed, or its source branch deleted (`step status`, `step finish`; `submit` refuses a closed one) |
| 124 | `step status`, `step finish`: waiting for required checks (a `timeout` wrapper exits 124 too: read `state`) |
| 130 | `step finish`: the merge has conflicts |
| 132 | `step finish`, `main commit`: the push was refused because the target moved |
| 140 | `step finish`: the git copy is blocked by staged changes outside the merge, or (`main-folder-dirty`) the main folder has local edits to files the merge changes; `main commit` (`staged-outside`): staged changes outside the paths file |
| 141 | `main commit` (`not-changed`): a path in the paths file is not changed in git; nothing was committed |
| 142 | `main commit` (`lore-unfinished`): the git commit is made and a Lore command failed; `next` is the rerun |

Codes 110 and above belong to the `step` and `review` commands (Step commands) and `main commit`; `--json` prints the usual `error` object plus `state` and `next`. Existing commands, `mr merge` included, keep their codes.

`tracker lore` is the exception: its exit code is the Lore CLI's own, so a 2 or 3 there is Lore's, not tracker's; a child killed by a signal exits 1. Tracker's own refusals before the child starts (usage, no Lore session, inherited key) keep the codes above.

## Automatic links

The tracker links items to Lore work with no CLI call (`modules/tracker/src/commit_links.rs`, `review_links.rs`). A key
(`AB-1`) in a pushed commit message makes an `implemented-by` link to a `lore-revision` named `<repository>:<signature>`
(`source` `commit`, `source_ref` the same `<repository>:<signature>`; closing intents keep the bare signature); a key in a merge request's title or description makes one to a `lore-review` (`source` `review`). Only
keys of the project linked to that repository count; an unknown key or another project's key makes nothing. A manual
link of kind `implemented-by` is refused (Invalid); `unlink` works, and a redelivered event may add the edge back.
An edit of a merge request adds links, never removes.

A closing keyword (`fix`, `fixes`, `fixed`, `close`, `closes`, `closed`, `resolve`, `resolves`, `resolved`; any case; then
spaces and/or `:`, then one key or a comma list; no letter, digit, `-` or `_` right before the keyword) records a
closing intent in `tracker.close_intents` (key `item_id, source_ref, branch`). Applying an intent sets the item `done`
(history reason `commit-close` or `review-close`) and marks every branch's row of that revision or request. It skips an item
already `done`, `obsolete`, `duplicate` or `needs-decision`. The actor needs `write` on the project, checked as itself:

- a push to the default branch (or the unseeded creation of it) by a `pushed_by` with `write` closes at once, applying every
  unapplied intent of its revisions; any other push, and a push with no `pushed_by` or a reader, only records;
- a merge into the default branch (`into_default_branch`) by a `merged_by_id` with `write` applies the unapplied intents
  of the source branch and the keywords in the request's title and description; a merge into another branch only links
  and carries those intents to the target branch;
- an authz error fails the handler, so the event is redelivered (worker backoff, pause after 20 failures).

The same delivery writes a `tracker.commits` row per revision of a repository linked to a project, keyed on (repository,
signature), whether or not the message names an item: the pusher (`pushed_by`, the one verified field), Lore's
`committed_by`, `created_by` and `committed_at`, the subject, and what the message's last paragraph declares when every line
of it is `Token: value` (the commit hook's grammar, `modules/tracker/src/trailers.rs`): `Model:` else the name of the first
`Co-Authored-By:`, `Agent:`, `Task:` (kept as `task_key`, and as `task_item` when it names an item of that project), `Kind:`,
`Claude-Session:`, and the `(<plan> step <id>)` suffix of the subject. These are declared by whoever made the commit and never
checked against the account. A redelivery or rewind writes nothing new; a row written while Lore's metadata could not be read
is filled by a later delivery that read it. Read with `tracker commits`.

An item a human reopens is not closed again by a redelivery. The new subscriptions (`tracker.commit-links-pushed.v1`,
`tracker.commit-links-created.v1`, `tracker.review-links-opened.v1`, `-updated.v1`, `-merged.v1`, all `AfterRegistration`)
join the topic and subscription goldens at F1.11. Boot refuses a `tracker` schema without the `commit` and `review` link
sources or a `close_intents` key with `branch`, or a `links` table without `links_lore_revision_check`: a local database is dropped with `DROP SCHEMA tracker CASCADE`; the Hetzner host needs a forward migration at deploy, with the owner's go.

## Limits

- Subagents of one harness session share its claim file; every change to it is made under the file's lock.
- Nothing in the CLI reads item history.
- The file wins over the stored document body on every sync of a plan that is not approved; an approved plan changes only with `plan`.
