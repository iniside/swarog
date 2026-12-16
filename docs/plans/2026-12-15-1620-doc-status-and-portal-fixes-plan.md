# Document status in the tracker, scrolling tables and diffs, merge request side panel
Version: 4

## Context

Owner, 2026-12-15, on the Lore portal: plans cannot be marked done ("nie mam mozliwosci oznaczyc go jako done.
Przydalby sie jakis przycisk"), then "Status to powinien byc zapisany w bazie danych. i to jest zrodlo prawdy a nie
rozwalny po plikach"; tables run past their panel at the standard width ("Zamiast tego powinien sie pojawic
scrollbar"); diffs cut long lines ("brakuje scrollbarow wiec pliki sa po prostu uciete horyzontalnie"); the merge
request side panel lacks "ktory to commit na branchu" and "link do issue"; then "to nawet nowe issues mozesz plan
zrobic". On raw link ids: "nawet jak nie jestem [zalogowany]. To i tak nie powinno byc widac samych ID bo to wyglada
odstraszajaco" and "Widoczne ID dla wszystkich to moze maly ale jednak security leak. nie chcemy tego jesli nie
musimy". Issues: SWG-44 (raw link ids), SWG-45 (status), SWG-46 (tables, and the item page Links table under the
right column), SWG-47 (merge request panel), SWG-48 (diffs).

Outcome: a document's status is set in the portal and the CLI and stored only in the tracker database; plan files stop
carrying it. Every portal table and diff scrolls inside its box. The merge request panel shows the head commit, the
branches and the issues the merge request implements. A Lore link the viewer cannot resolve shows no id.

Excluded: SWG-12 (review model, its own plan), ordered status transitions, a status change that also
records a decision, a portal-only CSS layer, admindiff/admincheck.

### What exists (research 2026-12-15)

- **Status.** `tracker.documents.status` (`modules/tracker/src/document_schema.rs:27-29`, CHECK on
  `DOC_STATUSES`, `api/tracker/api/src/documents.rs:16`) is written only by `tracker.syncDocument`, copied from the
  file's `Status:` line (`tools/tracker-cli/src/plan.rs:118-130`; the whole file, `Status:` included, is the body,
  `plan.rs:96,194`). The update branch fires on `(doc_type, status, title, body)` (`document_store.rs:153-169`) and
  bumps `version`; `document_revisions` (`document_schema.rs:45-58`) keeps no status, so past statuses are lost.
- **Precedent for a document write outside sync.** `tracker.documentDecision` (`api/tracker/api/src/items.rs:384-400`,
  `modules/tracker/src/decisions.rs:253-303`): input checks, `visible`, `granted` WRITE, `effective_member`, one SQL
  function, version and revisions untouched. Portal form: `portal/src/tracker_docs_pages.rs:540-584`,
  `templates/tracker-doc.html:100-115`; CLI `doc decide` (`tools/tracker-cli/src/doc_read.rs:132`).
- **Why not extend `syncDocument`.** It locks the steps and checks `expected_version` (`document_store.rs:89-128`); a
  status-only sync would collide with step edits and keep the file as a writer, the dual source the owner ruled out.
  **Why not the decision op.** Its rows are free text with no structured status.
- **Tables.** The portal serves `UILayout/design-system/components/bundle.css` (`portal/src/assets.rs:13-19`), shared
  with the admin (`core/admin/src/assets.rs:7-9`). `.tbl td` is `nowrap` (`bundle.css:260-262`); `.tbl-wrap
  {overflow-x:auto}` (`:258`) is used by the admin only; about 45 portal tables sit bare in `.panel-body.flush`,
  which has no overflow rule (`:227`). Diffs: `.dfile {overflow:hidden}` (`:559`) with `.dv .c {white-space:pre}`
  (`:566`) clips long lines. The per-line `comment` link (`templates/file-diff.html:47`) is styled only by inline
  blocks in `revision.html:11` and `merge-request-files.html:13`.
- **Merge request page.** `portal/src/merge_request_pages.rs` already reads the branch names (`Head{source,target}`,
  `branch_names.rs:53-85`) and `mr.source_head` (hex signature, `api/review/api/src/lib.rs:166-189`); the panel
  (`templates/merge-request.html:159-189`) shows neither. The tracker links an item to a merge request
  (`implemented-by`, `to_kind lore-review`, `to` = merge request id) from keys in its title and description
  (`modules/tracker/src/review_links.rs:57-72,108-115`), but no read answers "which items link this target":
  `item_links` is keyed by item, `list_items linked:` and `commits(item=)` take item keys
  (`modules/tracker/src/query.rs:3,90`). Index `links_to_idx (to_kind, to_id)` exists (`schema.rs:389`).
- **SWG-44.** Both 16:37 views of SWG-39 reached the portal with no session: a session's failed exchange always
  logs first (`portal/src/auth/exchange.rs:50-55`) and none did; only the no-session branch
  (`portal/src/lore/browse.rs:182`) requests the anonymous token silently, and `review_title` returns early without a
  bearer (`portal/src/tracker_item_links.rs:80`). Signed in, the titles show (owner screenshot 16:27). The defect is
  the fallback: a row whose target is not read keeps `raw_to` as its label (`tracker_item_links.rs:44-52`), the
  repository id and signature or the merge request uuid, for any viewer the read fails for.

### Decisions (proposed, for approval)

1. **One writer: `tracker.setDocumentStatus`.** New op beside `documentDecision`: project, slug, status,
   `from_status` (compare-and-set; a different current status is a Conflict naming it), on-behalf-of, model. Needs
   WRITE, the right that sets status through sync today. It does not change the document's version or revisions, so
   the next `doc sync` never conflicts with it. Each change writes a row to a new table
   `tracker.document_status_changes` (document, from, to, actor, on behalf of, model, at): a new table, no change to
   an existing table on the live host. `Document` gains the last change (who, on behalf of, model, when) additively,
   shown in the document page's Provenance.
2. **The file never sets status.** `tracker.sync_document` creates a document as `draft` and never writes status
   afterwards; status leaves the change check. The `syncDocument` `status` field stays on the wire (no contract
   break), documented as ignored; the CLI sends an empty value. Removing the field later is a separate contract
   change for the owner.
3. **Plan files drop `Status:`.** The CLI no longer reads it: a `Status:` line is a `doc check` warning ("status
   lives in the tracker: tracker doc status") and is not sent. `Version:` moves to the line right under the title
   (the parser and the post-sync rewrite in `tools/tracker-cli/src/doc.rs:158-169` both follow), and a file that
   still has `Status:` with `Version:` under it keeps parsing, so nothing breaks before Step 9 strips the lines.
   `tracker doc status <slug> <status> [--from <status>]` sets status.
4. **Tables and diffs scroll in the shared CSS.** `.panel-body.flush { overflow-x:auto }` and `.dfile` `overflow-x:auto`
   (corners still clip) in `bundle.css`; the item page Links target cell wraps (`td.wrap`), so long commit subjects break instead of pushing the
   table under the right column; `branches.html:41`, the one table directly in `.panel`, gets a
   `.tbl-wrap`. Accepted consequences: table headers stick to the panel body, not the page (the admin's `.tbl-wrap`
   tables already behave so); the key-value tables of the right-hand columns scroll instead of overflowing. In a
   diff, thread rows and the line form stay in view: `.dfile` is an inline-size container and their cell content is
   `position: sticky; left: 0; width: 100cqi`. The line `comment` link moves to one `bundle.css` rule, shown on row
   hover and focus, same href. Menus are `position: fixed` (`bundle.css:294-296,306`) and are not clipped.
5. **An unresolved Lore link shows no id.** When a lore-revision or lore-review target is not read (no session,
   no access, a failed or late read), the row reads "commit" or "merge request" with a dimmed "not available to
   you", and carries no id anywhere in the HTML: no label, no href, no title attribute. The tracker API still
   returns the raw `to` to item readers (`item_links`, `public_item_links`); hiding it there is a contract change
   left to the owner (leftover below).
6. **Issue lookup is the tracker's real link.** New read op `tracker.itemsLinkedTo(project, to_kind, to)`: the portal
   resolves the project from the merge request's repository (`projectByRepository`, the project review links are
   written into, `modules/tracker/src/review_links.rs:107-115`); the op checks read on that project
   (`read_scope_to`, `modules/tracker/src/links.rs:193-209`) and returns the items with an `implemented-by` link to
   the target (`links_to_idx`): key, title, state, and the plan slug and step id when the item is `part-of` a
   document. `to_kind` is `lore-review` or `lore-revision`, anything else Invalid. A public variant serves a
   signed-out caller on a public project, as `publicItem` does.

New ops are routed by `#[http]` alone (the gateway learns tracker routes at runtime,
`cmd/gateway-svc/src/lib.rs:191-198`); each new op is added to `opscatalog/src/generated.rs` (regenerated) and to
the API key policies in the repo: `scripts/lib/portal.sh:150` (portal: set status, both linked-items reads),
`scripts/lib/tracker.sh:12` (the CLI role; `:17` implementer agents get set status too, `:18` reviewers do not),
the dev seed role `modules/apikeys/src/lib.rs:136-144`, checked by `scripts/tests/lore_install_test.sh`.

Runs after `docs/plans/2026-12-15-1405-tracker-item-fields-plan.md` (its Step 3 changes `tools/tracker-cli/src/plan.rs`,
its Step 5 the goldens). Code steps go through the Lore merge request flow (`lore-merge-request` skill). Goldens and
verifyctl once, in Step 8.

Leftover for the owner (not in this plan): `tracker.itemLinks` / `publicItemLinks` hand the raw lore link `to` to
every item reader, including anonymous readers of a public project (contract change, SWG-44 follow-up).

## Steps

### Step 1 (SWG-51): mockups for the status control and the merge request panel [mockup-implementer, sonnet, low]

(a) `UILayout/portal/tracker-doc.html` (a status select with a Set button in the header next to Record decision, for
a caller with WRITE; Provenance gains "Status set by ... at ..."), `UILayout/portal/merge-request.html` (Details gains
Branches `source -> target`, Head `rev:N · abc1234` linked to the revision, and an Implements block listing
`SWG-39 title` with its step). (b) Steps 5 and 7 build against them. (c) Ugly is fine; the main session republishes
the claude-artifacts copies after the commit.

### Step 2 (SWG-52): tables and diffs scroll inside their box [mockup-implementer, sonnet, low]

(a) `UILayout/design-system/components/bundle.css` (decision 4: `.panel-body.flush`, `.dfile` and its container,
the thread-row and line-form stickiness, the `.dv td.k` hover rule), `portal/src/templates/branches.html:41`
(`.tbl-wrap`), the inline `.dv td.k` blocks in `portal/src/templates/revision.html:11` and
`merge-request-files.html:13` removed. (b) Independent of the rest; early so the fix ships first. (c) Decision 4.
Test: a portal test that the served `/assets/bundle.css` carries both overflow rules (`portal/src/tests.rs:145`
reads that route). The implementer checks one diff with a long line and an open thread in the browser
(`UILayout` preview or the dev portal); the owner checks the SWG-46/48 pages at the standard width after the deploy.

### Step 2b (SWG-53): unresolved Lore links show no id [core-implementer, sonnet, low]

(a) `portal/src/tracker_item_links.rs` (the fallback of `title`, `:43-55`), `portal/src/tracker_item_view.rs` link rows
(`raw_to` never rendered for a Lore kind), `templates/tracker-item.html` link cell, the item detail tests. (b)
Independent. (c) Decision 5. Tests in `tracker_item_detail_tests.rs`: a signed-out viewer of a public project whose
repository is private gets "commit" and "merge request" rows and the page body contains neither the repository id,
the signature nor the merge request uuid; a signed-in reader still gets the titles (the existing
`lore_links_show_commit_subject_and_merge_request_title_the_caller_reads`, `:380-425`); a late read falls back the
same way. Revert the fallback and the no-id test fails.

### Step 3a (SWG-54): sync never writes status [core-implementer, opus, medium]

(a) `modules/tracker/src/document_store.rs` (`tracker.sync_document`: insert as `draft`, status out of the change
check at `:168` and out of the `UPDATE`), `api/tracker/api/src/documents.rs` / `items.rs` (the `status` field and
the op doc say ignored), `tools/splitproof/src/tracker_checks.rs:744` if it relies on the value. (b) Before 3b, so
the new op is the only writer from its first commit. (c) Decision 2. Tests in `document_store_tests.rs`: a new
document is `draft` whatever status the request sends; a re-sync sending another status leaves the stored status
and bumps nothing when nothing else changed (revert and it fails).

### Step 3b (SWG-55): `tracker.setDocumentStatus` [core-implementer, opus, medium]

(a) `api/tracker/api/src/items.rs` (the op, `#[http]` POST beside `document_decision`), `documents.rs` (input type;
`Document` gains the last change), `modules/tracker/src/items.rs` (op impl beside `document_decision`, `:677`),
`decisions.rs` or a new `document_status.rs` (guards as `doc_record_decision`), `document_schema.rs` (the table),
the SQL function, `document_reads.rs` (get and public get return the last change), `purge_schema.rs` (sweep entries
for the actor and on-behalf-of columns, `purge_columns_tests.rs:95-107`), `tools/conformance/src/policy.rs` (project
Opaque; slug, model, on_behalf_of Validated with CapCase probes as at `:4420-4466`; status and from_status Opaque
closed vocabulary) with the probes in `modules/tracker/src/conformance_reads.rs`, `opscatalog/src/generated.rs`
regenerated, the policies listed under the decisions. (b) Steps 4 and 5 call it. (c) Decision 1. Tests: a set writes
the status and one history row, leaves version and revisions alone, and `get` returns the change; a wrong
`from_status` is a Conflict with no write; a caller without WRITE or a hidden document is refused; an unknown status
is Invalid before I/O; the purge column test passes with the new table.

### Step 4 (SWG-56): CLI `doc status`, `Status:` out of the format [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/plan.rs` (`Status:` not read, a warning; `Version:` under the title, the old position
still accepted, `:118-139`), `doc.rs` (send an empty status; the post-sync rewrite `:158-169` places `Version:`
under the title and no longer needs `Status:`), `doc_read.rs` (`doc status` beside `doc decide`, `:132`),
`routes.rs`, `main.rs` usage text, `docs/reference/tracker-cli.md` (Plan files `:151-169`, the command). (b) Needs
3a and 3b. (c) Decision 3. Tests in the crate: a file without `Status:` checks, syncs and gets its keys and
`Version:` written under the title; a file with `Status:` and `Version:` under it still parses, warns and sends no
status; a re-sync of the rewritten file is accepted; `doc status` sends slug, status and `--from`; the route-table
test covers the op.

### Step 5 (SWG-57): status control on the document page [core-implementer, sonnet, medium]

(a) `portal/src/tracker_docs_pages.rs` (POST `/t/{key}/docs/{slug}/status` and the `/r/{id}/...` twin on the decision
pattern `:540-584`: CSRF, refusal banner, form kept), `portal/src/gateway/tracker.rs`, the fake gateway with the
document fakes moved out of `portal/src/fake_gateway/tracker_ops.rs` (943 lines, cap 1000) into
`fake_gateway/tracker_doc_ops.rs`, `templates/tracker-doc.html` per Step 1, Provenance's last change. (b) Needs 3b.
(c) Tests in the docs page tests: a WRITE caller sees the control and a POST sets the status; a reader sees no
control and a POST is refused; a Conflict re-renders with the current status named; Provenance shows the last change.

### Step 6 (SWG-58): `tracker.itemsLinkedTo` [core-implementer, opus, medium]

(a) `api/tracker/api/src/items.rs` (the op and its public variant), `modules/tracker/src/items.rs` and the link read
path (query on `links_to_idx`, `read_scope_to`, the `part-of` step), `tools/conformance/src/policy.rs` and
`conformance_reads.rs` for its fields, `opscatalog/src/generated.rs`, the policies. (b) Step 7 reads it. (c)
Decision 6. Tests: a merge request named by two items returns both with state; a caller without read on the project
gets NotFound; the public variant answers only for a public project; a step task returns its plan slug and step id;
an unknown `to_kind` is Invalid.

### Step 7 (SWG-59): merge request side panel [core-implementer, sonnet, medium]

(a) A new `portal/src/merge_request_panel.rs` for the panel's reads and view (`merge_request_pages.rs` is 978 lines):
the head revision number read by signature inside `counts` (`merge_request_pages.rs:~709-719`, the repository is
already open, under `COUNT_BUDGET`); `projectByRepository` then `itemsLinkedTo(lore-review, mr.id)` in the `render`
join (`:742`) with its own budget like `read_timeline` (`:725-732`); `portal/src/gateway/tracker.rs`, the fake
gateway, `templates/merge-request.html` per Step 1, item hrefs through `tracker_pages::item_link`. (b) Needs Step 6.
(c) Tests in the merge request page tests: branches and head shown with the revision link; a linked item shown with
its link and step; a caller the op refuses sees no Implements block; a late or failed read leaves the block out and
the page is still 200.

### Step 8 (SWG-60): docs and rules [docs-writer, sonnet, low]

(a) `.claude/rules/status-docs.md` Plans, `.agents/skills/research-plan-present/SKILL.md:64`,
`.agents/shared/core-rules.md`, `.claude/rules/domain-modules.md` tracker bullet, `docs/reference/lore-portal.md`
(status control, merge request panel): status is set with `tracker doc status` or the page, plan files carry no
`Status:`. (b) After 3a-7 landed. (c) Prose against the landed code.

### Step 9 (SWG-61): goldens, deploy, Status lines out [main]

(a) Bless the public-api baseline, contract golden and input-fields golden; one `verifyctl --fast` (SWG-24..27
failures do not block); deploy to Hetzner with the owner's go, widening the host's `lore-portal` and `tracker` key
roles for the new ops. Then remove the `Status:` lines from the plans synced to SWG, re-sync, and set statuses with
`tracker doc status` (tracker-repo-project and this plan to `done`). (b) Last. (c) Check: the owner sets a status on
the host page; signed out, SWG-39 shows no ids; the SWG-46/48 pages scroll at the standard width; mr:14's panel shows head, branches and SWG-39.

Done 2026-12-15: goldens blessed (routecheck, contract-golden, conformance pass; the full `--fast` run was stopped by the owner at split-proof; codegen-freshness fails only in the C# client generator, out of scope); deployed to Hetzner (server profile-lorehub and portal), lore-portal, tracker, agent-implementer and agent-reviewer key roles widened; the four SWG plans carry no `Status:` line and re-synced with their stored statuses kept. Signed out, SWG-39 shows no repository id or signature; its History still shows a merge request uuid in a `source_ref` field change (leftover).
