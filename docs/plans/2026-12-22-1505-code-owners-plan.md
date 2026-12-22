# Code owners per path
Version: 3

Priority: next
Area: lore

## Context

Milestone "LoreHub 4: Review and branches", its last missing feature: SWG-415. Owner, 2026-12-22: "mozemy przejsc do kolenych itemow z roadmpy. widze ze LoreHub 4 i 5 sa zrobione w mniej wiecej polowie".

Outcome: a repository says who owns which paths, for example `Content/Maps/` a level designer. A merge request that changes such a path is not allowed to merge until one of its owners approves, and its page says whom it waits for.

Excluded: a file with the owners in the repository, teams, owners per target branch, owners added as reviewers by themselves, making loreserver refuse a push, owner names per file on Files changed.

### What exists

- One gate function (`merge_blockers` in `modules/review/src/rules.rs`) serves the request page, the lists, the public page and the CLI. Required checks and approvals per branch are lists of their own beside the rules, each with an operation and a compare-and-set.
- The tracker CLI matches path patterns for step scopes (`tools/tracker-cli/src/step_submit.rs`); nothing in the backend does.
- Review does not know which files a request changes; only the portal reads diffs, with the user's token.
- Measured on a stock loreserver v0.16.0 (2026-12-22): the diff target head -> source head leaves out the files only the source touched once the target has moved. Its header then carries the merge base, and base -> source is the right set. 20,000 changed files took about 0.2 s and 3.6 MB on loopback.

## Decisions

- **D1 A setting, not a file.** The list lives in review, edited by those who edit the other rules (`admin`). A table of its own with one row per repository holding the whole list, and an operation `setPathOwners` with compare-and-set on its own revision. `rules` answers it in a new field, empty by default; `setRules` never touches it. New table only, no change to a live one.
- **D2 A rule** is one path pattern and 1 to 10 owners; at most 50 rules and 50 different owners in one list. The syntax is that of the tracker's area paths (relative, `/`, `*` within a folder, `**`, a trailing `/` for everything below). Matching ignores case, as Lore's own filters do. One small crate under `shared/` holds syntax and matching; the tracker CLI moves onto it and keeps its case-sensitive answers.
- **D3 Several rules on one file:** each rule that matches a changed path needs one of its own owners. No order and no "last one wins".
- **D4 Owners** are users who may review the repository (`write` or `review`), agents included, checked when they are added. One already on the list stays after losing the right, so that an unrelated save is not refused; a kept owner is matched against the stored list, not looked up again. A save locks every user it writes and refuses a purged one.
  Rights of owners who are not reviewers are read only by `rules` and by a signed-in `get` for its unmet rules, a few at a time; `list` and `publicGet` never read them.
- **D5 What a rule waits for:** an approval at the current head by an owner who may still review. The same approval counts toward the number of approvals. A rule is also met when the author is one of its owners: the owner knows of the change. An owner's agent is not the owner.
- **D6 What lifts it:** the same as the approvals: the author's override, the round limit, and "Review required" switched off. Changes requested still block as today.
  Consequence of the round limit (2 verdicts of one reviewer by default): an agent reviewer's second verdict lifts every owner rule although no owner has looked. The owner accepted this for owner rules too (2026-12-22, approval of this plan).
- **D7 Which rules a request touches** is answered by lorehub: a new method of its `Revisions` capability takes the two heads and the patterns, and answers for each pattern whether a changed path matches, with a count and one example path. It matches while it reads, so no list of paths crosses the processes and nothing is cut at a limit.
  With a merge base in the first header it drops that stream and reads base -> source; a second header with a base again is an error. Without one the first diff is the answer. For a source that is already merged this can ask too much until review records the merge, never too little; revision numbers do not prove which head is the older one, so they decide nothing.
  Both paths of a move count. A renamed or deleted folder touches every pattern that could match something below it, also `**/*.umap`. A link is recognised by its node type: its mount path counts, and as a folder does it touches every pattern that could match below it, so that a rule for the linked folder is not passed over (added 2026-12-22, step 3); links and entries below it do not count by themselves.
  One deadline of its own covers both diffs, below the 60 seconds review waits; the 10 seconds of the other calls do not apply. The method is safe to repeat and uses lorehub's service token.
- **D8 Read by a worker, never by a page.** A task of its own in review, leased as the merge checks but without their end after 7 days, picks open and draft requests of repositories with rules whose stored answer is missing or belongs to another source head or another revision of the list. It stores the answer for exactly that head and revision, or nothing when either has moved. A repository that keeps failing pauses as a whole.
  A push to the target branch and a reopen make the answer due again, because the merge base may have moved (part of the source merged by another request, a rewritten target). Either one during a read voids the worker's claim, so that read stores nothing and the request is read again, as the source checks do.
- **D9 Not known is not "no owner needed".** Until the answer for the current head and list is there, the gate blocks with "the changed files are still being read"; after a failed read it says so and tries again with a growing pause. An older lorehub without the method counts as failed. The override passes this as well. A repository without rules reads no diff.
  A read that can never succeed keeps blocking, for good where overrides are switched off; the way out is an admin who changes or empties the list, and the message says so.
- **D10 A rule nobody can meet** (its owners deleted or without the right) blocks and says that an admin has to change the list. A purge takes a deleted user out of the list in one update under the repository's lock and keeps the list's revision, because the patterns are the same. A rule emptied that way may be kept by a save; a new or edited one needs an owner.
- **D11 Asking the owners.** The merge box lists each unmet rule with its pattern and owners. The author gets one button, "Ask the owners for a review". It calls a new operation of review, `askOwners`, for the author only, which adds owners of the unmet rules under the request's lock and removes nobody, so an approval given in between stays; `setReviewers` would replace the list. They are notified as added reviewers are today.
  At the cap of 16 reviewers one owner per rule goes first, then the others while there is room; owners without the right are passed over; the answer says who was not asked. The public page shows that code owners are awaited, without names.
- **D12 CLI.** `tracker mr rules` prints the list; `tracker mr set-owners <pattern> <handle>...` and `--clear` change one rule over the list just read.

## Invariants

- One gate function: the request page, the lists, the public page and the CLI agree about the same request.
- A request is never shown as allowed on an answer for another source head or another revision of the list. After a push to the target the last answer stands until the worker has read again; that window is accepted, the gate is advisory.
- A repository without owners behaves as today, and an older caller of `rules`, `setRules` or `get` works unchanged.
- No remote call in a transaction or under the repository lock; a list reads no diff and nothing per row.
- lorehub knows patterns, not owners; review reaches loreserver only through lorehub's capability.
- No user id and, on the public page, no handle leaves review.

## Steps

### Step 1 (SWG-780): Mockups [mockup-implementer, sonnet, medium]

`UILayout/portal`: `repo-settings.html` (code owners: empty, filled, an owner who lost the right, a rule nobody can meet, conflict, refused pattern, unknown handle, Forbidden), `merge-box-states.html` (waiting for two rules, one met, files still being read, read failed, lifted by the override, the button), `merge-request-anon.html`, the README table.

Done when the pages render in both themes and show D2, D4, D5, D9, D10 and D11.

### Step 2 (SWG-781): One path matcher for the CLI and the backend [core-implementer, sonnet, medium]

The shared crate of D2 with syntax check and matching, case as a parameter, and the question "could this pattern match below that folder". The CLI's scope check moves onto it; its list of never allowed paths stays where it is.

Tests: a folder, one level, `**`, a trailing `/`, case both ways, a hostile pattern, the folder question; the CLI's scope answers unchanged.

Done when `verifyctl test` is green for the crate and `tracker-cli` and `archcheck` is clean.

### Step 3 (SWG-782): Which patterns a merge request touches [core-implementer, opus, medium]

D7 in `api/lorehub` and `modules/lorehub`, the conformance policy and probes, every implementer of the capability, `docs/reference/lorehub.md`. Starts after step 2 is merged.

Tests:

- Against a fake loreserver that answers as the real one does: a base in the header; none; one branch id on both heads with a rewritten target and a lower or equal source number; equal heads; a moved file; a folder renamed only in case or deleted, against a folder pattern and `**/*.umap`; a re-pinned link and one below a mount; a stream that breaks, stalls or ends early is an error, never a short answer; a read longer than 10 seconds.
- One ignored test against a real loreserver, run once: a target that moved, and a target merged into the source.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 4 (SWG-783): The list of owners in review [core-implementer, opus, medium]

D1, D2, D4 and the purge of D10 in `api/review` and `modules/review`, both purges, the test cleanups, every place an operation is registered (`scripts/lib/portal.sh`, apikeys with its excluded dev list, `apikeysctl`, the conformance policy), the docs and the module rule. The gate does not change yet. One contract with its table and registrations; it may pass 600 lines, as the same step for approvals per branch did.

Tests: two saves at once, a stale revision, `setRules` from an older caller, the caps, a repeated pattern, an unknown handle, a user without the right added and kept, an owner purged while a save runs, a rule emptied by a purge kept and edited, a caller without `admin`, a repository and a user purged, what a reader and a signed-out caller see.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 4b (SWG-784): The worker [core-implementer, opus, medium]

D8 with the stored answers in `modules/review`; the gate does not read them yet. Starts after steps 3 and 4 are merged.

Tests: a push to the source and one to the target while it reads, a list saved while it reads, two workers, a failed read and its pause, one failing repository beside a healthy one, an older lorehub, a repository without rules, rules turned on over open requests, a closed and a reopened request, a push to the target that brings part of the source, a rewritten target.

Done when `verifyctl test` is green for `review` and `archcheck` is clean.

### Step 4c (SWG-785): The gate [core-implementer, opus, medium]

D3, D5, D6, D9, D10 and D11 with `askOwners` and the view fields in `api/review` and `modules/review`, the registrations of the operation. Starts after step 4b is merged.

Tests:

- No rule matched, one, two; an owner's approval at the head, at an older head, by an owner who lost the right; the author as an owner; an owner's agent as the author; the override; the round limit; review not required; not read yet, read failed, answer of another list; the same answer from `get`, `list` and `publicGet`, and no call per owner in the last two.
- `askOwners`: an approval given in between stays, a present reviewer without the right does not stop it, the cap, nobody asked twice, somebody other than the author.
- splitproof gets one save and one gate answer across processes, with the diff in its fake loreserver, written here and run in step 7.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 5 (SWG-786): Code owners in Settings [core-implementer, sonnet, medium]

The form of step 1 in the portal, the gateway with its fake and `policy_tests.rs`, `docs/reference/lore-portal.md`. Starts after steps 1 and 4 are merged.

Tests: each state of the mockup; a conflict keeps what was typed and shows the stored list; hostile patterns and handles; an older gateway without the field; CSRF.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 6 (SWG-787): The merge box and the CLI [core-implementer, sonnet, medium]

D11 and D12 with `docs/reference/lore-portal.md` and `docs/reference/tracker-cli.md`. Starts after steps 4c and 5 are merged.

Tests: each state of the mockup; the button and the answer that names who was not asked; the public page names nobody; an older gateway without the fields; the CLI against a list that moved, and `step status` while owners are awaited.

Done when `verifyctl test` is green for `portal` and `tracker-cli` and the pages match the mockups.

### Step 7 (SWG-788): Deploy, live test, gates [main, opus, medium]

On a scratch repository on the host: a rule for one folder, a request that touches it and waits, an owner's approval that lets it through, a request that does not touch it. Then one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has seen both requests on `lore.arcx.dev` and the run is green.
