# Repository About panel, topics and Explore
Version: 2

Priority: next
Area: portal

## Context

Milestone "LoreHub 5: Repository page and Explore". Owner, 2026-12-20, on the About sidebar of SourceLab's repository page: "to ja chce
jeszcze cos takiego"; on its Explore page: "to tez chcemy. wyszukiwanie publicznych repo i zakldke explore". On starting with
these two (2026-12-22): "no tak mozemy zaczac".

Outcome: a repository page says what the repository is (description, topics, README, license, latest revision, date added,
recent contributors), the people who manage it edit the description and topics in the portal, and anyone, signed in or not, finds public
repositories on an Explore page and from a search box in the header.

Covers SWG-650, SWG-652, SWG-254 and the search box of SWG-272.

Excluded: the Languages bar, and Watch and stars (the milestone's other two issues, planned next), releases and packages rows, search of
files, merge requests and people, topics on the New repository form, writing the description back to loreserver, a new module,
event or cache.

### What exists

- The root Files page already has an About panel (`portal/src/templates/repo-files.html`): default branch, size, your access. It
  grows; no second panel. The description is only in the page head.
- `lorehub.repositories` holds `description` (written at create, no later writer), `registered_at`, `last_push_at`. No topics.
- `lorehub.publicList` pages the public repositories in authz's order and takes no query. The portal's `?q=` filter runs over a
  listing cut at 1,000 entries. It stays as the listing the pages use to open a repository; a search needs its own order and cursor,
  so it is a new op, not another argument.
- For a repository with no stored default branch (made with the CLI or the admin page) the portal takes both the default branch **and the description** from loreserver
  (`browse_pages.rs`, `open_reading`), which would hide an edited description.
- Lore numbers a revision one above the higher of its parents (`next_revision_number` in `branch_push.rs`), so after merges the head's number is
  not the number of revisions, and Lore has no count call.

## Decisions

- **D1 Topics.** At most 10 per repository, each 1 to 32 characters of `a-z`, `0-9` and `-`, not starting or ending with `-`. Stored
  lowercase, without repeats, in the order given. One column on `lorehub.repositories`, `topics text[]` defaulting to empty; a NULL reads as none.
- **D2 Migration.** That column is one additive `ADD COLUMN IF NOT EXISTS` through `Ddl::migration`; the live data stays. It is not
  added to `ADDED_COLUMNS`, which refuses to boot over a table without the column. **Needs the owner's go, given with this plan's approval.**
- **D3 Contract.** `lorehubapi::Repository` gains `topics` and `registered_at`, with a serde default, so `list`, `publicList` and `pinned` all carry them and an
  older peer still parses. Two new user ops: `updateDetails` and `publicSearch`.
- **D4 `updateDetails`** sets the description and topics together. Holders of `admin` or `owner`, the people who see the Settings tab;
  without `read` NotFound, with `read` only Forbidden. It carries the description and topics **lorehub stored** when the form was drawn,
  the description nullable, never loreserver's fallback text. When the stored ones differ (NULL-safe, in the same UPDATE) it answers
  Conflict and writes nothing. Line endings become LF on write and on both sides of the compare. Limits: the create op's
  description cap and D1, for the shown values too.
- **D5 Lorehub's description wins.** NULL means never set, and only then does the portal show loreserver's; an empty one means cleared and shows as none. This holds
  whether or not the default branch is stored. The portal keeps the difference through its gateway, its listing row and the merge of the two lists.
- **D6 `publicSearch`** needs no sign-in, like `publicList`: query, topic, cursor, limit. It answers only granted repositories the
  anonymous client reads, asked from authz on every call. The query matches a part of the name, description or a topic, ignoring case, with
  `%` and `_` taken literally; the topic matches exactly; both empty lists all. Latest push first, never pushed last, keyset
  cursor. Rows are `publicList`'s: no actions, no user ids. No index: the filter runs over the public set only. Caps: query 256 bytes
  with no NUL, topic as D1, cursor `MAX_CURSOR_BYTES`, else Invalid; limit 0 Invalid, over 100 clamped. A description never set in lorehub
  is not searched and not shown in the results until someone saves one; that repository is found by name and topic.
- **D7 About panel**, on the root page: description, topics linking to Explore, README and License links, latest revision
  ("rev 4825", linking to History), branches, the date added, recent contributors, then today's rows. No row claims a commit count. "Added" is
  when lorehub registered the repository, which can be later than its creation. Folder pages keep today's rows only. An empty repository's
  page shows description, topics and the date, without the revision, file and contributor rows. License is a root file named `LICENSE`,
  `LICENCE` or `COPYING` with any extension; the panel links it and does not guess its type.
- **D8 Contributors** are the distinct authors of the newest page of the shown branch's history, at most 8, named the way the History page
  names them. One more Lore read, under the page's read budget: when it fails the row is left out and the page still renders. No new op: lorehub's own event log
  keeps only 90 days and needs the bridge.
- **D9 Explore** is `/explore`, in the navigation for everyone: search box, topic filter, Next paging. For a signed-in user with
  a query, up to 5 matches from their own repositories come first, linking to `/repositories?q=`, so a private repository typed in the header is found.
  They come from `lorehub.list` alone (its 1,000-entry cut stays), on the first page only, and leave out the ones known to be public.
- **D10 Signed out, Explore replaces Repositories.** Both would show the same public list, so `/` and `/repositories` send a visitor to
  `/explore`, keeping `q`. The visitor half of the Repositories page, its navigation entry for visitors and its mockup go away. A signed-in user's
  Repositories page keeps its look; its filter also matches topics, so that "All matches" on Explore shows what it promises (changed 2026-12-22, review of !253). **Needs the owner's yes.**
- **D11 The header box** is a plain GET form to `/explore`, on every page, labelled "Search repositories". The mockup's "files, merge requests,
  people" and Ctrl K are not promised.

## Invariants

- A private repository never appears in `publicSearch`, also right after it was made private.
- A search answer carries no user id and no caller action.
- An edit made over someone else's change is refused, never merged silently.
- A failed optional read (contributors, README) never fails the repository page.

## Steps

### Step 1 (SWG-663): Mockups of the About panel, Details form, Explore and header search [mockup-implementer, sonnet, medium]

`UILayout/portal`: the About panel in `repo-files.html` and `repo-files-anon.html` (full, and with no description, topics or license), a Details
panel in `repo-settings.html` with its error and conflict states, new `explore.html` and `explore-anon.html` (results, own matches,
topic filter, nothing found, unavailable), the header box and the Explore entry in the shell of these pages, and the README's screen table.
`explore-anon.html` replaces `repositories-anon.html`, which is deleted.

Done when the pages render in both themes and show D7, D9, D10 and D11.

### Step 2 (SWG-664): Topics, updateDetails and publicSearch in lorehub [core-implementer, opus, medium]

`api/lorehub` and `modules/lorehub` (D1 to D6; new files, `user.rs` only delegates), the ops catalog, the conformance policy rows, the
portal's API key policy in both places that list it (`modules/apikeys/src/lib.rs`, `scripts/lib/portal.sh`), `docs/reference/lorehub.md` and
`.claude/rules/modules/lorehub.md`.

Tests:

- `migrate` over a table without the column adds it and keeps the rows; a second run changes nothing.
- A bad, repeated, eleventh or too long topic is refused or normalised as D1 says, and nothing is written on a refusal.
- An edit by an admin and by an owner lands; by a reader Forbidden; by a stranger NotFound; over changed values Conflict with the row unchanged.
- The first edit over a description that was never set lands, and so does one of a multi-line description sent with CRLF.
- Two edits from the same shown values at once: one lands, one is Conflict.
- Search by name, description and topic, in another case, and with `%` and `_`; topic alone; both; paging over equal and missing push times
  loses and repeats nothing.
- A private repository is absent, and a public one is absent on the next call after it was made private. No anonymous client: an empty page.
- Each cap of D6 and D4 holds at its limit and refuses one over it.
- `Repository` parses without the new fields.
- splitproof gets one edit and one search through gateway-svc; it is written here and run in step 5.

Done when `verifyctl test` is green for the touched crates, `archcheck` is clean and `conformancecheck` is green except the goldens blessed in step 5.

### Step 3 (SWG-665): About panel and the Details form in the portal [core-implementer, sonnet, medium]

The portal gateway and its fake for `updateDetails` and the new fields, D5 in `open_reading` and the listing merge, D7 and D8 on the root page in both the
signed-in and signed-out view, the Details panel in Settings, `docs/reference/lore-portal.md`. The new op's path joins `portal/src/gateway/policy_tests.rs`.

Tests:

- The full panel, and one with no description, topics, README or license.
- An edited description shows on a repository with no stored default branch; a cleared one does not bring loreserver's back.
- A repository showing loreserver's description saves on the first try.
- A subfolder's README and LICENSE do not appear in the panel; an empty repository shows its description and topics.
- A failed history read leaves the page at 200 without contributors.
- The form saves, shows a refusal beside the field, and on Conflict shows the stored values; without the CSRF token it is refused.
- A topic and a description with markup are escaped.

Done when `verifyctl test` is green for `portal` and the page matches the step 1 mockup.

### Step 4 (SWG-666): Explore page and the header search box [core-implementer, sonnet, medium]

`/explore`, the navigation entry, the header box and the visitor redirects (D9 to D11), `publicSearch` in the portal gateway, its fake and
`policy_tests.rs`, `docs/reference/lore-portal.md`. The visitor branches of `repositories.html` are removed and their tests move to Explore.

Tests:

- Results signed in and signed out, by query and by topic; Next keeps both; nothing found; a failed search answers the state page.
- An own public repository appears once.
- Own matches show only with a query, only for a signed-in user, and never on a visitor's page; when that read fails the public results still show.
- `/` and `/repositories?q=x` send a visitor to Explore with `q`; a signed-in user stays.
- The box is on every page of the shell and keeps the current query on Explore.

Done when `verifyctl test` is green for `portal` and the pages match the step 1 mockups.

### Step 5 (SWG-667): Deploy, live test, gates [main, opus, medium]

Redeploy the host with its profile, server before portal, and add the two ops to the portal's API key policy there. Check that the
existing repositories are still listed. The owner sets a description and topics on the swarog repository and finds it from Explore while signed out.

After that, once: bless the public-api, contract and conformance goldens after reading their diff, then `conformancecheck`, splitproof and one `verifyctl --fast`.

Done when the owner has seen both pages on `lore.arcx.dev` and the run is green.
