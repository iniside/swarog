---
paths:
  - "modules/tracker/**"
  - "api/tracker/**"
  - "cmd/tracker-svc/**"
---

# tracker

- **tracker** — the global item vocabulary (types, flags, priorities) is edited on the Operator page
  `tracker-vocabulary` (`modules/tracker/src/admin.rs`; read op `tracker.vocabulary`, any signed-in
  caller). A value is archived before it can be remapped or deleted; delete refuses a value an item
  still holds. A remap (`(none)` clears a flag or priority, never a type) rewrites the items in one
  transaction, locking vocabulary rows `FOR SHARE` then items `ORDER BY id FOR UPDATE` (the order of the
  purge sweep and `delete_project`; never hold a vocabulary row `FOR UPDATE` while waiting for an
  item) and writes `item_history` rows with `actor` NULL and `operator` the login; nothing reads that
  column yet. A rename is three transactions, so a failure can leave the old name archived. Schema
  changes need a forward migration on the live host, with the owner's go (`migrate` refuses a
  table lacking a newer column; a local database is dropped with `DROP SCHEMA tracker CASCADE`). A project links to one Lore repository (`tracker.setRepository`, `Project.repository`;
  one project per repository, a second is Conflict): linking needs tracker project admin and lorehub `admin` or `owner`
  held by the caller itself, global or on the repository, read through `AuthzQuery` on kind `lorehub` (no `requires(lorehub)`);
  unlinking needs only project admin. Subscription `tracker.repository-changed.v1` (Genesis) on `lorehub.repository_changed`
  clears the link on `unregistered`. Subscriptions `tracker.commit-links-pushed/-created.v1` and
  `tracker.review-links-opened/-updated/-merged.v1` (`AfterRegistration`) link keys in pushed commit messages and merge
  request titles and descriptions as `implemented-by` and record closing keywords as `tracker.close_intents`; rules and
  who may close: `docs/reference/tracker-cli.md` Automatic links. A `lore-revision` link value is
  `<repository>:<signature>` (check `links_lore_revision_check`), intents keep the bare signature. The commit subscriptions also
  write `tracker.commits` (`commit_schema.rs`, keyed on (repository, signature)) in the delivery transaction: the pusher, Lore's
  metadata and the trailers the message declares (`trailers.rs`), all declared except `pushed_by`; read op `tracker.commits`
  (`commits.rs`, project read; CLI `tracker commits`); item type `task` is seeded; `tracker lore --` signs commits with `Task:`,
  `Agent:` and `Model:`. Documents (`tracker.documents`, `document_schema.rs`, doc types `plan`, `research`, `reference`) are
  written by `tracker.syncDocument` (`document_store.rs`, one transaction; a new document is `draft`, the status field is ignored): each plan step becomes a `task` item linked
  `part-of`, body item keys are linked `addresses`, both written only by sync; a plan is also stored with its structure (`tracker.plan_prose`, `plan_steps`, `plan_revisions`, `plan_schema.rs`) and `getDocument` composes its body from them and the step tasks; `tracker.editPlan` (write action, `plan_edit.rs`) edits it in one transaction (section, remove_section, add_step, remove_step, move_step, tags) and makes or retires the step tasks as sync does; reads `tracker.getDocument`, `listDocuments`,
  `documentRevisions`, decisions `tracker.documentDecision`. The only status writer is `tracker.setDocumentStatus` (write
  action, and project admin to move a plan into `in progress` or out of `in progress` or `done`; compare-and-set on `from_status`, Conflict naming the stored status, the same status Invalid; `document_status.rs`),
  which appends `tracker.document_status_changes`; `getDocument` returns the last one as `status_change`. Sync of a structured plan in `in progress` or `done` is a Conflict (`planmarkdown::PLAN_APPROVED`). `tracker.itemsLinkedTo` /
  `publicItemsLinkedTo` list the items with an `implemented-by` link to a target (the portal's merge request panel); format and CLI: `docs/reference/tracker-cli.md` Plan files.
  Areas carry path patterns (`tracker.setAreaPaths`); a project has a step scope mode `off|warn|enforce` (`setScopeMode`, no row
  means warn) and `stepScope` reads the mode with each live area's paths. `step start|submit|finish` log to `step_events` with their scope
  extensions in `step_extensions` (`recordStepEvent`, one transaction; read by `stepEvents`): `docs/reference/tracker-cli.md` Step commands.
  Milestones (`milestone_schema.rs`, `milestones.rs`): `tracker.milestones` per project (unique title ignoring case, at most
  `MAX_MILESTONES_PER_PROJECT`) with `milestone_history`; an item is on at most one through a `tracker.links` row of kind
  `milestone`, written only by `createItem` (its `milestone` argument, on the milestone from version 1), `setItemMilestone` and the merge (`link`/`unlink` refuse it; the first two insert it through `tracker.link_milestone`). The milestone ops (`listMilestones`,
  `getMilestone`, their `public*` twins, `createMilestone`, `editMilestone`, `setMilestoneState`, `deleteMilestone`) are in the `User`
  trait; `setItemMilestone`, `duplicatePairs`, `resolvePair` and `mergeItems` in `Items`. Writes need project `write`, the duplicate
  ops `admin`; counts cover only items the caller reads. Dedupe job (`dedupe.rs`, `dedupe_schema.rs`, subscription
  `tracker.dedupe-on-scheduler.v1` on the hourly `tracker-dedupe` schedule): each fire scans up to 64 granted projects never scanned (first) or whose
  `tracker.dedupe_runs` row is 7 or more days old, one project per transaction, the 5 s budget checked between projects so one scan can run past it, and inserts a `pending`
  `tracker.duplicate_pairs` row for two open items whose titles reach trigram similarity 0.3 (unique per project and ordered
  item pair; states `pending`, `dismissed`, `later`, `merged`; `later` returns to `pending` on the next scan, `dismissed` never). It
  never merges. `mergeItems` (`dedupe_pairs.rs`, one transaction, both versions checked, items of one project, the merged item not
  closed and not a plan step's task) makes `from` state `duplicate` with a `duplicates` link to `into` and moves the manual item-to-item
  links (dropping one the survivor already has or one that would point at itself), the comments and an open milestone link the
  survivor lacks; every other link and the history stay. Lock order: the `tracker-f2-milestones` plan, D12.
  Roadmaps (`roadmap_schema.rs`, `roadmaps.rs`): `tracker.roadmaps` per project (unique name ignoring case, at most
  `MAX_ROADMAPS_PER_PROJECT`, `open` or `archived`) with `roadmap_history`; a milestone is on at most one through
  `milestones.roadmap_id` (no foreign key; added by a migration, so not listed in `ADDED_COLUMNS`), set by `createMilestone` and
  `editMilestone`. The roadmap ops (`listRoadmaps`, `getRoadmap`, `publicRoadmaps`, `publicRoadmap`, `createRoadmap`,
  `editRoadmap`, `setRoadmapState`, `deleteRoadmap`) are in the `User` trait. An archived roadmap takes no new milestones
  (`ROADMAP_IS_ARCHIVED`); an edit that keeps it passes. `deleteRoadmap` moves its milestones to none, each with a version bump
  and a history row. Counts and next due (earliest among open milestones) are computed at read. Lock order: the
  `tracker-roadmaps` plan, D6.
  Saved views (`saved_view_schema.rs`, `saved_view_store.rs`, `saved_views.rs`): `tracker.saved_views` per project holds a name, a list
  query and columns. `owner_user_id` NULL is a shared view, else the view is private to that user. The ops (`listViews`,
  `publicViews`, `createView`, `editView`, `deleteView`, `shareView`) are in the `User` trait. Reading and keeping private views
  needs project `read`; creating, editing or deleting a shared view and sharing a private one need `write`. Another user's
  private view is NotFound, to a project admin too; an agent's private views are its own, not its parent's. `shareView` clears
  the owner, keeps `created_by` and has no way back. A name is unique ignoring case among the project's shared views and among one
  user's private ones there; caps `MAX_SHARED_VIEWS` per project and `MAX_PRIVATE_VIEWS` per user and project. A write checks the
  query's syntax only, so a view may name a milestone or plan that is gone and the list then refuses it. The user purge deletes
  the user's private views whole (`delete-row`; a cleared owner would share them) and clears `created_by` on shared ones.
  Lock order: the user, the project row, the view row last.
  Open work: `docs/todo/tracker.md`.
