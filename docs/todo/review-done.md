# Review TODO (done)

Last updated: 2026-12-22

- [x] **Lore branches planner test fails** (2026-12-22, 0d3373e6)
  The test depended on table statistics other tests left behind; it now brings its own rows and `ANALYZE` (SWG-702).
- [x] **Conformance input golden red since step 8c hides new drift** (2026-12-18, 5924cd39)
  `tools/conformance/input-fields.golden.tsv:278` has the `review.openCounts` row; the golden was blessed again in 5924cd39, 92793b24 and 5ad19d9e.
- [x] **Account names hidden from visitors** (2026-12-18, public-account-names step 2)
  A page opened with the anonymous token now names accounts through `lorehub.publicUsers` (`Accounts::names` with no bearer).
- [x] **No test for the anonymous names path** (2026-12-18, public-account-names step 2)
  `assert_public_names` (portal/src/browse_fixtures.rs) checks one `lorehub.publicUsers` call with the API key and no bearer.
- [x] **Revision comments storage and portal threads** (2026-12-14, a532841d)
  `review.revision_comments` table, `review.revisionComments` / `review.commentRevision` ops with purge
  (`669b8f81`, `dc1c30e6`), and Revision page line/file threads (`POST /r/{id}/rev/{sig}/comment`, `a532841d`;
  conformance and splitproof code in `42b0c5f2`). No durable `review.revision_commented` event yet; `@mention`
  notifications remain for Wave C.
- [x] **Timeline events on the merge request page** (2026-12-14, e16423ad)
  `review.timeline_events` table, in-tx lifecycle writes (`opened`, `ready`, `edited`, `reviewers`, `pushed`,
  `reviewed`, `resolved`, `closed`, `reopened`, `overridden`, `merged`), `review.timeline` op with purge
  (`669b8f81`, `36750679`), and Conversation timeline rows (`e16423ad`; conformance and splitproof code in
  `42b0c5f2`).
- [x] **History and Revision merge request links (`merge_revision`)** (2026-12-14, 0ef7bec4)
  Exact `merge_revision` in `lorehub::Revisions::merged_heads` (`0ef12a33`), `review.merge_requests.merge_revision`
  with `reviewevents::Merged.merge_revision` and `review.byMergeRevisions` (`669b8f81`, `d28553a7`), `!N` links on
  History merge rows, and `merge of !N into <branch>` on Revision (`0ef7bec4`).
- [x] **Merge box: changes-requested verdict comment quote** (2026-12-14, 0ef7bec4)
  `review.reviewers.verdict_comment` stored on `review.review` (`669b8f81`, `d28553a7`) and quoted in the merge box
  *Changes requested* detail (`0ef7bec4`). Protected-target state remains open in `docs/todo/review.md` (`[D]`).
- [x] **Resolved thread header (`Resolved by <handle>`)** (2026-12-14, 0ef7bec4)
  `review.comments.resolved_by_id` / `resolved_by_handle` stored on `review.resolve` and cleared on user purge
  (`669b8f81`, `d28553a7`), rendered as `Resolved by <handle>` on Conversation and Files (`0ef7bec4`).
- [x] **Merge request lists: Previous and the filtered footer** (2026-12-12, lore-portal-portal-only step 7a)
  Previous walks a cursor trail; Repository, Author and Reviewer filters; with a Repository filter the footer
  counts the merge requests in other repositories.
- [x] **Merge request files: header, summary and folder tree** (2026-12-12, lore-portal-portal-only step 6b)
  "wants to merge N revisions", Edit/Review buttons, tab counts on every merge request page, binary total,
  "N of M viewed" and a folder tree (root files first, each folder once).
- [x] **Merge request files: lock info in diffs** (2026-12-12, lore-portal-portal-only step 4)
  Each file's diff head shows another user's lock as a warn banner (holder, age, stale badge, "Ask before merging.")
  and the viewer's own as "Locked by you."; no lock id (Lore has none).
- [x] **No stale badge on the merge box's locks** (2026-12-12, lore-portal-portal-only step 4)
  Lock rows from `portal/src/lock_rows.rs` carry `stale` and draw the badge on the merge box, New MR and files pages.
- [x] **No Review requested / Mine counts in the portal sidebar** (2026-12-12, lore-portal-portal-only step 3)
  The shell draws both counts on every signed-in page: one-row `review.list` reads under the count budget,
  started beside the page's own reads, capped "100+", hidden on a miss or failure.
