# Agent tracker: default vocabulary research

Date: 2026-12-06 · Status: research (no code) · Feeds: a future plan, after the Lore + portal implementation plan

## Question

What default vocabulary (item types, states, priority, other axes, document kinds, link kinds)
should an agent-facing tracker ship with, so that agents can find what they need and stop
inventing new categories? Evidence: the markdown tracking files in three of the owner's
projects: swarog (this repo), `G:/ArcGame` and `G:/UnrealPluginDev`.

## Decided (owner input, 2026-12-06)

- The tracker holds issues and roadmap/milestones first. Plans, research and reference
  move in later, in a second phase, so they can be linked to concrete changes and issues.
- It is independent of any repository. A repository or revision is an optional link, and
  Lore is not required.
- Agents are the main users. Access is a simple HTTP API, plus tools or scripts agents
  write against it. No complex MCP server.
- It does not impose a workflow. It structures information so that agents can search it,
  and so that the set of categories does not keep growing.
- The vocabulary is operator data, not hard-coded enums. It is edited in the admin portal
  and ships with a preconfigured default built from the experience in these three projects.
  It is closed for agents and editable by the operator.
- Timing: research only, until the Lore + portal implementation plan is finished.

## Method and confidence

Three read-only Explore agents (sonnet, medium) surveyed one project each on 2026-12-06.
None of the per-type counts below is exact.

| Project | What was read | How types were counted |
|---|---|---|
| swarog | All 36 open TODO files, parsed for headings and the titles of all 564 items. About 40 item bodies read in full. The tracker head and the status-docs rule read. | By judgement from titles |
| ArcGame | All 64 TODO files parsed programmatically: headings, all 997 titles and the first lines of each body | From a hand-classified random sample of 70 items, extrapolated (about ±5 points) |
| UnrealPluginDev | 4 of the open TODO files read fully. Titles of all 372 `arc-rml-ui.md` items. About 30 bodies sampled. | Keyword rules plus that sample (about ±10 per type) |

Plans, specs, research and reports were sampled through their headers and headings only.
Treat the shares as directional and the single numbers as estimates.

## Findings per project

### Inventory

| | swarog | ArcGame | UnrealPluginDev |
|---|---|---|---|
| TODO topics, each an open + done pair | 36 | 32 | 4 |
| Open items | 564 | 997 | ~480, including ~50 owner-check bullets |
| Done items | 139 | 368 | ~283 |
| Plans | 126, plus 20 step checklists | ~1053 files, ~780 `*-plan.md` | 134 |
| Specs / design | 4 design | 230 specs, 7 design | 150 design (HTML mockups, prompts) |
| Research | 16 research + 4 summaries | 86 | 57 |
| Reports / status | ~16 status, 2 reviews | 174 (status, summary, progress, fix, ...) | 3 |
| Reference | 66 | 60 | 114 (mostly a user guide) |
| Roadmap | `docs/roadmap/feature-tracker.md` (~93 rows, icons ✅ ⚠️ ❌ ⛔ 🚧) | none | Now/Next/Later on the product web page |
| Other | none | `Bugs/`: 40 screenshots only, cited by plans, never by TODO. `arcsem.db` is an empty code-search index, not a tracker. | none |

### Item type mix in open TODO items (estimated)

| Type | swarog | ArcGame | UnrealPluginDev |
|---|---|---|---|
| feature | ~7% | ~30% | ~13% |
| bug | ~10% | ~12% | ~10% |
| limit | ~15% | ~25% | ~24% |
| perf | ~4% | ~7% | ~12% |
| test-gap | ~34% | ~5% | ~4% |
| debt | ~21% | ~8% | ~19% |
| security | ~2% | <1% | <1% |
| investigation (unconfirmed lead) | ~1% | ~10% | ~7% |
| owner check (manual verification) | <1% | ~2% | ~10% |
| pending decision | in prose | in prose | ~4% |
| other proposals | parity-gap ~5% (admin mockup vs portal) | data/content (recipes, metals), chore (repo split) | chore (release, site, Fab) |

Swarog is dominated by test-gap and debt, which matches the proof-heavy review process here.
ArcGame is dominated by feature and limit. UnrealPluginDev is dominated by limit, debt and perf.
The same core types appear in all three. The default list therefore needs no per-project
types, only a per-project area registry.

### Shared format, drift on top of it

All three projects use the same TODO skeleton: open + done pairs, `In progress`,
`Owner checks`, `Open`, `### Known limits (<plan-slug> step N)`, a last `### Deferred`, and
`Notes` with `### Not doing`. Done items are `(date, ref)`. The drift sits on top of it.

- **Ad-hoc subsections.** ArcGame has about 108 distinct `###` headings that the format
  doc does not allow, UnrealPluginDev about 70, and swarog a few extra `##` sections in
  `admin-second-pass.md`. Examples: `Waiting on design`, `Nice to have`,
  `Performance options`, `Cleanup (one batch plan)`, `Tests (only on owner request)`,
  per-garment and per-run headings. A section is used as a stand-in for a field: type,
  area, state or priority.
- **Synonyms for postponed work:** Deferred, later, Nice to have, Waiting on design,
  Parked, Odłogiem, Follow-ups, Open after Step N, Not in this plan.
- **Synonyms for known limits:** Known limits, Known gaps, Functional gaps, Leftovers,
  Version 1 known gaps, Luki spoza Decimy, unverified, not exercised.
- **Pending owner action** goes under Owner checks, Owner check N, end checks,
  Owner to decide, Owner call, Open questions and Owner decisions.
- **Weak proof.** In swarog one weakness has many phrasings: "proves little", "loosely
  pinned", "cannot fail on its own", "never seen red".
- **Plan `Status:` lines** take a dozen free-text variants: draft, proposed, approved
  (owner, date), shelved, waiting for approval, done, and the Polish `zatwierdzony`. Only
  `done` and `waiting for approval` are in the rule.
- **Language.** English and Polish are mixed in headings: `Weryfikacja`/`Verification`,
  `Kroki`/`Steps`, `Do sprawdzenia`, `Do rozstrzygnięcia`.
- **Item shape.** Titles became full sentences. Some items are run logs rather than
  tasks: `arc-outfit-fitter.md:119` is about 80 lines of run history.
- **Done refs.** The rule allows exactly one ref. In UnrealPluginDev about 25 refs are
  something else: several shas, "this commit", "phases 1-4", quoted owner phrases.

### Axes that exist only in prose

- **Priority.** No project has a field for it. The signals are `(low priority)` remarks,
  `Deferred` and `Nice to have` headings, the words "blocker" and "non-blocking", and owner
  quotes.
- **State beyond the section.** Blocked and waiting states are free text: 127 hits in
  ArcGame. `In progress` is nearly empty everywhere: 1 item in swarog, 8 in ArcGame, 0 in
  `arc-rml-ui.md`. The real states are open, deferred, waiting for the owner, and blocked
  by a design decision.
- **Owner decisions.** About 172 "owner" mentions in swarog, 443 in ArcGame (171 of them
  date-qualified) and about 154 in `arc-rml-ui.md` alone. Their forms vary:
  `(owner, 2026-11-19)`, `owner decision 11 (2026-11-26)`, quoted Polish text, and
  `D-NN` decision numbers (73 in ArcGame).
- **Origin.** Only `Known limits (<plan-slug> step N)` carries it in structure, and that
  heading holds about 70% of swarog's open items. Everything else is `Source:` prose
  (about 140 in swarog), "found in ..." or "review of <sha>".
- **IDs.** About 22% of swarog items carry a per-topic ID (`ADMIN2-02`). ArcGame and
  UnrealPluginDev have essentially none. Items are identified by title, and a 2026-12-06
  UnrealPluginDev audit report cites TODO items by file line number.
- **Evidence strength** appears only as text: `(Grep, lower bound)`, `@ <sha>`, "Unverified".

### Links

- Item to code: `path:line` in prose. There are about 150 in `arc-rml-ui.md` and 306 in
  ArcGame, and they rot as code moves. Swarog sometimes pins them `@ <sha>`.
- Item to commit: bare shas in prose and in done refs.
- Item to plan: the `Known limits` heading slug, which needs a filename glob to resolve,
  or a `docs/plans/...` path.
- Item to item: an ID in prose ("Same root as NOTIFICATIONS-01"), a title, or a line
  number. No link syntax exists.
- Plans, research and reports to items: they name a TODO *file* (about 189 mentions in
  swarog) and never an item. Reports link their plan and hold step → sha tables.
- Evidence files: ArcGame `Bugs/*.png` are cited by name from about 10 plans and from no
  TODO item.

## Conclusions

1. **Three of the recurring "other" categories are states, not types.** Owner check,
   pending decision and unconfirmed investigation appear in all three projects. They say
   who acts next, not what the item is. Modelled as state or flag, they keep the type
   list at about eight values.
2. **Owner decisions are a first-class record.** They number in the hundreds per
   project. Each needs who, when, what, an optional verbatim quote, and the item or plan it
   decides. Today's "Deferred" is a priority plus a decision record.
3. **Origin is a field, not a section.** The `Known limits` heading is the only
   structured link today and is misused as a category.
4. **Stable item IDs, and code links pinned to a revision** (`path@rev`), replace
   `path:line` and line-number citations.
5. **Logs belong in an item's timeline or comments,** not in its body.
6. **Sections stand in for fields.** Every ad-hoc `###` heading is a missing field
   (type, area, state or priority). Closed fields with a portal-edited registry remove the
   reason to invent them.
7. **The default can mirror the existing skeleton.** All three projects already share it,
   so migration is a mapping, not a redesign.

## Recommendation (mine): the shipped default

These are operator-editable lists. Each value carries a one-line definition and, where it
matters, a decision rule. Agents read them through the API before classifying.

| Field | Default values | Notes |
|---|---|---|
| type | `feature`, `bug`, `limit`, `perf`, `test-gap`, `debt`, `chore`, `content` | `content`: game data and authoring (ArcGame recipes, metals). `chore`: release, site, store page, repository housekeeping. |
| flags | `security`, `unconfirmed` | `security` cuts across types. `unconfirmed` replaces "investigation". |
| state | `open`, `in-progress`, `needs-decision`, `needs-check`, `blocked`, `done`, `obsolete` | `needs-check` is manual verification by the owner. `obsolete` covers the audit outcomes "Obsolete" and "won't do". |
| priority | `now`, `next`, `later` | `later` plus a decision record replaces `Deferred`. |
| area | per-project registry, seeded from the TODO topic names | |
| origin | kind (`plan-step`, `review`, `run`, `owner`, `audit`) plus a ref | |
| doc kind | `plan`, `research`, `design`, `report`, `reference` | `design` takes in specs, design docs and mockup briefs. `report` takes in status, summary, progress and fix docs. |
| link kind | `implements`, `originates-from`, `blocks`, `duplicates`, `relates`, `evidence` | `evidence` points at code@rev, a commit, a run, or an attachment such as a screenshot. |
| decision | who, date, text, optional quote, target item or plan | |

**Decision rules for the default.** The same contested cases appear in all three projects.

- **bug:** the code contradicts its contract, documentation or intent: a wrong result, a
  wrong status, or orphaned data. Silent loss or misreporting of data is always a bug, even
  when a cap causes it.
- **limit:** the behaviour is as designed and visible (an error, a `truncated` flag, a log),
  and changing it needs a design decision.
- **feature:** the capability does not exist at all.
- **perf:** the result is correct but too costly. The item should carry a measurement or a
  run as evidence.
- **test-gap:** production behaviour is presumed right, but no test would fail if it broke.
- **debt:** no user-visible effect. Duplication, wording, stale docs and hand-kept lists.
- Pick one type and put the second aspect in a link or a flag. For example, a perf item
  whose fix is a refactor stays `perf`.

## Open questions (for the plan)

- One module or two: issues + milestones with the roadmap as a view, or a separate roadmap?
- Template vs project vocabularies: does a project copy the default or inherit it with
  overrides?
- Merge and rename of vocabulary values in the portal, with remapping of existing items.
  This is how drift gets cleaned up.
- Duplicate detection on create (similar titles), and search shape: full text plus filters
  plus compact output.
- Migration path for the existing markdown in the three projects, and what stays in git.
  Reference docs are tied to a code revision.
- Where it runs for projects not hosted on Lore. Swarog itself is on git.

## Not checked

- No item body was read for most items. The type shares are estimates.
- The plans, research and reports of ArcGame and UnrealPluginDev were sampled through their
  headers only.
- `Last updated:` freshness was not checked file by file.
- Prior art (GitHub Issues, Linear, Jira, git-bug, Fossil tickets, Beads) was not
  researched. Beads is named from memory and must be verified.
- The possible duplicate research files under `docs/research/` and `docs/reviews/` in
  swarog, which the swarog survey flagged, were not checked.
