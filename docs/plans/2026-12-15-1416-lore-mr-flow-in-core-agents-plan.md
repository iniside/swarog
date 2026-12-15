# Lore merge requests run by the existing agents, end to end

Status: done
Version: 2

## Context

Dogfooding review of the session that ran `docs/plans/2026-12-15-1040-tracker-repo-project-plan.md` through LoreHub
merge requests (transcript f80029a2, 2026-12-15 07:20-13:52). Owner, 2026-12-15:

- "zrobiles dwwoch nowwych agentow.. a ja myslalem, ze po prostu zaktualizujesz tych ktorzy juz sa." The
  `lore-implementer` and `lore-reviewer` agents go; the existing agents learn the Lore merge request flow.
- "zalozenie bylo takie, ze implementer sam zrobi commit na koniec ... specjalny agent tylko do commitu mija sie z
  celem, bo nie wiadomo jaki model faktycznie zrobil implementacje." The implementer that wrote the change takes it
  through review, merges it and makes the git copy itself.
- "myslalem, ze tracker zamyka automatycznie." The item closes on merge through the existing closing keywords.
- "git zasadniczo nieczego nie kopiuje ... wystarczy zrobic osobny commit do git z tym samym opisem, bez zadnych
  specjalnych wwyjasnien." The git copy is a separate git commit with the same message.
- Also agreed: `tracker` gets per-command help; `mr create` takes branch names; the reviewer runs the step's tests
  before approving; no "zaczynaj" prompts between the steps of an approved plan.

Excluded: other CLI gaps from the review (thread replies, comment ids in plain `mr show`, content in `branch diff`,
resolving threads on a merged request SWG-14, model on reviews SWG-12, 72-char title clipping); they stay as SWG
items or get filed. No server or schema change.

### What exists (research 2026-12-15)

- **Agents.** `.claude/agents/lore-implementer.md` (83 lines) and `lore-reviewer.md` (51 lines) hold the Lore flow
  and its swarog notes (profiles, working copy = repo root, reviewer clones `G:/References/swarog-review` and
  `swarog-review-base`, comments only in `--json mr show`). They lack the quality rules of `core-implementer.md`
  / `core-reviewer.md` (code-navigation, Leftovers, revert-test bar, taxonomy, binary verdict). lore-implementer
  stops after each push (lines 77-78) and the main session runs the reviewer and resumes it; in practice the main
  session also dispatched a separate merge agent per request. References: `.agents/shared/core-rules.md:83,86`,
  `docs/reference/tracker-cli.md:246` (Agent roles), `docs/roadmap/feature-tracker.md:157`,
  `.agents/shared/plan-tags.toml:3`, `.agents/skills/lore-commit/SKILL.md:34-43`, plan step tags and content
  in `docs/plans/`, test fixtures in `tools/tracker-cli/src/mr_tests.rs:536-777` (an agent name as data, stays);
  none in hooks or settings. `rg` skips `.agents/` and `.claude/` without `--hidden`.
- **Review rule.** `.agents/shared/planning-dispatch.md:49-51` has the main session dispatch `core-reviewer`
  after each task commit; `:64-66` allows one review round (a second only for `core/`, split/edge wiring or verify
  gates); `:68-73` sends a structural finding to the owner.
- **Dispatch.** `core-implementer`, `docs-writer` and `test-author` have the Agent tool; `mockup-implementer`
  does not. `core-reviewer` never spawns. `.agents/skills/implementation-dispatch/SKILL.md:103-106` still says
  "until F1.6 the swarog repo is git only ... the step task is closed by hand" (stale). Nothing there says to go on
  between approved steps without asking.
- **Review reminder.** `.claude/hooks/post_commit_review_reminder.py` asks for a `core-reviewer` after every
  non-prose git commit; tests in `.claude/hooks/tests/test_hooks.py`. A `Task:` trailer does not mark a Lore merge:
  main-session commits carry one too (`69f41087`, `implementation-dispatch/SKILL.md:103-105`,
  `lore-commit/SKILL.md:40-41`). The merge revision's message is `Merge <source>: <title>`, the description, then a
  `Task:`/`Agent:`/`Model:` paragraph (`mr.rs` `merge_message`); `commit_format.py:20,37,107` exempts a
  `Merge ` subject from the format check. The context guard blocks `Agent` calls past 180k
  (`context_budget_guard.py:9,33`). The installed `tracker` is a copy in `~/bin`, not `target/`.
- **Close on merge.** `modules/tracker/src/review_links.rs:66-86` scans the merge request title and description on
  merge; `commit_links.rs:44` keywords `fix(es|ed)`, `close(s|d)`, `resolve(s|d)`; `commit_links.rs:124-145`
  needs WRITE for the merger, which the `implementer` account has on SWG; `close_schema.rs:32-60` skips an item
  already done, so the push-path scan (`commit_links.rs:58-75`) closing it a second time is harmless. `Task:` never
  closes. No test merges as an agent account (fixtures ALICE/BOB); Step 3 checks it live.
- **CLI.** One `USAGE` const (`tools/tracker-cli/src/main.rs:~58-150`); `main.rs:175` knows only `[]|["help"]`;
  `args.rs:64` rejects `--help` as an unknown flag. `mr create` passes `--source`/`--target` through
  (`mr.rs:323-338`, no `Runner` passed in); `LoreSteps::info` (`mr.rs:571-610`) runs `lore branch info` but parses only
  `Branch` and `Latest:`; the output also has an `ID: <32 hex>` line (checked on `main`), so the ID parser is new. `mr merge` requires `--task --agent --model` (`mr.rs:499-502`,
  `lore::signing_flags` `lore.rs:212`); `sign()` already falls back to the caller's claim for the task through
  myClaims (`lore.rs:248-258`). The claim stores `claim_model` (`item_schema.rs:58`), and `tracker --json show`
  returns it. `docs/reference/tracker-cli.md:~213` says "no claim fallback" for `mr merge`.

### Decisions (approved with this plan)

1. **The main session runs the review between two implementer turns.** The implementer makes the change, pushes,
   runs `mr create` and ends its turn with a report (request id, source head, tests run, deviations). The main session
   writes the reviewer's brief from the plan and the step text (never from the implementer's summary) and dispatches
   one fresh `core-reviewer` (model >= the implementer's tier). It then resumes the same implementer with the verdict
   (SendMessage, while its context is under 100k); above that, a fresh agent of the same lane and model takes over, so
   the merge is still signed with the implementing model (decision 7). The implementer fixes or merges; no separate
   merge agent. Rounds follow `planning-dispatch.md`: one review round; after its fixes a fresh reviewer checks only
   that punch list at the new head (a verification, not a new hunt); still red, or any structural finding, and the
   main session stops before the merge and takes the finding to the owner. Implementers never spawn the reviewer.
2. **The Lore review is the core-review.** The reviewer works under `--profile reviewer`, reads code in its clones,
   records findings with `mr comment` and the verdict with `mr approve`/`mr request-changes`, and returns the same
   binary verdict and punch list as today.
3. **The reviewer runs the step's tests in `G:/Projects/swarog`.** The implementer is blocked in the Agent call, so
   the working copy sits at the source head; the reviewer first checks with `lore status --scan` (read-only) that the
   copy is on the source branch at the head `mr show` prints with no modified files, and runs the `safe-verification`
   check for live cargo/rustc; either failing, it reports "not tested" instead of building. No second target directory, no rebuild in the clone.
4. **Git copy by the implementer.** After `mr merge`, the implementer git-commits exactly the merged paths with the
   merge revision's message verbatim (subject `Merge <source>: <title>`, the description, the trailer paragraph),
   adding the `Co-Authored-By` line inside that same trailer paragraph. The request title therefore follows the commit
   subject format (`type(scope): summary (<plan-slug> step <id>)`), since the `Merge ` subject skips the hook's check.
   No `lore-commit` copy for it (Lore already has it). The main session does no git, Lore or tracker bookkeeping.
5. **Close by keyword.** The merge request description carries `Closes SWG-<n>`; nobody runs `tracker state`.
6. **Hook.** `post_commit_review_reminder.py` stays silent on a git copy of a Lore merge: subject `Merge <source>: `
   and a last paragraph holding `Task:`, `Agent:` and `Model:` lines. That change was reviewed in its merge
   request. Every other git commit (also main-session ones with a hand-written `Task:`) keeps the reminder and the
   `lore-commit` copy.
7. **Model from the claim.** `mr merge` without `--model` signs with the model of the caller's claim on the task;
   no claim with a model is an error. `--agent` stays required.
8. **Every implementer step of a synced plan goes through the Lore flow**; `main` and inline work stay
   git-first plus a plain Lore commit. Exception: Steps 1a, 1b and 2 of this plan, which land the flow itself. Approved plan steps run one after another without asking the owner; the main
   session stops only for a decision, a structural finding, a red result it cannot fix in the step, or a hand-off.

## Steps

### Step 1a (SWG-28): Lore flow skill and the agents that use it [docs-writer, opus, medium]

(a) New skill `.agents/skills/lore-merge-request/SKILL.md` plus its `.claude/skills/lore-merge-request/SKILL.md`
pointer (same form as `research-plan-present`): an **Implementer** part (claim with `--model`, branch `swg-<n>`,
`status --scan` before the first change, exact-path staging, signed branch commits, push, `mr create` with
`Closes SWG-<n>` in the description and a title in commit-subject format, the end-of-turn report of decision 1,
the resumed turn (fix round with `Kind: review-fix` and a new report, or merge), the `--override` rule, `mr merge`, the
refused-push recovery, the git copy of decision 4 with the command that prints the merge revision's message, verified
against `lore --help` in this step, and a fresh agent taking over an open request), a **Reviewer** part (clones,
`--repository` on every Lore call, `--json mr show` for comment ids, tests per decision 3, comments and verdict at
the head, the binary verdict and punch list in its report) and a **Main session** part (the reviewer brief from the
plan, resume or fresh same-lane takeover, stop on structural findings), carrying over every swarog note of the two agent files that
is still true. Edit `.claude/agents/core-implementer.md`, `docs-writer.md`, `test-author.md`,
`mockup-implementer.md` (one line: a brief naming a task key `SWG-<n>` means the Lore flow, read the skill;
no tool list changes) and `core-reviewer.md` (Lore mode when the brief names a merge
request; never-spawn stays). Delete `.claude/agents/lore-implementer.md` and `lore-reviewer.md`. (b) Steps 3-4b run
under this flow. (c) The flags are documented as they are today (`--model` required, branch ids); Steps 4a-4b update
them. Main session commit (git, then a plain Lore commit per `lore-commit`).

### Step 1b (SWG-29): rules, docs and plans point at the new flow [docs-writer, sonnet, medium]

(a) `.agents/shared/core-rules.md` **Lore commits** (lines 81-87: decisions 4, 6, 8; drop the agent names),
`.agents/shared/planning-dispatch.md` (49-51 and 64-73: in the Lore flow the reviewer runs on the merge
request before the merge, not on a git commit; rounds and structural findings per decision 1), `.agents/skills/lore-commit/SKILL.md` (main-session copies only; the agent
git copy is decision 4), `.agents/skills/implementation-dispatch/SKILL.md` (replace 103-106 with a pointer to the
skill; add decision 8's rule on running approved steps without asking), `.agents/shared/plan-tags.toml` (drop
`lore-implementer`, `lore-reviewer`), `docs/reference/tracker-cli.md` Agent roles (~246),
`docs/roadmap/feature-tracker.md:157`, and the lane tags of plans under `docs/plans/` not `Status: done`. In
`docs/plans/2026-12-13-1245-tracker-f1-16-swarog-in-lore-plan.md` mark decision 4 answered (plain Lore commits, no
trailer, owner 2026-12-15) and set `Status: done`. (b) Completes Step 1a. (c) Check:
`rg --hidden -n "lore-(implementer|reviewer)" -g '!target'` finds only `tools/tracker-cli/src/mr_tests.rs` fixtures,
`docs/plans/` text that describes history (`2026-12-13-1216-tracker-f1-8-agent-workflow-plan.md`,
`2026-12-14-0918-lore-to-lorehub-rename-plan.md`, done plans) and this plan. Main session commit plus plain Lore commit.

### Step 2 (SWG-30): review reminder skips Lore-reviewed commits [core-implementer, sonnet, medium]

(a) `.claude/hooks/post_commit_review_reminder.py`, `.claude/hooks/tests/test_hooks.py`. (b) Decision 6. (c) Read
the commit message (`git log -1 --format=%B <sha>`); a `Merge <source>: ` subject together with a last paragraph
holding `Task:`, `Agent:` and `Model:` lines (`Co-Authored-By` may sit in it) silences the reminder; any git error
keeps today's behaviour (remind). Tests: such a copy is silent; a main-session commit with a hand-written `Task:`
still reminds; a `Merge ` subject without the trailer paragraph still reminds. Run
`python -m pytest .claude/hooks/tests/test_hooks.py`. Main session commit plus plain Lore commit.

### Step 3 (SWG-31): per-command help in tracker [core-implementer, opus, medium]

(a) `tools/tracker-cli/src/main.rs`, `args.rs`, their tests. (b) First step under the new flow: its merge also
checks live that `Closes SWG-<n>` closes the item when the `implementer` account merges (decision 5); if it does not,
make the git copy anyway, then stop and report, no workaround. (c) `tracker help <words...>` and `tracker <words...> --help|-h` print the USAGE
lines whose command starts with those words, with their continuation lines, and exit 0; `--help` after a `--`
(the `lore` passthrough) is passed on unchanged; words that match no command print "no command <words>" and the
command list, exit 2. One USAGE text stays the source; no second copy per command. Tests: a prefix with several
commands (`mr`), one exact command with a continuation line (`mr create`), `--help` after `--`, no match. Run
`cargo test -p tracker-cli`.

### Step 4a (SWG-32): mr create takes branch names [core-implementer, opus, medium]

(a) `tools/tracker-cli/src/mr.rs`, `mr_tests.rs`, `docs/reference/tracker-cli.md`,
`.agents/skills/lore-merge-request/SKILL.md`. (c) A `--source`/`--target` value that is not 32 lowercase hex is
resolved with `lore branch info <name>` through the `Runner` (`mr::create` gets one passed in) and a new `ID:`
parser next to `LoreSteps::info`; an unknown branch is an error naming it. A name is resolved only when the working
copy's repository is the request's repository; otherwise the error asks for ids. Update the USAGE text, the
`mr create` line in `tracker-cli.md` and the skill's example. Tests: name and id on both flags, unknown name,
repository mismatch. Run `cargo test -p tracker-cli`.

### Step 4b (SWG-33): mr merge takes the claim's model [core-implementer, opus, medium]

(a) `tools/tracker-cli/src/mr.rs`, `lore.rs`, `mr_tests.rs`, `lore_tests.rs`, `docs/reference/tracker-cli.md`,
`.agents/skills/lore-merge-request/SKILL.md`. (b) Decision 7. (c) `--model` becomes optional; absent, the model
comes from the caller's own claim on `--task` (reuse the myClaims lookup of `lore.rs:248-258`; if its entries carry
no model, read `claim_model` with getItem and require the claim to be the caller's), else "task <key> has no claim
model; pass --model". Update `tracker-cli.md` (~213 "no claim fallback", the `mr merge` line), the USAGE text and the
skill. Tests: with flag, with claim model, claim without model, claim held by someone else. Run
`cargo test -p tracker-cli`. After the git copy, the implementer replaces the installed `tracker` in `~/bin` with
the build from this step (`cargo build -p tracker-cli`, copy `target/debug/tracker.exe`), so 4a and 4b take effect.

### Step 5 (SWG-34): final check [main, inherit, medium]

`git log`, `tracker show` and `mr show` for Steps 3-4b: each step is one git commit carrying the Lore merge message and
`Task:`, the item is `done` without `tracker state`, the merge revision's `Model:` is the implementer's model, and
no main-session bookkeeping commit exists, the post-commit reminder stayed silent on those copies, and each
request has an approval at its merged head or an override with its reason. Set `Status: done`, `tracker doc sync`, commit.

## Outcome (Step 5, 2026-12-15)

- Steps 3, 4a and 4b each landed as one Lore merge (revisions 4303, 4308, 4311; requests !11, !12, !13) and one
  git copy (b7af70f8, 54f22283, 9a8233fd) carrying the merge message, `Task:`, `Agent: core-implementer` and
  `Model: claude-opus-5-5`. SWG-31..33 closed by `Closes SWG-<n>` with no `tracker state`, about 15 s after the
  merge (closing is asynchronous). Each request has an approval at its merged head, no override. The post-commit
  reminder stayed silent on all three copies.
- Step 4a: another session committed to Lore while the working copy was on `swg-32` (revision 4304) and made two
  git-only commits (f531ed16, bf036b38) whose files then blocked `mr merge`'s switch to `main`. With the owner's
  go the operator edited the auto-opened draft !12 in the portal, copied the two commits to `swg-32` (4306, 4307),
  and the merge carried all three into `main`. `lore-commit` now stops when the working copy is off `main`
  (f937d3fe).
- Two implementers passed 100k before their merge, so a fresh core-implementer on the same model took over and
  merged (decision 1); a takeover brief must start with `Do Step <id>` for the dispatch hook.
- The installed `~/bin/tracker` is a script that runs `target/debug/tracker.exe`, not a copy: a
  `cargo build -p tracker-cli` installs it ("What exists" above was wrong).

