# Planning And Dispatch

The whole process: plan, owner approves, implement through LoreHub merge
requests, one review per merge request, done.

## Plan Writing Workflow

Non-trivial work gets a short plan first (`research-plan-present` skill): goal,
decisions, invariants, steps. Nothing is edited before the owner approves it.
Keep the owner's requested shape and exclusions; an unrequested mechanism needs
a stated requirement or a question. No plan for a small fix, a rename, docs or
config: do it.

A plan states decisions, invariants and the tests that pin them, not field
names, SQL or wiring. An invariant guarding a write is enforced in the
transaction of the module that performs the write, never by a lock in a calling
module around a remote call.

Plan file commands and format: `docs/reference/tracker-cli.md` **Plan files**.

## Implementation Mode

- **A step is one merge request**: a coherent piece one reviewer can read in one
  go, usually 200-600 changed lines with its tests. The plan makes that cut: a
  piece that will clearly run past it is two steps in the plan, not a split left
  to the implementer.
  Contract, code, tests and docs of the piece go together in it.
- **Sonnet at `medium` is the default implementer.** Opus implements migrations,
  concurrency, security, new contracts and cross-module seams. When Sonnet fails
  a review on the substance, Opus takes the step over; no repeated fix rounds.
- **A fresh agent per step.** Resume the same one (SendMessage) only for its
  review fixes and its `step finish`. An agent carried over several steps drags its
  whole context through every call and pays for it again after each review pause.
  What the next step needs to know goes into its brief in a few lines.
- The main session may implement anything itself when that is simpler than
  briefing an agent.
- A brief names the task key (or the goal), what the step text does not say, and
  how to verify. Every Agent call passes an explicit `model`.
- Approved steps run one after another without asking. Stop for an owner
  decision, a structural finding, or a red result the step cannot fix.

## Adversarial Diff Review

Method: the `diff-review` skill.

- One fresh `core-reviewer` (Opus) per merge request, before the merge, briefed
  from the plan and never from the implementer's report. LoreHub requires that
  approval; `--override` is not a way around it.
- After fixes, the same reviewer or a fresh one checks only its punch list at the
  new head. Still red: take it to the owner.
- Main-session commits outside a merge request get a review only when they touch
  contracts, migrations, concurrency, security or a verify gate. Prose never does.
- A plan gets a `core-reviewer` pass before approval only when it adds a module, a
  contract or a migration, or when the owner asks.
- `proof-auditor` only when a verify gate or golden is itself what changed.
- Findings are `local` (this diff) or `structural` (wrong layer, flawed plan,
  second source of truth). A structural one goes to the owner with a proposed fix
  for the cause; it is not patched beside.

## Fix the Authority, Not the Symptom

The implementation twin of adversarial review. A patch that corrects the
outcome while the flawed authority survives is banned.

1. **Locate the authority first.** Before writing a fix, name the single
   place that *decides* the behaviour (the config parser, the contract type,
   the one enum, the one SQL statement). The fix goes THERE; a test-side
   workaround is not offered as an alternative.
2. **No hack-on-hack.** If a fix would add a second special case beside an
   earlier fix (another env fallback, another `if`, another wrapper around a
   wrapper), STOP: the authority itself is wrong — replace it. Preserve the
   good invariant from the earlier fix; do not revert-and-redo.
3. **Minimal sufficient closure.** State (in one sentence) what concrete
   defect this change closes and what the *minimal* closure is. Below that
   line is under-fixing; above it is gold-plating. Both directions burned
   this repo.
4. **Semantic changes are recorded, never smuggled.** Reversing a documented
   decision, changing a metric's semantics, or deviating from an approved
   plan gets named in the commit message AND an errata note in the
   plan/reference doc — in the same rollout, not "later".
5. **Prove the failing branch.** Every fix ships with a test that executes
   the branch that used to be wrong (not a test that merely exists near it),
   on the topology that's actually at risk (split, not just monolith). A
   negative path proven by construction beats one asserted by absence of
   errors.
6. **Sweep for siblings before leaving.** While the defect class is loaded
   in context, search for its siblings (same pattern, other call sites, the
   adjacent lifecycle owner) and either fix them in the same rollout or
   list them under **Leftovers for owner**.

## Verification Scope

- **While working, run only the tests of the code being changed** (a test name or
  module filter). The whole crate runs once, right before `step submit`, and once
  after review fixes that change code.
- **Reviewers do not repeat the implementer's test run.** They read the code and the
  reported result, and run a named test only to settle a concrete doubt.
- Size verification to what the step must prove: state it in one line and run
  the smallest check that proves it. A step that only adapts callers is
  verified by a build; crate-level tests per step while a feature is
  half-built; full suites and gates wait until the functionality exists. A plan
  whose test step already ran splitproof gets no second splitproof or
  workspace suite at plan end unless the owner asks.
- A change to a contract (`api/*`), a control-plane provider/admin writer or
  the conformance policy also runs `conformancecheck` and `archcheck`.
- Reviewers report behaviour-breaking defects; test-hardening and edge notes go
  to the owner as leftovers, not into another fix round.
- A failed live acceptance run stops the work: capture logs, isolate the cause
  if needed, report symptom, root cause and options, and wait for the owner. No
  fix-and-retry loop; the fix goes through the normal lane afterwards.

## Refactor Safety

- Verify dependency and wiring changes through the canonical runner:
  `cargo run -p verifyctl -- --fast`. Do not trust a grep saying "no
  consumers found"; make the Rust compiler and architecture checkers prove
  it. Follow the `safe-verification` skill first — one rollout at a time on
  the shared Postgres.
- Cargo rejects crate cycles, but not every forbidden acyclic edge. A direct
  module-to-module implementation dependency may compile, so the `archcheck`
  and fortress stages remain mandatory. Resolve cross-domain work through
  the durable bus (async) or a provider contract trait resolved from the
  registry (sync), never by importing the other module's implementation
  crate.
- Delete through dying chains. If a file depends on a dying type, ask
  whether the consumer is still meaningful instead of shimming it around the
  dead API.
