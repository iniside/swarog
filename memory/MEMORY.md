# Memory Index

## Process / discipline / behavior
- [Tests cover every touched crate](check-tests-cover-every-touched-crate.md) — match test runs to git show --stat (api/* too) before review; retry choices checked in the brief
- [No per-step golden bless](no-per-step-golden-bless.md) — feature plans: per-step cargo test only; goldens + verifyctl once at the end
- [Red between plan steps is OK](red-between-plan-steps-ok.md) — gates may be red mid-plan; green only at the plan's end
- [Splitproof only after code is final](splitproof-only-after-code-is-final.md) — finish and review code steps before any splitproof run
- [Verify repo state before resuming](verify-repo-state-before-resuming.md) — git log before acting after a gap
- [LinkedIn posts: edit facts, not style](linkedin-posts-edit-facts-not-style.md) — fact-check the owner's draft, minimal swaps
- [Portal: non-portal findings → todo](portal-scope-non-portal-findings-to-todo.md) — during portal work, non-portal findings: report + write todo; max 2 review rounds per sub-step
- [Reference checkouts location](reference-checkouts-location.md) — external sources (Lore etc.) in G:\References\<project>, not G:\tmp/scratchpads
- [Team = solo + agents](team-is-solo-plus-agents-forever.md) — scaling means more agents; speak as we/our
- [Update artifacts with mockups](update-artifacts-with-mockups.md) — any UILayout mockup edit → republish its claude-artifacts copy (Lore Portal mockups / Admin portal)
- [Plans update mockups](plans-update-mockups.md) — user-visible backend plans add/update UILayout/portal mockups; ugly is fine, owner restyles later
- [Out of scope by owner](owner-out-of-scope.md) — C# client, all of Weles, admindiff, admincheck: never plan, run or raise

## Project / architecture / decisions
- [Portal acts as Lore client](decision-portal-acts-as-lore-client.md) — 2026-12-12: portal may lock/release and do other thin-client Lore ops with the user's token
- [Hetzner test host](hetzner-test-host.md) — ssh hetzner, profile-lore + portal, redeploy with host profile, what not to touch
- [Player→user rename now](decision-player-to-user-rename.md) — 2026-12-11: full scope, wipe OK, before tracker/sweep; player only for real game domain
- [Local Postgres](reference_local_postgres.md) — role/db/DSN; tests use local PG, never Docker
