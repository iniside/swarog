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

`docs/todo/` takes no new items; existing ones are only closed or moved to the tracker.
A topic is a pair, `<topic>.md` (open) and `<topic>-done.md` (closed). Closing an item moves
it to the done file, newest first, as `- [x] **Short title** (YYYY-MM-DD, <ref>)` with `<ref>` a
`<plan-slug> step N`, a commit sha or `no ref`; an empty section keeps `_None._`, and both files
get a new `Last updated:` line. When a change fixes an open item of the topic you worked in, close
it in the same commit; leave items you cannot prove closed. Feature status lives in
`docs/roadmap/feature-tracker.md`.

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
