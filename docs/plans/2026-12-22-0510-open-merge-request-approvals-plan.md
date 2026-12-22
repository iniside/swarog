# Opening a merge request and approvals per target branch
Version: 2

Priority: next
Area: lore

## Context

Milestone "LoreHub 4: Review and branches", second of its plans: SWG-251 and SWG-252. Owner, 2026-12-22: "wwez kolejny element z roadmpy zrob plan i zacznij implementacje, masz moj approve z gory".
The owner judged the page that opens a merge request poor (live test, 2026-12-11).

Outcome: the page that opens a merge request shows what it will bring in, lets people pick reviewers instead of typing handles, and says what the target branch asks for; a repository can ask for more approvals on `main` than elsewhere.

Excluded: SWG-639 (comments sent as one review) and SWG-415 (code owners), plans of their own; required checks per branch; patterns of branch names; reviewers asked by themselves.

### What exists

- `/r/{id}/mr/new` has branch selects, the mergeable badge, Write and Preview, locks of others, and text fields for reviewers and labels. `UILayout/portal/new-merge-request.html` also has a Change summary column and chips. The compare page already computes the revisions ahead and behind, the files and their sizes.
- Only an admin or owner reads a repository's members (`lorehub.members`), so an author cannot be offered reviewers. A reviewer needs `write` or `review` there; `review.create` refuses anyone else.
- `review.repository_rules` holds one `approvals_required` for the repository. One gate function serves the request page, the lists and the public reads. Required checks have a table and an operation of their own beside it, with compare-and-set on their own revision.

## Decisions

- **D1 Who may review.** A new read in lorehub, `reviewerCandidates`: handles only, no user id and no role, of the users who hold `write` or `review` through a role on the repository, the caller and users accounts no longer knows left out.
  It reads one page of holders (500) and their handles, and answers at most 100 by name, with a mark when a next page exists or more than 100 remain. The caller needs `write`, as for opening a request; a reader gets Forbidden, everyone else NotFound.
  Somebody with a global grant only is not listed and can still be typed. This shows a writer more than today, when only an admin reads members; a writer can already test a handle through `create`. `docs/reference/lorehub.md` records it as decided here.
- **D2 The form** works without script, as today. Reviewers are check boxes in a list that opens, with one text field for a handle not on it; labels stay text with chips. When the list cannot be read the text field alone stays. The branches change through an explicit "Update" button of the same form, which sends nothing to review and
  keeps every value and the Write or Preview side; summary, badge, locks and the approvals line always describe the branches shown. A pick that the list no longer holds, or that cannot be shown because the list was not read, moves into the text field.
  Picks and typed handles are sent once each; more than `MAX_REVIEWERS` is refused on the form with everything kept.
- **D3 Change summary**: revisions ahead and behind, files, lines, binary sizes and the first files, from the compare page's code with its summary part taken out, so that mergeability and locks are not read twice.
  One deadline of 3 seconds covers the whole summary, history, diff, contents and line diffs included; it runs beside the page's other reads. What was not read by then is left out or marked "+", never shown as zero.
- **D4 Approvals per branch.** A table of their own with one row per repository holding the whole list (as `review.required_checks`; an emptied list keeps its revision), and an operation of their own, `setBranchApprovals`, compare-and-set on their own revision, at most 50 branches, 0 to the cap of `approvals_required` each. `setRules` never touches them, so an older caller cannot wipe them. `rules` answers them in a new field that is empty by default.
  The number of a branch replaces the repository's for requests into it, also when it is lower.
- **D5 By branch id.** A new branch of an old name does not inherit the number. A save goes in this order: the caller's right, the stored list, `branch_head` for the added ids only and a few at a time, then the transaction with the compare-and-set. A branch that is added must exist; one already on the list may stay after its deletion, so that an unrelated save is not refused, and Settings shows it as deleted. The portal reads
  the listed ids by id and goes by Lore's `deleted` flag, never by absence from the cut listing; a failed read shows the id as unknown, not deleted.
- **D6 The rest of the gate stays**: no approvals are asked while "Review required" is off, the author's override passes them, and the round limit lifts them, per branch as well: once one reviewer has given that many verdicts (2 by default), the gate stops waiting for approvals, so "main needs 2 approvals" can pass with one or none (wording corrected 2026-12-22, review of !270). The pages say so beside the number and promise no more.
  The view of a request answers the number in force for its target in an optional field: absent from an older server and while "Review required" is off, 0 only when it is 0. The blocker text uses the same number.
- **D7 CLI.** `tracker mr rules` prints the branches; `tracker mr set-approvals <branch> <n>` and `--clear` change one, over the list just read. Both take a branch id, and a name inside a working copy of the repository as the other `mr` commands do; `mr rules` prints ids, since a deleted branch can only be cleared by id.

## Invariants

- One gate function: the request page, the lists, the public page and the CLI agree about the same request.
- A repository without branch numbers behaves as today, and an older caller of `rules`, `setRules` or `get` works unchanged.
- No remote call in a transaction or under the repository lock; a list reads the numbers with the rules, not per row.
- Nobody without `write` learns who may review.
- Opening a request never fails because the summary or the reviewer list could not be read.

## Steps

### Step 1 (SWG-712): Mockups [mockup-implementer, sonnet, medium]

`UILayout/portal`: `new-merge-request.html` (branches as today's selects with the Update button, the reviewer list open and closed, list unavailable, a refused handle, the summary full, cut and unavailable, "main needs 2 approvals"), `repo-settings.html` (approvals per branch: empty, filled, a deleted branch, conflict, too many, Forbidden),
`merge-box-states.html` (the number of the branch in force), the README table.

Done when the pages render in both themes and show D2, D3, D4, D5 and D6.

### Step 2 (SWG-713): Reviewer candidates in lorehub [core-implementer, opus, medium]

D1 in `api/lorehub` and `modules/lorehub`, every place an operation is registered, `docs/reference/lorehub.md` and the module rule.

Tests: owner, writer, reviewer role, reader, stranger and signed-out caller; a role that grants neither right is not listed; no user id or role in the answer; the cap and its mark; a deleted account; a next page of holders; authz or accounts away.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 3 (SWG-714): Approvals per branch in review [core-implementer, opus, medium]

D4, D5, D6 in `api/review` and `modules/review`, both purges (`store_purge.rs`), the test cleanups (`modules/review/src/tests.rs`, `tools/splitproof/src/review_checks.rs`), the docs and the module rule. Starts after SWG-691 is merged.
An operation is registered in `scripts/lib/portal.sh`, `modules/apikeys/src/lib.rs` with its tests, `tools/apikeysctl/src/tests.rs` and `tools/conformance/src/policy.rs` (here also the new list nested in `setRules`, ignored there); the same holds for step 2.

Tests:

- The gate for a branch with a higher, a lower, a zero and no number; review not required; an override; the round limit; the same answer from `get`, `list` and `publicGet`.
- Two saves at once, a stale revision, `setRules` from an older caller, an unknown branch, a deleted branch kept and added, the cap, a name in place of an id, a caller without `admin`, who causes no branch read.
- The view's field: absent with review off, 0 when it is 0, absent in an older answer.
- A repository and a user purged; a list over several repositories reads no numbers per row.
- splitproof gets one save and one gate answer across processes, written here and run in step 6.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 4 (SWG-715): The page that opens a merge request [core-implementer, sonnet, medium]

D2 and D3 in the portal, the gateway with its fake and `policy_tests.rs`, `docs/reference/lore-portal.md`. The line about the target's approvals comes with step 5. Starts after steps 1 and 2 and SWG-685 are merged; it shares the gateway, its fake and the policy tests with SWG-692, and whichever merges second takes main in first.

Tests: Update shows the new branches everywhere and keeps every value; picks and typed handles kept through Update, a preview and each refusal, also when the list fails in between; a handle both picked and typed sent once; too many reviewers; a summary past its deadline; the list or the summary failing or late while the form still sends; a cut diff; hostile handles, labels and paths; CSRF.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 5 (SWG-716): Approvals per branch in the portal and the CLI [core-implementer, sonnet, medium]

The form in Settings, the merge box, the line on the page of step 4 and D7, with `docs/reference/lore-portal.md` and `docs/reference/tracker-cli.md`. Starts after SWG-692 and steps 3 and 4 are merged.

Tests: each state of the mockup; a conflict keeps what was typed and shows the stored list; a deleted branch can be removed, one that could not be read is not called deleted; an older gateway without the fields; the CLI against a list that moved.

Done when `verifyctl test` is green for `portal` and `tracker-cli` and the pages match the mockups.

### Step 6 (SWG-717): Deploy, live test, gates [main, opus, medium]

Waits for the combined run with the other plans of this night: a request opened on the host with picked reviewers, "main needs 2 approvals" set and seen in the merge box, one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has opened a merge request through the page on `lore.arcx.dev` and the run is green.
