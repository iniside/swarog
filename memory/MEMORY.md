# Memory Index

## Process / discipline / behavior
- [Research before every step](research-before-every-step.md) — verify every assumption path:line before dispatch; brief names at-risk test boundaries
- [Splitproof only after code is final](splitproof-only-after-code-is-final.md) — finish and review code steps before any splitproof run
- [pgrep check must GATE](pgrep-check-must-gate-not-decorate.md) — check live cargo in its own call first; diff baselines after --bless
- [Always fix at the source](always-fix-at-the-source.md) — no test-side workarounds; leftovers fixed unless owner defers
- [Adversarial subagent review](adversarial-subagent-review.md) — subagent, adversarial vs diff and plan; structural → owner; no prose review
- [Live acceptance: report, don't fix](live-acceptance-report-dont-fix.md) — live-acceptance failure: stop, diagnose, report options; no fix loop
- [No inline ad-hoc fixes](no-inline-adhoc-fixes.md) — untagged work: ask for the lane before editing
- [Never git add -A with agents live](never-git-add-all-while-subagents-run.md) — stage by explicit path
- [Plan reviewer at session tier](plan-reviewer-must-be-session-tier.md) — reviewer tier >= author tier
- [Verify the at-risk path](verify-the-at-risk-path-not-the-safe-one.md) — prove the topology the change risks (split)
- [Scope claims to what was verified](scope-claims-to-what-was-verified.md) — no global claims from a narrow result
- [Verify repo state before resuming](verify-repo-state-before-resuming.md) — git log before acting after a gap
- [Prose about code is not evidence](prose-about-code-is-not-evidence.md) — comments/docs/memory are leads, not citations
- [A green signal that never ran the thing](a-green-signal-that-never-ran-the-thing.md) — check --tests and piped exit codes are not test runs
- [Config-as-code, anti-magic](config-as-code-anti-magic.md) — typed Rust config; strict data config only
- [Timing-sensitive tests doctrine](timing-sensitive-tests-doctrine.md) — never race a real clock in tests
- [LinkedIn posts: edit facts, not style](linkedin-posts-edit-facts-not-style.md) — fact-check his draft, minimal swaps
- [Small implementer tasks](split-implementer-tasks-small.md) — short briefs, steps cut into small tasks so no subagent runs out of context
- [Proportional verification and scope](proportional-verification-and-scope.md) — smallest check that proves the step; no extra rounds or side work
- [Report gaps, don't auto-todo](report-gaps-dont-auto-todo.md) — new gaps go to the owner as a decision list; todo only on owner say-so
- [Portal: non-portal findings → todo](portal-scope-non-portal-findings-to-todo.md) — during portal work, non-portal findings: report + write todo; max 2 review rounds per sub-step
- [Reference checkouts location](reference-checkouts-location.md) — external sources (Lore etc.) in G:\References\<project>, not G:\tmp/scratchpads
- [Team = solo + agents](team-is-solo-plus-agents-forever.md) — scaling means more agents; speak as we/our
- [Out of scope by owner](owner-out-of-scope.md) — C# client, Weles gates, admindiff, admincheck: never plan, run or raise

## Project / architecture / decisions
- [Hetzner test host](hetzner-test-host.md) — ssh hetzner, profile-lore + portal, redeploy with host profile, what not to touch
- [Don't descope transport](dont-descope-transport-for-simplicity.md) — port the full seam, no minimum-viable cuts
- [Migrate to tokio-postgres + function sweep](decision-migrate-to-tokio-postgres.md) — 2026-12-06: all modules sqlx→pgpipe with one-function-per-op, once per module; Windows ceiling ~8.5-10k accepted
- [Throughput target: one core](throughput-target-one-core.md) — 1-CPU loadgen ops/s: 4000 success, 8000 big, 10000 win; owner expects 10-20k natively w/o PG
- [Bench: loopback worker mode](bench-loopback-worker-mode.md) — netsh loopbackexecutionmode=worker on IPv4+IPv6 (PG is on ::1); inline is a Windows default problem
- [Profiling server CPU on Windows](profiling-server-cpu-on-windows.md) — xperf sampling, not the WPR CPU profile; butterfly TblSN for callers
- [Latest dependency versions](latest-dependency-versions.md) — standing rule: newest versions; upgrade ours, never two majors (axum 0.7→0.8 for Lore)
- [Postgres: latest version](postgres-latest-version.md) — newest stable PG major, migration cost irrelevant; tune config (io_uring) per loadgen run
- [Local Postgres](reference_local_postgres.md) — role/db/DSN; tests use local PG, never Docker
- [cargo fmt is NOT safe here](cargo-fmt-is-not-safe-here.md) — hand-format; tell every code-writing subagent
- [Plans: invariants, not prose code](plans-specify-invariants-not-prose-code.md) — specify decisions + invariants; one plan review
- [Invariant lives with the writer](invariant-lives-with-the-writer.md) — rule guarding a write goes in the writer's transaction; plan review checks no invariant spans two modules; small steps, decisions settled up front
- [demoseed is the one seeder](demoseed-is-the-one-seeder.md) — public-API seeding only, no per-module seeders
- [Lore integration decisions](lore-integration-decisions.md) — Tier 2, OIDC IdP, stock loreserver, in-repo portal, review in Swarog tables, RBAC = authz module; one JWT token mechanism, clients made in the portal; portal = GitHub-like repo management via lore ops (2026-12-08); October P1–P5 are research only; 12b decisions 2026-12-09; repo metadata lives in Swarog PG on the repository row (2026-12-10)
- [Lore admin access UX decisions](lore-admin-access-ux-decisions.md) — 2026-12-08: per-repo grants only, no global role, never type IDs; Add User / Add Repository flows
