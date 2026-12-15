# Repository = project: Issues and Docs inside the repository

Status: in progress
Version: 1

## Context

Owner, 2026-12-15: "caly ten projects i repositories nam sie rozjechalo ... mialby jak na github, czyli jedno
repozytorium - jeden projekt. Po drugie klikniecie na Docs/Issues w repozytorium przenosi poza repozytorium do
strony projects, co jest bez sensu, to powinno byc zintegrowane razem."

Closed owner decisions (2026-12-15):

- Live system, no wipe: no `DROP SCHEMA` on the host; a schema change is a forward migration that keeps the data.
- Project keys stay manual (2-10 capital letters); `SWG` stays. A repository gets its project when someone sets a key
  in the repository's Settings.
- The existing pages (`/tracker`, `/tracker/new`, `/t/{key}/...`) stay for now. This plan adds the repository
  routes next to them and changes only where the repository page links.
- This plan and its steps live in the tracker (`tracker doc sync` into project `SWG`).

Excluded: removing `/t/...` or `/tracker`; a derived project key; any data wipe; the CLI's `--project` entry point
(agents keep `profile --project SWG`).

The split came from roadmap `docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md:20-21,35-37` (a project
"optionally links one Lore repository"); this plan replaces that for the portal and for project creation.

### What exists (research 2026-12-15)

- `tracker.projects` (`modules/tracker/src/schema.rs:57-70`) already holds a nullable `repository`; the unique index
  `projects_repository` (`schema.rs:338`) forbids two projects per repository. The one live row (SWG) is linked.
  **No table change is needed**, so this plan writes no forward migration.
- `tracker.create` (`api/tracker/api/src/lib.rs:187-201`, `modules/tracker/src/service.rs:361-382`) takes key,
  name, description, public and needs the global `create-project` action. `setRepository` (`lib.rs:252-283`,
  `service.rs:450-470`) links later and checks lorehub `admin`/`owner` on the repository through `may_link`
  (`service.rs:270-280`, an `AuthzQuery` on kind `lorehub`, no lorehub dependency).
- **Why extend `create`, not a new op:** `insert_and_grant` (`service.rs:315-357`) already handles the pending row,
  the creator grant and the repeat by the same caller. A new op would duplicate it.
- **Both link paths stay.** The owner kept the `/t` pages, so `setRepository` and its form
  (`portal/src/tracker_settings_pages.rs:39`) stay next to the new create path; both write the same column and the
  unique index keeps it 1:1.
- The portal finds a repository's project with `tracker.projectByRepository` (`portal/src/browse_pages.rs:295-308`,
  `linked_project`, best-effort inside `read_budget::within`, keeps only the key). Tracker pages build links from
  `ProjectChrome` (`portal/src/tracker_pages.rs:159-208`) plus hard-coded `/t/{key}` builders
  (`tracker_items_pages.rs:366,449,571,673`, `tracker_item_detail.rs:88`, `tracker_docs_view.rs:317`,
  `tracker_item_view.rs:412`, `tracker_settings_pages.rs:204`); templates hold no `/t/` literal. The templates use
  minijinja (`portal/Cargo.toml:36`), which supports `{% extends layout %}`.
- **Why reuse the renderers, not copy them:** `render_items` (`tracker_items_pages.rs:413`),
  `render_item_with_forms` (`tracker_item_detail.rs:194`), the docs renderers and `render_settings`
  (`tracker_settings_pages.rs:290`) all take the key; a `/r/{id}/...` handler resolves the project by repository and
  calls them with a link base and the repository view.
- Access: every tracker read still checks tracker `read`, so under `/r/{id}` a caller needs both the repository
  listing and the tracker grant (decision 3).
- On `lorehub.repository_changed{unregistered}` tracker sets the link to NULL and keeps the project
  (`modules/tracker/src/repository.rs:20-38`). This stays; such a project is reachable only through `/t/{key}`.

### Decisions this plan takes (recommendations, owner may change before approval)

1. Creating a project with a repository is allowed to lorehub `admin`/`owner` of that repository (`may_link`),
   without the global `create-project`; creating one without a repository keeps the global action.
2. The settings form asks only for the key; the name defaults to the repository's name, the visibility to the
   repository's when it is known (`browse_pages.rs:428-430`), else private.
3. Under `/r/{id}` a caller needs both the repository listing and tracker `read`; repository roles do not grant
   tracker access in this plan (that is `docs/todo/tracker.md:17-18`, a separate change).
4. Tracker settings live at `/r/{id}/settings/tracker` (gated by tracker `admin`), linked from a new
   "Issues & Docs" panel in `/r/{id}/settings`.
5. A link to another project's item or document keeps `/t/{other}`; only the page's own project uses `/r/{id}`.

### How the steps run (owner, 2026-12-15: "do git mozesz commitowac jak do tej pory, ale do lore testujemy workflow czy dziala")

Steps 2-6c run as the agent workflow on Lore (rule: `.agents/shared/core-rules.md` **Lore commits**; agent rules:
the "In swarog" sections of `.claude/agents/lore-implementer.md` and `lore-reviewer.md`). Each step is a `SWG` task:

1. The main session checks that `git status` and `lore status --scan` list no dirty tracked file among the step's
   files, then dispatches `lore-implementer` with the task key, the step, the files and the tests.
2. The implementer claims the task, works on branch `swg-<n>` in this folder, commits through
   `tracker --profile implementer lore --task SWG-<n>`, pushes, opens the merge request with reviewer
   `reviewer #7285` and stops with its id and head.
3. The main session dispatches `lore-reviewer` (its own clone in `G:/References/swarog-review`, read-only, no builds),
   then resumes the implementer with the verdict; at most 2 rounds (the repository's round limit). `main` is not
   protected, so the implementer's `developer` role is enough for `mr merge`.
4. After the merge the main session git-commits the same paths with `Task: SWG-<n>` (`lore-commit` skill, "After a
   Lore agent step") and closes the task. No Lore commit follows: Lore already holds the change.

While a step is out, the main session makes no git or Lore commit in this folder. Each brief carries the
safe-verification rules: the implementer runs the step's `cargo test` with the shared target directory, one rollout at a
time.

Steps 1, 7a, 7b and 8 run as main-session work: git commit, then the plain Lore commit.

## Steps

### Step 1 (SWG-1): Mockups for Issues, Docs and the tracker key in the repository [mockup-implementer, sonnet, medium]

(a) `UILayout/portal/repo-files.html`, `repo-files-anon.html`, `repo-folder.html`, `repo-locks.html`,
`repo-merge-requests.html`, `branches.html`, `history.html` and `repo-settings.html` gain Issues and Docs tabs;
`repo-settings.html` gains the "Issues & Docs" panel (key field when no project; key, name and a "Tracker settings"
link when linked); `tracker-items.html`, `tracker-items-anon.html`, `tracker-item.html`, `tracker-item-new.html`,
`tracker-docs.html`, `tracker-doc.html` and `tracker-project-settings.html` get a repository-layout version (repo
head and tabs, the tracker sub-head under it). (b) The mockup is the spec for Steps 3a-6. (c) Plain copies of the
existing repo chrome; ugly is fine, the owner restyles. Republish the claude-artifacts copies of every changed mockup.

### Step 2 (SWG-2): `tracker.create` takes an optional repository [core-implementer, opus, medium]

(a) `api/tracker/api/src/lib.rs` `create` gains `repository: &str` (empty = none; additive, generated requests are
already `#[serde(default)]`, `core/opsapi/src/databind.rs:33-35`); `modules/tracker/src/service.rs`
`create`/`insert_and_grant`; `modules/tracker/src/store.rs` (new `set_pending_repository`);
`modules/tracker/src/conformance.rs:207-221`; `tools/conformance/src/policy.rs` (`key("tracker.create","repository",External)`
next to `setRepository`'s at 567-569, plus its CapCase near 4777); callers `portal/src/gateway/tracker.rs:150-158`
and `portal/src/fake_gateway/tracker_ops.rs`; `modules/tracker` tests. (b) Step 6 calls it. (c) A non-empty
repository is checked with `is_repository_or_empty` (`service.rs:84`) and gated by `may_link` (decision 1) instead
of `create-project`. After `insert_project` returns the pending row, `set_pending_repository` runs
`UPDATE tracker.projects SET repository = $2 WHERE id = $1 AND NOT granted AND (repository IS NULL OR repository = $2)`
(the existing `store::set_repository` only touches granted rows, `store.rs:173-188`), also on the same caller's
repeat path (`service.rs:331-337`), then `grant_and_mark` as today. A unique violation on `projects_repository` runs
`store::delete_pending` (`store.rs:139`) and answers Conflict `REPOSITORY_TAKEN`. A grant that answers Unavailable
leaves the pending row holding the repository; the same caller's retry completes it (as today for the key). No table
or SQL-function change. Tests: a repo admin without `create-project` creates and links; a non-admin is Forbidden;
an invalid repository is Invalid; a repository already linked is Conflict `REPOSITORY_TAKEN` and leaves no row with
that key; a retry after a failed grant completes with the repository. The contract golden gains one `rpc-arg` line,
blessed in Step 8.

### Step 3a (SWG-3): Portal: repository layout for tracker pages [core-implementer, opus, medium]

(a) `portal/src/browse_pages.rs`: `linked_project` returns the whole `Project`; a new `open_with_project` for the
`/r/{id}` tracker routes runs the project read as required (errors pass on as tracker errors, NotFound when the
repository has no project) instead of the best-effort read the Files page keeps. `portal/src/tracker_pages.rs`:
`ProjectChrome` gains the link base (`/t/{key}` or `/r/{id}`) used by `href`, `docs_href`, `new_item_href`,
`settings_href`, and an optional repository view. New `portal/src/templates/repo-tracker.html` extends `repo.html`
(repo head, tabs, the tracker sub-head with "New item", the anonymous "public projects only" banner, the tracker
`head` styles from `tracker-project.html`) and exposes the `project_crumb`/`project_body` blocks; the tracker
templates `{% extends layout %}` with `layout` set by the renderer. (b) Steps 3b-6 render through it. (c) No route
yet; unit tests: `ProjectChrome` under both bases; a required project read turns a tracker 503 into the tracker
error page, not 404.

### Step 3b (SWG-4): Portal: Issues tab and the items list under the repository [core-implementer, opus, medium]

(a) `browse_pages.rs:436-440` (`Opened::view` tab hrefs `/r/{id}/issues`, `/r/{id}/docs`), `repo.html:43-48` (`on`
state), `tracker_items_pages.rs` (`render_items` takes the base and repository view; builders 366, 449, 673;
`GET /r/{id}/issues` in `tracker_items_pages::public_routes`, the optional-session router, `portal/src/main.rs:150-185`),
`portal/src/fake_gateway/tracker_ops.rs` (`projectByRepository` for a linked project). (b) Needs 3a. (c) The handler
calls `open_with_project`, then `render_items(project.key, base, repo view)`. Tests: `tracker_items_pages_tests.rs:392`
asserts the new tab hrefs; `/r/{id}/issues` lists items with links under `/r/{id}`; an anonymous visitor sees a public
repository's public project; a repository without a project is 404; `/t/{key}` still renders with `/t/` links.

### Step 4 (SWG-5): Portal: item detail, new item and item actions under the repository [core-implementer, opus, medium]

(a) `tracker_item_detail.rs` (`safe_item_href` at 88, routes 49-61), `tracker_item_mutations.rs` (redirects
168-402), `tracker_item_view.rs:412` (doc link rows, decision 5), `tracker_items_pages.rs:571` (new-item candidate
links); routes `GET/POST /r/{id}/issues/new`, `GET /r/{id}/issues/{n}` and the seven item POSTs under
`/r/{id}/issues/{n}/...`; fake gateway as needed. (b) Needs 3a. (c) `{n}` becomes `{KEY}-{n}` for
`item_project_key` (`tracker_item_detail.rs:79`); the project check at `tracker_item_detail.rs:231` keeps refusing
another project's item. Each POST redirects to the base the form came from. Tests: detail and a state change under
`/r` redirect under `/r`; the same under `/t` stay under `/t`; a link to another project's item stays `/t/{other}`.

### Step 5 (SWG-6): Portal: Docs under the repository [core-implementer, opus, medium]

(a) `tracker_docs_pages.rs` (routes 47-53, redirect 510), `tracker_docs_view.rs:317` (`doc_href`; cross-project
links per decision 5); routes `GET /r/{id}/docs`, `GET /r/{id}/docs/{slug}` and the decision POST under it, in the
docs `public_routes`. (b) Needs 3a. (c) As 3b. Tests: list and detail under `/r`, decision redirect under `/r`, a
`CORE-1` reference from an `ASH` doc stays `/t/CORE` (`tracker_docs_pages_tests.rs:342`).

### Step 6 (SWG-7): Portal: tracker key in repository Settings and tracker settings under the repository [core-implementer, opus, medium]

(a) `portal/src/manage_pages.rs` (`/r/{id}/settings`, 360-428) and `templates/repo-settings.html` gain the
"Issues & Docs" panel; `POST /r/{id}/settings/tracker/create` calls `tracker.create` with key, name = repository name,
public per decision 2, repository = id, then redirects to `/r/{id}/issues`; `GET /r/{id}/settings/tracker` and its
POSTs reuse `render_settings` (`tracker_settings_pages.rs:290-321`) and its handlers with the base (`settings_href`
at 204, redirects 461-708; delete still redirects to `/tracker`); `portal/src/gateway/tracker.rs` `create` passes the
repository; fake gateway `create` stores it. (b) Needs Steps 2 and 3a. (c) The panel shows behind the existing
`manages()` gate; errors (bad key, key taken, `REPOSITORY_TAKEN`) re-render the settings page with the message.
Tests: create from settings links the project and the Issues tab appears; a taken key re-renders with the error;
unknown visibility creates a private project; tracker settings under `/r` need tracker `admin`.

### Step 7a (SWG-8): Tracker and portal docs [docs-writer, sonnet, medium]

(a) `docs/reference/lore-portal.md` (30-37, 48-50, 77-93: the `/r/{id}/issues|docs|settings/tracker` routes and
decisions 3 and 5), `docs/reference/tracker-cli.md` (87-107: a project is created from repository Settings),
`docs/roadmap/feature-tracker.md` (new row, added 2026-12-15), `docs/todo/tracker.md:13-14` narrowed to what is left
(no auto-created project; Enable lives in Settings, not on the Issues tab). (b) After the code, so the docs describe
what landed. (c) Plain doc updates.

### Step 7b (SWG-9): The no-wipe rule [docs-writer, sonnet, medium]

(a) The wipe rule is rewritten to the owner's 2026-12-15 ruling (no DROP on the live host; a schema or contract
break is a forward migration that keeps the data, written per change with the owner's go) in `AGENTS.md:56`,
`.agents/shared/core-rules.md:132-142`, `.agents/shared/gamebackend.md:235-245`, `.claude/rules/domain-modules.md`
(152, 224, 233-234, 363-364), `.agents/skills/add-game-module/SKILL.md:62` and its `.claude/skills` mirror,
`.agents/shared/research-navigation.md:38`, `docs/reference/decisions-are-final.md:16-18`,
`docs/reference/tracker-cli.md:301`, `docs/reference/lorehub.md:266-267`, `docs/reference/event-plane-ops.md:159,199`.
(b) Independent of the code; after 7a so one docs agent
is out at a time. (c) The schema remedy strings in `modules/tracker/src/schema.rs:251-309` and `lifecycle::Ddl`'s
create-only rule stay as code.

### Step 8 (SWG-10): Goldens and verification [main]

Bless the contract golden changed by Step 2, then `verifyctl` once (safe-verification). Redeploy the portal and
tracker on the Hetzner host with the host profile (no table change, so no DB step); the owner checks
`/r/c77ca13733cad002678a2aa1b4654ef2/issues` and the settings panel by hand.
