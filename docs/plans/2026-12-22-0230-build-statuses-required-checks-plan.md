# Build statuses and required checks
Version: 1

Priority: next
Area: lore

## Context

Milestone "LoreHub 2: CI integration", issue SWG-410 and the part of SWG-409 it needs. Owner, 2026-12-22: "wwez kolejny element z roadmpy zrob plan i
zacznij implementacje, masz moj approve z gory [...] jak skonczysz to tak samo kolejna rzecz z roadmapy". Deploys and the final test wait for one combined run.

Outcome: a CI job, started by the webhooks that exist, clones one repository and reports the result of a build on a revision with one token. The merge request shows the results of its current head, and
a repository can require named checks before a merge is allowed.

Excluded: a token minted per CI run and sent with the trigger (see Held for the owner), GitHub and GitLab adapters, our own runner, logs or artifacts of a build,
re-running a build from the portal, a webhook or inbox row about a status, making loreserver refuse a push. The gate stays advisory, like the review gate.

### What exists

- A personal access token (`accounts.create_pat`, the profile page) belongs to a user, can be limited to read and to one repository, lives 1 to 365 days, is revocable, and is
  exchanged at `/accounts/oidc/token` for a Lore token of at most 15 minutes, cut down to what its owner may do at that moment. That already is the read-only deploy token SWG-409 asks for. What it cannot do is report.
  So the CI credential is this token with one more right, not a second kind of token.
- The gateway takes only session tokens as a bearer. A report therefore carries the token in its body to an op without a signed-in user, and review has it checked.
- `review` computes `merge_allowed` and `merge_blockers` in one function (`rules.rs`) used by the view and the lists. Verdicts already count only at the current head.
- `setRules` replaces the whole rules row and its callers (portal, `tracker mr set-rules`) send every field, so a list added there would be wiped by an older client.

## Decisions

- **D1 The CI right.** A personal access token gains `report`, off by default: it may report build statuses. It is allowed only on a token limited to one repository. One additive column with a constant default;
  existing tokens stay as they are. **Migration on the live host, covered by the approval in advance, applied at the combined deploy.**
- **D2 Checking it.** accounts gets a wire-only capability: token and full resource id (`urc-` plus the 32 hex characters, compared exactly; one contract constant builds it) in, the owner's user id out, or one refusal for every reason.
  `create_pat` with `report` refuses any other resource, `urc-*` included. A successful check stamps `last_used_at`, so a working CI token never looks unused. It refuses an expired, revoked or suspended owner's token,
  one without `report` and one for another repository. review then asks authz that the owner holds `write` on the repository now, so the right dies with the access.
- **D3 `reportStatus`** in review, `auth = "none"`: token, repository, revision, context, state (`pending`, `success`, `failure`, `error`), description, URL. The last report of a context on a revision wins. Every refused token answers Unauthorized with the same text;
  accounts unreachable is Unavailable. The token is never logged, stored by review or echoed. Each status keeps the token owner's user id, shown signed in as a handle, never publicly, and cleared by the user purge.
  The write takes the repository lock and refuses a purged repository, as `set_repository_rules` does.
- **D4 Limits.** Context 1 to 100 bytes, printable, no leading or trailing space; description 256 bytes; URL 1024 bytes, `http` or `https` with a host and no user info; 50 contexts per revision; 20 required checks per repository.
  Statuses go 90 days after their last report unless an open merge request has that head, and with the repository.
- **D5 A foreign revision is harmless.** Statuses are read only by repository and the merge request's own head, and the token names the repository, so a report on a made-up revision is a row nobody reads. It is not looked up in Lore.
  A repository keeps at most 20,000 statuses. At the cap the oldest ones not on an open merge request's head go first, and a report is refused only when none can. The 90-day prune runs in bounded batches on the `user-purge` fire, under its own subscription.
- **D6 Required checks** are their own list with their own op, `setRequiredChecks` (lorehub `admin` or `owner`, refused when the list changed since it was shown), in a table of their own. `rules` answers it too; `setRules` never touches it.
- **D7 The gate.** Every required check must be `success` at the current source head. Missing, pending, failure and error each block, with a line naming the check. A new push has no statuses, so it blocks again.
  Neither the author's override nor "review not required" lifts a check: an admin takes it off the list. Checks that are not required are shown and never block.
  Anyone with `write`, the author too, can make a token and report any context: the gate guards against mistakes, not against a writer.
- **D8 Reading.** The merge request view carries the statuses of its head, the required contexts and whether review itself blocks, all with a serde default; `revisionStatuses` gives the statuses of one revision to a caller with `read`, and
  `publicRevisionStatuses` to anyone when the repository is public. Signed out on a public repository: context, state and time, without description and URL, which can name internal machines.
- **D9 The CLI** prints the checks in `mr show`, reads and sets the list in `mr rules` and `mr set-checks`, and `step status` and `step finish` answer a merge blocked only by checks with the new state `waiting-for-checks`, exit code 124;
  changes requested and waiting for review come first. While a required check blocks, `--override` is refused before any write, in `mr merge` and `step finish`: today it would post the override and still fail.

### Held for the owner

SWG-409 also wants a token minted for each run and passed in the trigger payload. In the payload it would be stored in the event log and in the delivery log that managers can read; sent as a header it makes webhooks a sender of credentials. That is a security choice nobody made yet, so SWG-409
stays open for it. Everything here works without it, with a token stored as a CI secret.

Also open: whether reporting should need more than `write`, or a required check be tied to one token, so an author cannot satisfy their own.

## Invariants

- No op answers, logs or stores the plaintext of a token, and a refused report does not tell why.
- A status never makes another repository, or a later head, mergeable.
- `merge_allowed` in a list equals `merge_allowed` in the view.
- With no required checks every merge request behaves as today.

## Steps

### Step 1 (SWG-681): Mockups of checks [mockup-implementer, sonnet, medium]

`UILayout/portal`: a Checks panel on `merge-request.html` and `merge-request-anon.html` (all passed, one failed, pending, a required one missing, none reported), the blocker lines in `merge-box-states.html`, statuses on `revision.html`, a Required checks panel in `repo-settings.html` with its error and
conflict states, the "Report build statuses" choice in the token form of `profile.html`, the README table.

Done when the pages render in both themes and show D1, D6, D7 and D8.

### Step 2 (SWG-682): The report right on tokens in accounts [core-implementer, opus, medium]

D1 and D2 in `api/accounts` and `modules/accounts`, wired in `cmd/server` and the accounts and review services, `docs/reference/accounts-oidc.md`, the accounts module rule.

Tests:

- The migration keeps existing tokens, without the right. A token with the right and no repository is refused.
- The capability accepts a good token and refuses an expired, revoked, foreign, read-only and unknown one and a suspended owner's, all alike.
- Exchanging a token with the right gives the same Lore token as one without it.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 3 (SWG-683): Statuses and the gate in review [core-implementer, opus, medium]

D3 to D8 in `api/review` and `modules/review`, every place an op is registered, the prune and the purge, `.claude/rules/modules/review.md`, and a CI section in `docs/reference/lorehub.md`: making the token, cloning with it, reporting with `curl`, the API key the caller needs.
`reportStatus` goes in `DEV_CLIENT_EXCLUDED`: it is called with a CI key, and the dev key's policy is at its size cap. The other new ops join the portal's key policy, and the dev key's only while they fit.

Tests:

- Each state of a required check, a missing one, and a second report on the same context.
- A push after a success blocks again. Override and `review_required` off do not lift a check.
- List and view agree for a mix of merge requests.
- A token whose owner lost `write`, one for another repository, and accounts unavailable: nothing is stored.
- An older client's `setRules` leaves the list alone; two admins changing the list: the second gets Conflict.
- Each limit at its edge. The prune keeps the head of an open merge request. A purged repository keeps nothing.
- The public reads have no description, URL or reporter. A purged user's id is gone from the statuses.
- A report that arrives during the repository purge leaves no row. At the row cap a new report on an open head still lands.
- splitproof gets one report that turns a merge request mergeable across processes, written here and run in step 6.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 4 (SWG-684): Checks in the tracker CLI [core-implementer, sonnet, medium]

D9 in `tools/tracker-cli`, `docs/reference/tracker-cli.md` and the Lore merge request skill's list of states.

Tests: `mr show` with each state; `mr set-checks` sends the shown list and reports a conflict; a merge blocked only by a check, only by review, and by both give the right state and exit code; `--override` against a blocking check writes nothing; an older server without checks still works.

Done when `verifyctl test` is green for `tracker-cli`.

### Step 5 (SWG-685): Checks in the portal [core-implementer, sonnet, medium]

The Checks panel and blockers on the merge request, statuses on the revision page, Required checks in Settings, the choice in the token form, the gateway, its fake and `policy_tests.rs`, `docs/reference/lore-portal.md`.

Tests: every state signed in and signed out; a hostile context, description and URL are escaped and a URL opens without the referrer; the settings form saves, refuses and shows a conflict; the token form refuses the right without a repository; a failed status read never shows a check as passed.

Done when `verifyctl test` is green for `portal` and the pages match the mockups.

### Step 6 (SWG-686): Deploy, live test, gates [main, opus, medium]

Waits for the combined run with the other plans of this night: deploy with the migration, an API key for CI limited to `reportStatus`, a real clone with the `lore` CLI using such a token and one real report on a merge request, then one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has seen a check on a merge request of `lore.arcx.dev` and the run is green.
