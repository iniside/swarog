# Review TODO (done)

Last updated: 2026-12-12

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
