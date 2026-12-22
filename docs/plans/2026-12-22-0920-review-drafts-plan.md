# Review comments sent together as one review
Version: 2

Priority: next
Area: lore

## Context

Milestone "LoreHub 4: Review and branches", third of its plans: SWG-639. Owner, 2026-12-22: "wwez kolejny element z roadmpy zrob plan i zacznij implementacje, masz moj approve z gory".

Outcome: a reviewer collects line comments as drafts only they can see and sends them together with the verdict; everybody else hears about it once.

Excluded: code owners (SWG-415), suggestions that apply a change, drafts on revision comments outside a merge request, autosave of text not yet added as a draft.

### What exists

- `comment` stores one comment and emits `review.commented`; `review` stores the verdict, its body as a comment and emits `review.reviewed`. Ten line comments and a verdict are eleven notifications to the author and ten to every other reviewer.
- `notifications` turns `review.commented` into a row for the mentioned users, the author and the reviewers, and `review.reviewed` into one for the mentioned users and the author. `audit` and the webhooks read the same events.
- The portal has a "Review" popover ("Finish your review") on the request page and on Files changed, and line comment forms that post at once.
- The CLI has `mr comment`, `mr approve`, `mr request-changes` and `review pass|reject`; each posts at once.
- `review` accepts only `approve` and `request_changes`, and never from the request's author.

## Decisions

- **D1 A table of their own**, `review.draft_comments`: id, merge request (deleted with it), author, body, file, line, side, revision, thread root, time. No read of comments, threads, counts, timeline, activity or public twin touches it, so a draft cannot leak through one of them. At most 50 drafts per user and merge request.
- **D2 Operations.** `saveDraft` adds one, or replaces the body of the caller's own when an id is given; `deleteDraft`; `drafts` lists the caller's own on one request, oldest first. All need `read`, as `comment` does; another person's draft is NotFound, for an admin as well. The checks of a comment (anchor, sizes, thread root of the same request) run when a draft is saved, in the same function `comment` uses. With an id only the body changes; the anchor in the call is ignored.
  A draft can be saved only on an open request; it can be listed and deleted in every state.
- **D3 Sending.** `review` takes an optional list `draft_ids`, empty for older callers, whose verdict leaves drafts alone. Exactly the drafts named are published, so a draft added in another tab after the page was shown is not sent unseen. An id that is gone, or not the caller's on this request, is a Conflict and nothing is written; an id given twice, or more than 50, is Invalid.
  Drafts become comments in the verdict's transaction, in the order they were written, with their own revision, file, line and side, and the review's declared model and agent type; the drafts are deleted there. Every verdict, `comment` included, refuses a non-empty `head` that is no longer the source head; for `comment` it is compared in the same transaction, after the request's row lock, since the check of today sits in the statement that writes the reviewer row.
- **D4 A review without a verdict.** A third value, `comment`, sends drafts and an optional body, with at least one of the two. It needs only `read`, is open to the request's author, and changes no reviewer row, no round and no gate. It writes no `reviewed` timeline row, since a reviewer's declared model is read from the latest of those; the comments themselves show what was said.
  It answers the caller's stored reviewer row unchanged; a caller with none gets a `Reviewer` with their id and handle, an empty state and 0 rounds, and nothing is stored.
- **D5 One notification each.** `review.commented` gets `review_id`, empty for a comment sent alone; `notifications` writes no row for an event that carries one. `review.reviewed` gets the same id, the number of comments sent with it, and `reviewer_ids`, filled when drafts were sent with it or the verdict is `comment`, and the request is not a draft.
  Its `mentioned_ids` covers the body and every published comment. So the mentioned, the author and the other reviewers get one row each, by the first role that fits, as today: a mention first, the author by the verdict's kind (`review.commented` for `comment`), the other reviewers always `review.commented`. A verdict without drafts notifies as today.
  All new fields have serde defaults. `review.commented` keeps its own `mentioned_ids` filled. An older `notifications` process sends more rows, and none to the author for a `comment` with only a body, so review and notifications are deployed together.
- **D6 Audit and webhooks** still see one event per comment and one for the review. A webhook receiver can now meet the verdict `comment` and the review id; the reference and the type's description in `webhook_source.rs` say so, with the declared version raised.
- **D7 Mentions** are resolved when the review is sent, before the transaction: 10 handles per text as today, each distinct handle looked up once for the whole review, a few at a time. A draft sends nothing to anybody.
- **D8 Portal.** Every new line comment form and every reply on an open request has two buttons: "Add to review" and "Comment now". Enter in a one-line field does not decide between them; the first button is "Add to review". Drafts show in place on Files changed and in a list in the "Finish your review" popover, marked "Pending, only you see it", with edit and delete.
  The popover says how many comments go out and has "Comment" as a third choice. For the request's author it offers only that one. Everything works without script. When drafts cannot be read, the page says so and the popover sends none. A closed or merged request has no popover; when its reader still has drafts there, the Conversation page shows them in a small list with delete only, since D2 keeps them readable.
- **D9 A new push** leaves drafts where they are. They show like comments on an older revision, and are sent with the revision they were written on.
- **D10 CLI.** Commands keep posting at once. `mr comment --draft` saves a draft, `mr drafts <id>` lists them, `mr drafts <id> --delete <draft>` removes one; `mr approve`, `mr request-changes`, `review pass` and `review reject` take `--with-drafts`, which sends the drafts read just before. Without the flag a verdict prints how many drafts stay unsent. `mr send-drafts <id> [<body>]` sends them with the verdict `comment`, which is also the way of the request's author.
  With `--with-drafts`, a read of the drafts that fails for any reason stops the command before the verdict, since an older server would ignore the list and take the verdict alone. Without the flag a failed count (older server, 403, timeout) prints a note and the verdict's exit code is unchanged. `--agent` and `--model` are refused with `--draft`: the review declares them.
- **D11 Purge.** Unregistering a repository deletes its drafts with its merge requests; deleting a user deletes the drafts they wrote. Nothing of a draft is written to a log or an event before it is sent.

## Invariants

- Nobody but its author can learn that a draft exists: not through a read, a count, an event, an error or a conflict.
- A review is sent whole or not at all; a send that names drafts publishes nothing twice (a repeated `comment` with only a body posts again, as `comment` does today).
- No remote call in a transaction or under the repository lock.
- `comment`, `review` and the CLI commands without the new arguments behave as today.
- The gate counts exactly the verdicts it counts today.

## Steps

### Step 1 (SWG-737): Mockups [mockup-implementer, sonnet, medium]

`UILayout/portal`: `merge-request-files.html` and `merge-request.html` (both buttons, a draft in place, edited and deleted, a draft on an older revision, a draft reply, the popover with no, some and 50 drafts, the author's popover, drafts unreadable, a conflict), the README table.

Done when the pages render in both themes at 1400 and 1440 px and show D8 and D9.

### Step 2 (SWG-738): Drafts in review [core-implementer, opus, medium]

D1, D2 and D11 in `api/review` and `modules/review`: the table (added; no existing table changes), the three operations, both purges, the test cleanups, `docs/reference/lorehub.md` and the module rule.
Every place an operation is registered: `scripts/lib/portal.sh`, `modules/apikeys/src/tests.rs`, `tools/apikeysctl/src/tests.rs`, `tools/conformance/src/policy.rs`, the CLI routes, and `scripts/lib/tracker.sh`, where the agent reviewer role gets `saveDraft`, `deleteDraft` and `drafts` and the implementer role is denied them, as it is denied `review.review`.

Tests:

- Every read, count, public twin and activity with a draft present, seen by its author, another reviewer, an admin and a visitor; a stranger's id in `saveDraft` and `deleteDraft`; a draft id used as a thread root.
- The cap; a draft on a closed request; a changed anchor on an edit; each refusal `comment` has.
- A user and a repository purged.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 3 (SWG-739): Sending a review in review [core-implementer, opus, medium]

D3, D4, D6, D7 and the event fields of D5 in `api/review` and `modules/review`, the webhook reference. Starts after step 2.

Tests:

- Sending some of the drafts, all, one that is gone, a stranger's, one twice, 51; a moved head for each verdict; a request closed meanwhile; two sends at once; an older caller without `draft_ids`.
- The verdict `comment`: from the author, a reader and a reviewer who approved before, whose approval, round and declared model stay; its answer with and without a reviewer row; empty with no drafts refused.
- Mentions repeated over several drafts; accounts away leaves the drafts in place; a purge of the user or the repository while a send waits.
- splitproof gets one draft saved and sent across processes, written here and run in step 7.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 4 (SWG-740): One notification per review [core-implementer, sonnet, medium]

D5 in `modules/notifications`, with its reference and module rule. Starts after step 3.

Tests: a review with three comments gives the author, another reviewer and a mentioned user one row each; the verdict `comment` from the author reaches the reviewers; a request still a draft; an event without the new fields; a comment sent alone as today; a redelivered event.

Done when `verifyctl test` is green for `notifications`.

### Step 5 (SWG-741): Drafts in the portal [core-implementer, sonnet, medium]

D8 and D9 in the portal, the gateway with its fake and `policy_tests.rs`, `docs/reference/lore-portal.md`. Starts after steps 1 and 3, SWG-716 and SWG-732 are merged; they change the same pages.

Tests: each state of the mockup; the list sent is the list shown; a conflict and a moved head keep the body and the verdict, `comment` included, which must not come back as Approve; the author sees no Approve; a visitor and another reviewer see nothing of a draft; drafts unreadable or late; an older gateway without the operations; hostile bodies and paths; CSRF on every form.

Done when `verifyctl test` is green for `portal` and the pages match the mockups.

### Step 6 (SWG-742): Drafts in the CLI [core-implementer, sonnet, medium]

D10 with `docs/reference/tracker-cli.md`. Starts after step 3 and SWG-716 are merged.

Tests: each command and flag; a verdict without the flag prints the count and sends none; `--with-drafts` with a failed read sends no verdict; a draft deleted between the read and the send; an older server; the reviewer flow of `review start` and `review pass` with drafts.

Done when `verifyctl test` is green for `tracker-cli`.

### Step 7 (SWG-743): Deploy, live test, gates [main, opus, medium]

Waits for the combined run with the other plans of this night. The live portal and agent reviewer roles get the new operations first. Then: a review with several drafts sent on the host, one notification seen by the author, one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has sent a review with drafts through the page on `lore.arcx.dev` and the run is green.
