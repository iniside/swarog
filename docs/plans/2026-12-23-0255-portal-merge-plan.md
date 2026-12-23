# Merge from the portal
Version: 4

Priority: next
Area: lore

## Context

Milestone "LoreHub 3: Server-side revision building", SWG-245. Owner decision 2026-12-06: build the portal Merge and Squash on Lore's revision tree and graph APIs, check locks, leave conflicts to the author, never `force`, never a bare push of the source head with `fast_forward_merge`. Owner, 2026-12-23: "jak skonczysz ten plan, mozesz odrazu przejsc do kolejnego i zaczac go wdrazac".

Outcome: a person who may push the target branch merges a request with one button on its page, without a working copy.

Excluded: solving conflicts in the browser, Update branch (SWG-417), edits (SWG-412), revert (SWG-418), merging when checks turn green, a merge by an agent or an API key, a change of `tracker mr merge` and `step finish`, a patched loreserver.

Research: `docs/research/2026-12-23-0250-portal-merge-seams-summary.md`, `docs/research/2026-12-22-0235-server-side-merge-spike-summary.md`.

## Decisions

- **D1 Where.** One crate under `core/`, pinned to Lore v0.16.0, holds all code that uses Lore's crates; lorehub offers it as a capability; review decides and records. The workspace repeats both of Lore's patches, `quinn-proto` and `glob-match`. Linking it puts Lore's `quinn-proto` under all our QUIC traffic, replaces the memory allocator of `server` and `lorehub-svc` and starts a runtime of Lore's own there. Step 2a measures both before anything is built on it; bad numbers stop the plan, and the other way is a separate process. Measured in 2a, and the owner chose to stay inside the process (2026-12-23): `LORE_ALLOCATOR=system` goes into every start configuration, and all our production HTTP clients start in one shared builder, because Lore's crates turn on features of `reqwest` for the whole binary. Lore's crates take no certificate authority from a caller, so with `LORE_GRPC_CA_FILE` set a merge from the portal is refused by name in this version. Memory and threads with a connection open are measured in 2b.
- **D2 Whose rights.** The portal passes the repository token it already holds for the signed-in person, for this call only; it is never stored and never logged. lorehub verifies it with `TokenVerifier` for Lore's audience and requires a user token whose id is the caller. loreserver itself refuses a token of another repository and a person who may not push, so every read and write of the build uses this token, never the service client's. `review.merge` refuses an agent, and refuses when that cannot be read. Connections to loreserver are kept apart per token and freed when idle.
- **D3 Who is recorded.** Author and committer are that person. The message is "Merge <source>: <title>" with the request's number and ends in a paragraph of our own.
- **D4 Build, then push.** lorehub builds and uploads the merge revision and answers its signature, the target head it was built on and the touched paths. Review checks the gate again and commits an attempt row with that signature. Then lorehub pushes exactly this revision, and review records the merge in one transaction. No remote call inside a transaction. A refusal before the push was sent, such as a lock, closes the attempt at once. After it was sent, success settles the attempt; any other answer first goes through the history check of D5. If loreserver refused because the target moved and the revision is not in the history, the attempt closes at once with that reason. After any other refusal by name, and after a push without an answer, the 5 minutes of D5 apply, because Lore sends a push again after a lost connection and the first one may still land.
- **D5 One merge.** At most one open attempt per request; while it is open, a second merge and closing the request answer Conflict "a merge is running". An attempt without a clear answer is settled by a worker, which has no token and never pushes. It reads the target head once and asks whether the attempt's revision is in the history from that head:
  - It is: record the merge.
  - It is not, and the head is no longer the one the revision was built on: it can never land, because loreserver moves a branch only from the revision's first parent. Close the attempt.
  - The head is still that one: a push may still land. Wait 5 minutes from the push's start deadline, then close it. lorehub starts no push after that deadline.

  A read that failed or was cut short decides nothing. Before a new build, review checks that neither the source head nor the revision of an earlier attempt is already in the target's history; if one is, it records that merge instead of building. A target forced back to an old head is out of scope.
  The crate sets the revision number loreserver would and refuses to push another one. If loreserver still answers a different signature, the merge has happened: review records the answered revision and logs an error.
  The record goes by the attempt: the request is merged at the attempt's source head, also when the source was pushed since, and the cleanup then sees a moved branch and keeps it.
- **D6 The gate** is the one the page shows. The head the person saw is sent along; another head refuses. Rights of reviewers and owners are read just before the transaction; verdicts, checks, rules, override, draft, state and head are read again under the request's lock. The commit of the attempt is the decision: an approval withdrawn later does not stop the merge. The author's override works as today and is said on the button.
- **D7 Locks.** A path the merge changes that somebody else has locked on the target or on the source branch refuses the merge and names path and owner; nobody can override it in this version. Read from loreserver, right before the push; a lock taken in the last moment can slip through. The merge box shows the locks of both branches.
- **D8 Refusals** by name: conflict with its paths, a binary clash, a changed link, a lock, a moved head, no right to push, loreserver not reachable. The author solves them in the working copy as today.
- **D9 Time.** Checks and build have 6 seconds together. After the attempt is committed, push and record run in a task the module owns, which a leaving caller does not cancel. The operation answers after 8 seconds at the latest, with the result or "running". The request's view carries the open attempt, so a reload shows it and offers no second merge.
- **D10 Squash** is a second button: the same tree with one parent. The request is recorded as merged with the squashed revision, although the branch's own revisions are not on the target. The page says that the branch should not be used further. The page does not offer it when the request implements a tracker step, because `step finish` needs the merge form; review does not guard this.
- **D11 One record path.** The record of today's merge detection is extended, not copied: one `review.merged` event, one cleanup of the branch, whoever comes first. The attempt carries its kind (merge or squash) from the start and stays after the record. Attempts go with their repository; a purge clears the person from them, and a merge whose person was deleted is recorded without a name.

## Invariants

- A target branch gets at most one merge revision per request from the portal, also when any process dies at any point.
- Nothing is pushed for a request whose gate was closed when the attempt was committed.
- A user's token appears in no table, log line, event or error.
- Without the button used, everything works as today.

## Steps

### Step 1 (SWG-836): Mockups [mockup-implementer, sonnet, medium]

`merge-box-states.html` and the merge request page: Merge and Squash, the confirmation, running, still running, each refusal of D8, merged by the portal, no right to push, an override. Corrects the text that the portal never merges.

Done when the pages render in both themes and show D6, D8, D9 and D10.

### Step 2a (SWG-837): Lore's crates in the workspace [core-implementer, opus, medium]

D1: the pinned dependency, both patches, the lock file, a small crate that opens a connection and is called by lorehub, so that both binaries really link it, its place in the build rules and in `gamebackend.md`, the licence notice, the export of the public repository with its image built once.

Measured before and after, for `server` and `lorehub-svc`: idle memory, threads, size, build time, and the QUIC tests and throughput of `core/edge`. The measurement confirms that Lore's allocator is active.

Done when `archcheck` and the tests of `core/edge` pass and the numbers are in the merge request; the owner sees them before it is merged.

### Step 2b (SWG-838): Build and push a merge [core-implementer, opus, medium]

The building part of D4, D5 and D8. Starts after step 2a is merged.

Tests against a real loreserver v0.16.0, ignored by default and run once: merge, text merge, conflict, binary clash, link, moved head, protected branch, the same revision pushed twice, two people and two tokens of one person at once, idle connections freed, a refused push leaves the branch alone. The result and its number equal the CLI's.

Done when these are green.

### Step 3 (SWG-839): lorehub offers it [core-implementer, opus, medium]

Two calls, build and push, in `api/lorehub` and `modules/lorehub`: the token check of D2, locks, typed refusals, deadlines, the size cap of the token; not repeated by the edge. Starts after step 2b is merged.

Tests: a token of another user, repository or audience, an expired one; a token never in an error or in a log at debug level, Lore's own included; each refusal; a caller that gives up.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 4 (SWG-840): Attempts and their recovery in review [core-implementer, opus, medium]

The attempt table (new, no change to a live one), the shared record of D11 and the settling of D5 in the loop of the merge checks, before anything can start an attempt. Starts after step 3 is merged.

Tests, with the process stopped at every point: before the push, after the push, before the record; detection and record at once; a source pushed meanwhile; a close during an attempt; each case of D5; a refusal by name closes at once; a read cut short; another signature answered; a deleted repository and user; two workers.

Done when `verifyctl test` is green for `review`.

### Step 5 (SWG-841): The merge operation [core-implementer, opus, medium]

`review.merge` with D2 to D9, its registrations, the portal key policy and the excluded dev list, a splitproof check with a typed refusal and one recovery, written here and run in step 8. Starts after step 4 is merged.

Tests: every closed gate, a gate that closes between build and push, two people at once, the override, a request already merged, a draft, a deleted source, an agent, a caller that leaves, a slow push.

Done when `verifyctl test` is green for the touched crates and `conformancecheck` and `archcheck` are clean apart from the goldens.

### Step 6 (SWG-842): The button [core-implementer, sonnet, medium]

The states of step 1 in the portal, passing the token, `docs/reference/lore-portal.md`. Starts after steps 1 and 5 are merged. Not deployed to the host before step 8.

Tests: each state, a double click, a timeout, an older gateway, CSRF, a visitor.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 7 (SWG-843): Squash [core-implementer, opus, medium]

D10 from the crate to the page. Starts after step 6 is merged.

Tests: the same tree as the merge, one parent, recorded and cleaned up once, a lost answer settled, not offered for a tracker step.

Done when `verifyctl test` is green for the touched crates.

### Step 8 (SWG-844): Deploy, live test, gates [main, opus, medium]

The portal key's policy on the host is widened first. On a scratch repository on the host: a merge, a squash, a conflict, a locked file, somebody without the right. Then one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has merged a request on `lore.arcx.dev` and the run is green.
