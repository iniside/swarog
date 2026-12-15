# Memory Index

## Process / discipline / behavior
- [Tests cover every touched crate](check-tests-cover-every-touched-crate.md) — match test runs to git show --stat (api/* too) before review; retry choices checked in the brief
- [No per-step golden bless](no-per-step-golden-bless.md) — feature plans: per-step cargo test only; goldens + verifyctl once at the end
- [Plan steps fit one agent](plan-steps-fit-one-agent.md) — steps overflowed in F1.2; cap a step at ~one op/mechanism, split big ones before dispatch
- [Red between plan steps is OK](red-between-plan-steps-ok.md) — gates may be red mid-plan; green only at the plan's end
- [Splitproof only after code is final](splitproof-only-after-code-is-final.md) — finish and review code steps before any splitproof run
- [Verify repo state before resuming](verify-repo-state-before-resuming.md) — git log before acting after a gap
- [LinkedIn posts: edit facts, not style](linkedin-posts-edit-facts-not-style.md) — fact-check the owner's draft, minimal swaps
- [Portal: non-portal findings → todo](portal-scope-non-portal-findings-to-todo.md) — during portal work, non-portal findings: report + write todo; max 2 review rounds per sub-step
- [Reference checkouts location](reference-checkouts-location.md) — external sources (Lore etc.) in G:\References\<project>, not G:\tmp/scratchpads
- [Team = solo + agents](team-is-solo-plus-agents-forever.md) — scaling means more agents; speak as we/our
- [Update artifacts with mockups](update-artifacts-with-mockups.md) — any UILayout mockup edit → republish its claude-artifacts copy (Lore Portal mockups / Admin portal)
- [Plans update mockups](plans-update-mockups.md) — user-visible backend plans add/update UILayout/portal mockups; ugly is fine, owner restyles later
- [Small shared crates in shared/](small-shared-crates-in-shared.md) — never api/; Kind::Shared, rule 24
- [Out of scope by owner](owner-out-of-scope.md) — C# client, all of Weles, admindiff, admincheck: never plan, run or raise

## Project / architecture / decisions
- [Hetzner test host](hetzner-test-host.md) — ssh hetzner, profile-lorehub + portal, redeploy with host profile, what not to touch
- [Player→user rename now](decision-player-to-user-rename.md) — 2026-12-11: full scope, wipe OK, before tracker/sweep; player only for real game domain
- [Sweep before lore deploy](decision-sweep-before-lore-deploy.md) — 2026-12-13: tokio-postgres sweep before deploy; drop asyncevents for the events_scan change
- [Lore commits manual for now](lore-commits-manual-for-now.md) — 2026-12-15: F1.16 decision 4 deferred; lore stage/commit/push by hand, keep git-commit/git-date trailers
- [Live system, no wipe](live-system-no-wipe.md) — 2026-12-15: no DROP on the host, migrate data; plans and issues go into the live tracker
- [Local Postgres](reference_local_postgres.md) — role/db/DSN; tests use local PG, never Docker
