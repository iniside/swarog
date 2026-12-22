# Merge request lifecycle: late threads, deleted branches, cleanup
Version: 1

Priority: next
Area: lore

## Context

Milestone "LoreHub 4: Review and branches", first of its plans: SWG-14, SWG-338 and SWG-640. Owner, 2026-12-20: "jeszcze by sie przydalo czyszczenie branchy, bo branch na mr to oczywiscie workfloww, ale wiekszosc z nich nie ma sensu istnienia po mr".
Owner, 2026-12-22: "wwez kolejny element z roadmpy zrob plan i zacznij implementacje, masz moj approve z gory". Milestone 3 waits for the owner's decisions listed in `docs/research/2026-12-22-0235-server-side-merge-spike-summary.md`.

Outcome: a thread can be answered and resolved after the merge; a merge request whose source branch is gone says so; a merged branch can be deleted from the merge request, in bulk from the Branches page, or by a rule of the repository.

Excluded: SWG-251, 252, 415 and 639 (plans of their own), moving a request to another target, restoring a branch from the portal, stale branches that were never merged, closing a request by itself.

### What exists

- Every write in review needs an open request, so a thread on a merged one stays open for good.
- lorehub emits `lorehub.branch_deleted` (branch id, name, last head, no actor); review does not listen. Delivery has no order between topics, and a merge is recorded by a queued check, so a deletion can arrive before the merge is known.
- Lore's delete leaves a tombstone: history stays, and `lore branch create --id` brings the branch back under the same id. It needs `write`, refuses a protected and the default branch, takes no expected head and succeeds on a branch already deleted. A recreated name gets a new id.
- lorehub already acts on loreserver with its service client after its own check of the user (create, delete, protect, unlock).

## Decisions

- **D1 Late threads.** `resolve`, and `comment` inside an existing thread, work on a merged or closed request, for the people who may do it today. New threads, verdicts, edits and reviewers stay refused. Events stay as they are.
- **D2 Deleted source.** An open or draft request whose source branch is gone is marked, shows it, gets a merge blocker and a timeline row. It is not closed, so a merge found later still counts. `reopen` of a closed request without its source branch is refused.
  Events never set or clear the mark, because they have no order between topics: `branch_deleted`, `branch_created` and `branch_pushed`, `create` and `reopen` queue a check of the source, and the worker sets or clears the mark from what `branch_head` answers. Requests open at the deploy are queued once.
  Clearing it also takes the branch's current head, as a push does, so approvals and checks of the old head do not count. The mark is a table of its own. A new branch of the same name is another branch.
- **D3 Archive in lorehub.** One wire-only operation: repository, branch id, expected head. It refuses the default branch, a branch at another head, one that holds locks and one Lore protects, each with its own reason, and answers Ok for one already deleted.
  Lore answers the same code for every refusal of its own, so "protected" is read from its message, which the test against a real server pins; an unknown message is a plain refusal. It asks no user permission: the caller has to.
  A push between the read and the delete cannot be excluded; the branch can still be brought back, and lorehub answers that the head had moved.
- **D4 Delete source branch** in review: on a merged request, for a caller holding `write`, when the branch is still at the merged source head and no other open or draft request has it as source or target. The timeline names who did it. The portal asks for up to 50 at once and gets an answer for each.
- **D5 The rule** "Delete the source branch after a merge", off by default, per repository, set by lorehub `admin` or `owner`, in a table and op of its own like required checks, so `setRules` of an older client never touches it. The merge puts a row in a queue in its own transaction; review's worker does the call under a lease, with D4's checks except the user's.
  It reads the rule again first: a rule turned off drops the row. It retries while Lore or lorehub is away, for at most 7 days, and gives up at once on a refusal, "not set up" included, with the reason in the timeline. The merge itself never waits or fails for it.
- **D6 Identity.** The delete runs as lorehub's service client, which needs `write` on the server for it. Without it the answer says that the server is not set up for this, and nothing else changes. A client made by our installer already has it through the global `creator` role. **The combined deploy checks the live grant; widening a narrower one is the owner's step.**
- **D7 The Branches page** shows the merged request of a branch, from one read for the page, and a "Delete merged branches" action that lists the branches in its confirmation.

## Invariants

- A delete is sent only when the last read showed the merged head, no lock and no other open request on the branch; never for the default or a protected one. A push or a new request in that very moment can still lose the race: the timeline then names the head that was archived, the new request gets D2's mark, and the branch can be brought back.
- A failed delete changes neither the merge nor the request's state.
- A repository without the rule behaves as today.
- Nothing here deletes a revision.

## Steps

### Step 1 (SWG-689): Mockups [mockup-implementer, sonnet, medium]

`UILayout/portal`: `merge-request.html` (a merged request with a reply box and Resolve, "Delete source branch" with its confirmation, deleted by a user, by the rule, and refused), `merge-box-states.html` (source deleted), `branches.html` (merged request column, bulk action, its confirmation and a mixed result),
`repo-settings.html` (the rule, its conflict and "server not set up" states), the README table.

Done when the pages render in both themes and show D1, D2, D4, D5 and D7.

### Step 2 (SWG-690): Archive a branch in lorehub [core-implementer, opus, medium]

D3 and D6 in `api/lorehub` and `modules/lorehub`, both topologies, `docs/reference/lorehub.md` (what the service client needs; line 205 lists too little) and the module rule.

Tests: each refusal and its reason, a locked branch, a deleted branch, a head that moved before and during the call, a client without `write`, loreserver away; the reconcile emits one `branch_deleted` for it; one run against a real loreserver, bringing the branch back by its id included.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 3 (SWG-691): Threads, deleted sources and cleanup in review [core-implementer, opus, medium]

D1, D2, D4, D5 in `api/review` and `modules/review`, the merged-requests-by-source read of D7, every place an op is registered, both purges, `tracker mr show` naming a deleted source, the docs and the module rule.

Tests:

- Every write on a merged and a closed request: only a reply and resolve pass.
- Deletion delivered before the merge check, after it, twice, and after the event of the branch coming back; a branch deleted between `create`'s read and its insert; one brought back by a push with new revisions; a recreated name.
- Delete refused for another request's source or target, a moved head, a caller without `write`; two callers at once.
- The rule: queued only by a merge while it is on, dropped when it is turned off; a lost lease, a crash after the call, lorehub away, a refusal, a repository purged with rows queued.
- Bulk: a mix of results, the cap, somebody else's repository.
- splitproof gets one delete across processes, written here and run in step 5.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 4 (SWG-692): The portal [core-implementer, sonnet, medium]

Late replies and Resolve, the deleted source, the button, the Branches page, an archived source shown by its name in the request lists (today they read names from the live listing), the rule in Settings, the gateway with its fake and `policy_tests.rs`, `docs/reference/lore-portal.md`.

Tests: every state signed in, without `write` and signed out; each refusal shown with its reason; a bulk result with failures; CSRF and hostile branch names; the page still lists branches when the review read fails.

Done when `verifyctl test` is green for `portal` and the pages match the mockups.

### Step 5 (SWG-693): Deploy, live test, gates [main, opus, medium]

Waits for the combined run with the other plans of this night. Check the service client's grant on the host, and ask the owner if it has no `write`; then a delete by button, in bulk and by the rule on a scratch repository, one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has seen a merged branch disappear on `lore.arcx.dev` and the run is green.
