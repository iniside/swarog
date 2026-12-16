---
paths:
  - "docs/todo/**"
  - "docs/plans/**"
  - "docs/roadmap/**"
---

# TODO, plan and status doc format

File locations and the leftover rule: `.agents/shared/core-rules.md` **Plans And
Status Docs**.

## Tracker issues

New open work (a bug, a gap, a known limit, a review leftover the owner
deferred) is a tracker issue in project `SWG`, never a new `- [ ]` item in
`docs/todo/`. The lead files it after the owner's decision:

```
tracker create "<short title>" --type <bug|feature|limit|perf|test-gap|debt|chore> \
  --priority <now|next|later> --area <the plan's Area> --body-file - --no-claim
tracker link <new key> discovered-from item <the step's task key>
```

- The body says what it is and its user-visible effect, why it was not fixed and
  the cost of fixing it: the **Leftovers for owner** entry as reported.
- A leftover of a plan step links `discovered-from` that step's task item (`tracker
  doc show <slug>` lists the step tasks); one with no plan step gets no link.
- The commit that fixes an issue names it with a closing keyword (`Closes SWG-n`,
  `docs/reference/tracker-cli.md` Automatic links); the tracker closes it on the push.
- `## Owner checks` stay in the TODO files until the owner decides their place in
  the tracker.

## TODO lists (legacy)

The files below predate the tracker: they are only closed, or moved to the
tracker. The rest of this section is their format.

- A TODO list is a set of `- [ ]` task items; a plan's migration inventory
  table is a record, not a TODO list. Feature-level status lives in
  `docs/roadmap/feature-tracker.md`; a feature first found during work becomes
  a tracker row with `(added YYYY-MM-DD)`.
- Every topic is a pair: `<kebab-topic>.md` (open work) and
  `<kebab-topic>-done.md` (closed work, empty until the first item closes), no
  date in the name. Topics are module/crate kebab names (`accounts`, `wallet`,
  `core-edge`, `splitproof`); cross-cutting topics use a name
  (`account-deletion`, `event-plane`, `agent-tooling`). Both files have a
  `Last updated: YYYY-MM-DD` line under the title, changed on every edit.

### Open file

These sections, in this order, and nothing else:

- `## In progress` — someone started it and it is not finished; parked or
  merely partial/unverified items are not in progress.
- `## Owner checks` (optional) — things only the owner can verify by hand (live
  fleet, browser, client), each naming what to check and where; no `###`.
- `## Open` — not started; may hold `###` area subsections, with postponed work
  in a last `### Deferred`.
- `## Notes` (optional) — background, design context, links, decisions,
  measured facts, rejected alternatives and non-goals under `### Not doing`;
  never a task.

Every task is a `- [ ] **Short title**` line (a short noun phrase) with detail
indented under it. Empty `In progress`/`Open` keep a `_None._` line.

Existing deferred leftovers sit under `### Known limits (<plan-slug> step N)`
or `### Known limits (<area>)` in `## Open`; new ones are tracker issues.

### Done file

`- [x] **Short title** (YYYY-MM-DD, <ref>)` items, newest first, detail
indented. `<ref>` is exactly one of `<plan-slug> step N`, a commit sha (7-12
hex), or `no ref`; an unknown date is `date unknown`. Nothing closed: a single
`_None._` line.

### What is an item

A real gap in a feature or a real bug, in the product or tool, that someone
must fix later. Session and process notes are never items (a fleet not
restarted, a build/test/review/measurement not run in this session, a commit
that took someone else's file): say those in the report.

### Lifecycle

- The implementer lists leftovers under **Leftovers for owner**; the owner
  decides per item; the lead fixes the "fix now" items in the same task and
  files only the deferred ones as tracker issues (**Tracker issues** above).
- Finishing an item moves it to the done file with the date and the plan step
  or commit (the step's implementer, in the step commit). Open items are not moved
  to `In progress`; an item a plan takes up is moved to the tracker.
- Before committing a plan step or named fix, re-check the open items of the
  TODO topic for the area you changed (Known limits included) and move every
  item the change fixed or made obsolete to the done file in the same commit;
  leave items you cannot prove closed untouched.

## Plans

A plan file carries no `Status:` line (`tracker doc check` warns, sync never sends
it): the status (`draft`, `waiting for approval`, `in progress`, `done`) is set in
the tracker with `tracker doc status <slug> <status>` or the status control on
the plan's portal page. A new plan syncs as `draft`. When a plan is finished
but some steps have no step commit, set `done`; when it waits for the owner's
approval, set `waiting for approval`.

The title is followed by a `Version:` line that sync writes, never by hand.
Every tracker item carries a priority and an area (owner, 2026-12-15), so the
header also carries `Priority:` and `Area:` lines; sync applies them to the
step tasks it creates (`docs/reference/tracker-cli.md` Plan files).

Moving a plan into `in progress`, or out of `in progress` or `done`, needs project
admin (approval). An approved plan is not synced again: change it with
`tracker plan ...` (or `tracker set-fields` on a step's task), then
`tracker doc export <slug> --out <file>` and commit the file; `doc sync` of it is
refused.
