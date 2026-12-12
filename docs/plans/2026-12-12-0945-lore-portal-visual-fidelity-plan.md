# Lore portal: visual fidelity (bucket A)

Status: approved by the owner 2026-12-12 ("ok to zaczynaj"; the open questions take their defaults)

Parent: `docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`, section "Classification (2026-12-12)", bucket A.

## Context

**Requested outcome (owner, 2026-12-12):** "ok to zacznijmy od czesci wizualnej" — fix the gaps between
`UILayout/portal/*.html` and the portal pages that need only templates, CSS, the theme script and wording in the
portal crate, with data that already reaches the page context. Buckets B (portal logic), C (Swarog ops) and D
(missing Lore API) are out of this plan.

**Rules for every sub-step**
- The mockup is the spec for which elements a page has, where they sit and what they show; styling uses the
  design-system classes already served (`tokens.css`, `bundle.css`), not new per-page CSS unless the mockup's own
  markup needs it. No element is invented or dropped; a row that turns out to need data the context lacks stops and
  goes back to the lead as B (not built here).
- Only `portal/` and `UILayout/portal/assets/boot.js` change. No handler signature, route, op or contract change. A
  template field that needs a new value computed from data already in a page struct is allowed (a format, a count, a
  link built from fields already there).
- Users see names, never guids.
- Each sub-step updates the matching `portal/src/*_tests.rs` so a test asserts every element it adds.
- Verification per sub-step: `cargo test -p portal` only (one rollout at a time, `safe-verification`). No golden or
  verifyctl stage covers the portal pages; none runs here.
- Each sub-step: mockup-implementer [opus, medium], then one core-reviewer pass [opus, medium] on the commit; local
  findings in one review-fix commit. After each sub-step the lead ticks the matching rows in the inventory doc and in
  the todo items' "Portal mockup fidelity" subsections (`docs/todo/lore.md`, `docs/todo/review.md`), moving an item
  to its done file only when all its A rows are closed and it has no B/C/D part.

- Where the mockup replaces an element the portal already has, the sub-step removes the old one (no old rail beside
  the new): the branch-name datalist inputs, the Viewed badge plus "Unmark viewed", the single crumb tail.
- The portal's CSP allows only `script-src 'self'` (`portal/src/main.rs:170-173`): no inline handlers.

**Exclusions:** Profile (roadmap Step 12c, page not landed); Device approval copy (accounts module; the subtitle is an
owner choice, see Open questions); the Loading state (server-rendered pages show no skeleton; see Open questions);
a real pager "Previous" (B: cursor trail); File asset Download (B); every B, C and D row. Rows the classification
called A that this plan reclassifies (the lead corrects the inventory doc in Step 5):
- Repository locks footer "stale after 14 d …" and the My locks subtitle "A lock older than 14 d is stale": B. The
  portal has no `loreapi` dependency (`portal/Cargo.toml`) and sees only a `stale` bool
  (`portal/src/gateway.rs:139-141`); a literal "14 d" would be a second copy of `STALE_LOCK_DAYS`
  (`api/lore/api/src/lib.rs:53`). It needs the lock ops to answer the rule.
- Branches foot "Protected branches accept changes only through a merge request" (`branches.html:96`): dropped
  here; protection cannot be read back from Lore (D) and review does not enforce it, so the sentence may be false.
- Notifications "Kept for 90 d": B; fixed text would drift from `NOTIFICATIONS_RETENTION_DAYS`.

## Steps

### Step 1a — Copy handler and file pages [mockup-implementer, opus, medium]

- One copy handler in `UILayout/portal/assets/boot.js` (served as `/assets/boot.js`), delegated on an attribute
  such as `data-copy`, using `navigator.clipboard.writeText` and the mockup's copied feedback. It does nothing when
  `navigator.clipboard` is missing (it exists only on HTTPS or localhost). The mockups, the theme switch and the
  account menu keep working with it.
- Repository files sidebar: Copy on the clone command (`portal/src/pages.rs:239`); "Connect a device" as a link
  (`repo-files.html:57`), target per Open question 1.
- Repository folder: crumbs per folder segment (override `crumb_tail`; `crumbs` is in the context,
  `pages.rs:434,527`).
- File text: Copy path (`pages.rs:589`).
- File asset: the mockup's two-column grid with the sidebar (`file-asset.html:10`); Copy path (`pages.rs:603`).
- Tests: `browse_pages_tests.rs`, `pages_tests.rs`.

### Step 1b — History and revision [mockup-implementer, opus, medium]

- The history row and `RevisionPage` gain an `id` field (hex of the revision id the handler already holds;
  `pages_history.rs:159,289-304`) for Copy.
- History: Copy revision id on each row (`history.html:25`).
- Revision: "committed <relative day> at HH:MM" wording from `timestamp` (`revision.html:15`); Copy id
  (`revision.html:13`); the selected-file marker (`file-row.html:2`, `:target` CSS; each row gains an `id`). The
  relative day reuses `day_label` (`pages_history.rs:85`).
- Tests: `history_pages_tests.rs`, `pages_history_tests.rs`.

### Step 2 — Compare, new merge request, merge request lists [mockup-implementer, opus, medium]

- Compare (`compare.html`, `compare_pages.rs:54,61`): crumbs root "Repositories"; h1 "Compare changes" with the
  base/head subtitle; Swap and Create in the bar; "Can merge without conflicts" badge from `merge.mergeable`;
  summary of files and added/removed lines from `count`, `added`, `removed`; the revisions table layout (its Files
  column is B and stays out).
- New merge request (`merge-request-new.html`, `merge_request_new.rs:58`): crumbs and the "Into <repo>" line;
  Into/From as selects over `names` in the mockup's order while the branch listing is whole; when it is cut
  (`opened.branches.cut`, `merge_request_new.rs:77-84`) they stay free-text inputs, since a select would hide the
  branches past the cap (a new `cut` bool on `NewPage` is allowed); "Open full compare" link to
  `/r/{id}/compare?base&head`; two columns, field labels, description help, Draft help and Cancel; label chips with
  "Add label" over the free-text labels (no catalog).
- Merge request lists (`review_pages.rs:134-136,274-275`): repository footer "N open in …" wording; pager labels as
  in the mockup (Next only gets a real target; Previous stays a link to the first page, as today).
- Tests: `compare_pages_tests.rs`, `merge_request_new_tests.rs`, `review_pages_tests.rs`.

### Step 3 — Merge request, files changed, merge box [mockup-implementer, opus, medium]

- Merge request (`merge-request.html`, `merge_box.rs`, `merge_request_pages.rs:157`): Cancel in the review
  popover; the Locked detail names the holder (`merge.held[].handle`); pending reviewer chips from the page's
  `reviewers` rows (`Reviewer::state` has a pending value, `api/review/api/src/lib.rs:96`;
  `merge_request_pages.rs:157-162,194`); sidebar "Locks in this merge request" from
  `merge.held`; Details Id from `head.number`.
- Files changed (`merge-request-files.html`, `file-diff.html`): crumbs ending "!N"; "Comment on file" stays the
  existing link (`file-diff.html:5`) styled `btn sm ghost`; the Viewed button state; asset size change in the file head (`diff.before.size`/`diff.after.size`); the
  "N more files below" wording.
- Merge box states (`merge_box.rs:232,252,348,404-406`): the mockup's wording only in the whole-branch case
  ("No files locked by others"); the changed-files string keeps saying changed files; pending chips; foot "Push a
  fix and ask X to review again" from `merge.changes`; conflicts detail "N files changed on both sides".
- Tests: `merge_request_pages_tests.rs`, `merge_request_files_tests.rs`, `merge_box_tests.rs`.

### Step 4 — My locks banner and sign-in [mockup-implementer, opus, medium]

- My locks: the stale banner names the file and its age from the rows' `stale` and `since` (this page's rows only;
  a stale lock on another page is B).
- Sign-in: h1 names the deployment (`deployment`, `sign-in.html:22,25`); intro copy naming reviews and locks.
- Tests: `locks_pages_tests.rs`, `auth/tests.rs`.

### Step 5 — Close-out [lead, inline docs]

- Correct the inventory classification for the reclassified rows above; add a `## Owner checks` item in
  `docs/todo/lore.md`: Copy works on the deployed portal, both themes still switch, the account menu still opens.
- Tick the remaining inventory rows; move closed todo items to the done files; republish the "Lore Portal mockups"
  artifact only if `boot.js` or a mockup changed (Step 1 changes `boot.js`).
- Redeploy to Hetzner is not part of this plan unless the owner asks.

## Open questions (owner)

1. "Connect a device" target: the device approval page (`/device` on accounts) or a docs page on `lore login`?
   Default if no answer: the device approval page.
2. Device approval subtitle "after `lore login`": the page serves every device client; keep it generic (default) or
   name `lore login`?
3. Loading state from `states.html`: drop it (default; server-rendered pages never show it) or keep for a later
   client-side load?

## Risks

- A row marked "hypothesis" in the classification (label chips, the device link) may need
  data the context lacks; the sub-step stops on it instead of inventing, and the lead reclassifies it as B.
- `boot.js` is shared with every `UILayout/portal/*.html` mockup, the tracker mockups included; no test runs JS
  (`portal/src/tests.rs:127,147` only checks it is served), so the Owner check in Step 5 covers it.
