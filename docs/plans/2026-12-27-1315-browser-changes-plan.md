# Changes from the browser
Version: 5

Priority: next
Area: lore

## Context

The rest of the milestone "LoreHub 3: Server-side revision building". Owner, 2026-12-27: "jedim dalej z roadmapa", "lorehub oczywiscie". Merge and Squash from the portal were tried by the owner on the live host the same day and work.

Outcome: a person changes a repository without a working copy. They bring a request's branch up to date (SWG-417), edit, add, delete and upload files (SWG-412), apply a reviewer's suggestion (SWG-413), and revert or cherry-pick a revision (SWG-418).

Also in it: Files changed after an update from the target (SWG-768), because Update branch would make that bug common; and approvals in a repository where nobody could give one, found by the owner in the live test.

Excluded: solving conflicts in the browser, an editor with syntax colours, renaming files, suggestions over several lines, these functions for agents and API keys, performance measurements, a patched loreserver.

Research: `docs/research/2026-12-27-1315-browser-changes-seams-summary.md`.

## Decisions

- **D1 One way to write.** Everything goes through `core/loreclient` and lorehub's build and push, extended and not copied. The rules of the merge plan hold: the person's own repository token for this call only, never stored or logged; that person is author and committer; never force; agents are refused; refusals come by name.
- **D2 Expected head.** Each change names the head the person saw. If the branch moved, it is refused and nothing is written. So a double press gives at most one revision, and a change to an existing branch needs no attempt table. After a lost answer the page says that the change may have landed and shows the branch's current head.
- **D3 Locks.** Only the branch that is pushed to is checked. A path somebody else locked there refuses the change and names path and owner.
- **D4 Update branch** merges the target into the source, with the source head as first parent. It is refused while a merge of the request is running. The dialog says that approvals and check results lapse, as after any push. It is offered to whoever may write, also when the merge is blocked, and only when the target has something new.
- **D5 Files changed** compares the merge base of target and source with the source head, in place of the fork point. As after any push, earlier comments show as outdated and files as changed since viewed.
- **D6 Text edits.** UTF-8 files the page shows, up to 700 KiB. The limit is checked on the encoded request too, which is refused by name when it does not fit through the gateway; the portal's own form limit is raised for this route. The original line ends, byte order mark and final newline are kept. A file with mixed line ends keeps the ends of every line that was not changed. The executable bit and the file's identity stay.
- **D7 Where a change goes.** The person picks: a new branch with a merge request, which is the default, or the branch being viewed. For a protected branch loreserver decides. Paths under a link are refused. A pinned revision offers no edit.
- **D8 New branch with a request** is one operation of review. Before the branch is created, review commits a row with the branch's id, the person, target, title, description and a digest of the change. Then the change is built, the branch created, the change pushed and the request opened, in this order, so that a refused change leaves no branch and its name stays free. The automatic draft skips a branch that has such a row. A repeated form with the same digest continues where the first stopped; another digest is refused by name. A worker, which has no token and never pushes, opens the request once the push is seen, and drops the row when no push came. Rows go with their repository, and a purge clears the person.
- **D9 Suggestions.** A `suggestion` block in a comment on one line of the new side replaces that line with any number of lines. Whoever may write the source branch may apply it. The commented line is followed through the diff from the comment's revision to the head and must be unchanged there; otherwise Apply is not offered. The revision's message names the reviewer and the comment. Applying resolves the thread; a repeat that finds that revision in the branch's history only resolves the thread. The page then offers the ordinary Resolve button instead of Apply; it needs nothing of its own.
- **D10 Revert and cherry-pick** always make a new branch with a request; the person picks the target. A merge revision is undone against its first parent, and the dialog says so. Conflicts are refused with their paths. A cherry-pick is authored by the person who pressed; the message names the original author and revision.
- **D11 Uploads** up to 100 MiB per file, 20 files and 500 MiB together, one upload at a time per person, 10 minutes at most. The portal streams them to loreserver with the person's token; lorehub gets only path, address and size, and checks that the content is there and complete before it commits, with a time limit of its own. A token that expires on the way or an upload that breaks off commits nothing.
- **D12 Working alone.** Missing approvals do not block when no user other than the author, agents included, holds `write` or `review` on the repository or globally. Service clients do not count, because they cannot review. The page says why. A failed or incomplete read requires approvals. Review reads this through a capability of lorehub for the page, and again just before the merge transaction; a member added after that read does not stop this merge. Changes requested, code owners and required checks stay as they are.

## Invariants

- A branch moves only from the head the person saw; nobody's revision is lost.
- A refused or failed change leaves every existing branch as it was. A new branch whose change was pushed gets its request, also when a process dies at any point.
- Bytes the person did not change stay the same.
- A person's token appears in no table, log line, event or error.
- In a repository where somebody else may review, the merge gate decides as today.

## Steps

### Step 1 (SWG-934): Mockups [mockup-implementer, sonnet, medium]

Update branch in the merge box with its dialog and refusals; the edit, new file, delete and upload pages; the choice of D7; a suggestion with Apply; revert and cherry-pick dialogs; the line of D12.

Done when the pages render in both themes and show D4 and D6 to D12.

### Step 2 (SWG-935): Approvals when nobody else can give them [core-implementer, opus, medium]

D12 from lorehub's capability to the gate and the page.

Tests: the author alone, a second writer, somebody with `review` only, a global role, an agent, a service client, a reader only, a failed and a cut read, a member who joins between the page and the merge; code owners and changes requested unchanged.

Done when `verifyctl test` is green for the touched crates.

### Step 3 (SWG-936): Files changed from the merge base [core-implementer, opus, medium]

D5. Closes SWG-768.

Tests: a target merged into the source once and twice, no common history, comments and viewed files from before.

Done when `verifyctl test` is green for the touched crates.

### Step 4a (SWG-937): Build an update and push it [core-implementer, opus, medium]

D2 to D4 in the crate and in lorehub.

Tests against a real loreserver: the update, a conflict, nothing new, a moved source, a moved target, a lock on each branch, two pushes on one head.

Done when these are green.

### Step 4b (SWG-938): The update operation of review [core-implementer, opus, medium]

Tests: a running merge, no write, an agent, two presses at once, approvals that lapse, a lost answer, the request not marked as merged.

Done when `verifyctl test` is green for `review` and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 5 (SWG-939): Update branch in the portal [core-implementer, sonnet, medium]

The button, the dialog and each refusal. Starts after steps 1, 3 and 4b.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 6a (SWG-940): Change files in a revision [core-implementer, opus, medium]

The crate only: replace, add and delete files on a known head and commit.

Tests against a real loreserver: each change, a new folder, an emptied folder, a name that differs only in case, a file where a folder is, a reserved name, a path under a link, identity and executable bit kept, the result readable by the CLI.

Done when these are green.

### Step 6b (SWG-941): Create a branch and push a change [core-implementer, opus, medium]

The crate only.

Tests against a real loreserver: a new branch, a name that is taken, the same branch created twice, a moved head, a protected branch.

Done when these are green.

### Step 7a (SWG-942): lorehub commits a change [core-implementer, opus, medium]

The commit of changes to an existing or a new branch, with the token rules of D1.

Tests: a token of another user or repository, an expired one, a lock, a protected branch, each refusal, a caller that gives up.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 7b (SWG-943): A new branch with its request [core-implementer, opus, medium]

D8 in review, with its new table.

Tests, with the process stopped at every point: before the branch, before the push, after the push. A repeated form with the same and with another change, two at once, the automatic draft that stays away, a target other than the default, a deleted repository and user.

Done when `verifyctl test` is green for `review`.

### Step 8a (SWG-944): Edit a file in the portal [core-implementer, opus, medium]

D6, and the part of D7 that writes to the branch being viewed. Starts after steps 1 and 7a. The choice of a new branch comes with step 8b; both are deployed together.

Tests: each kind of line end, mixed ones, byte order mark, no final newline, a file over the limit, text that grows over the limit when encoded, not UTF-8, a moved head that keeps the typed text, a lost answer, no write, a pinned revision, CSRF.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 8b (SWG-945): Add, delete and the new branch in the portal [core-implementer, opus, medium]

Adding and deleting a file, and for all three pages the choice of D7 with a new branch and its request (D8) as the default. Starts after steps 7b and 8a.

Tests: a taken name, a refused name, a new folder, a moved head, no write; a new branch with its request, a taken branch name, a repeated form with the same and with another text, a lost answer.

Done when `verifyctl test` is green for `portal` and the pages match the mockup.

### Step 9 (SWG-946): First deploy and live test [main, opus, medium]

The portal key's policy on the host is widened first. The owner tries update, edit, add and delete on `merge-test`, and a merge without an approval in a repository of their own.

Done when the owner has used each of them on `lore.arcx.dev`.

### Step 10a (SWG-947): Apply a suggestion [core-implementer, opus, medium]

The operation of D9.

Tests: one line into several, into none, a changed line, a line moved by an insertion above, an equal line in the old place, two suggestions on one file, no write, a stop between push and resolve.

Done when `verifyctl test` is green for the touched crates.

### Step 10b (SWG-948): Suggestions in the portal [core-implementer, sonnet, medium]

The block, Apply and its refusals. Starts after steps 1 and 10a.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 11 (SWG-949): Build a revert and a cherry-pick [core-implementer, opus, medium]

D10 in the crate only: build a revert and a cherry-pick with a chosen base, on a known head. The first test is the one of the research: a conflicting change must never be dropped in silence.

Tests against a real loreserver: both on a plain, a merge and a squashed revision, a conflict, nothing to change, the first revision, a deleted and an added file, the same result as the CLI.

Done when these are green.

### Step 11b (SWG-954): The operation for a revert and a cherry-pick [core-implementer, opus, medium]

D10 through lorehub and the operation of step 7b. Starts after steps 7b and 11.

Tests: a target other than the default, a revision of another repository, a repeated form, no write, a conflict with its paths, the original author named in a cherry-pick.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 12 (SWG-950): Revert and cherry-pick in the portal [core-implementer, sonnet, medium]

The dialogs on the revision page and the way to the new request. Starts after steps 1 and 11.

Done when `verifyctl test` is green for `portal` and the pages match the mockup.

### Step 13a (SWG-951): Commit uploaded content [core-implementer, opus, medium]

lorehub's side of D11.

Tests: content that is missing, incomplete, of another size or of another repository, a replaced file that keeps its identity, 20 files at the full size within the time limit.

Done when `verifyctl test` is green for the touched crates.

### Step 13b (SWG-952): Upload in the portal [core-implementer, opus, medium]

The portal's side of D11. Starts after steps 1, 8b and 13a.

Tests: an empty file, sizes around a fragment border, over each limit, a broken upload, a token that expires on the way, two uploads of one person, no write; the file is streamed and never held whole in memory.

Done when `verifyctl test` is green for `portal` and an uploaded file comes back byte for byte from a real loreserver.

### Step 14 (SWG-953): Second deploy, live test, gates [main, opus, medium]

The owner tries suggestions, revert, cherry-pick and upload on `merge-test`. Then one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has used each of them on `lore.arcx.dev` and the run is green.
