# Memory Index

## Process / discipline / behavior
- [Tests cover every touched crate](check-tests-cover-every-touched-crate.md) — before review, tested crates = crates in the diff, api/* too
- [Heavy gates once, at the end](splitproof-only-after-code-is-final.md) — live test by the owner first, then goldens, verifyctl, splitproof; red mid-plan is fine
- [Verify repo state before resuming](verify-repo-state-before-resuming.md) — git log before acting after a gap
- [LinkedIn posts: edit facts, not style](linkedin-posts-edit-facts-not-style.md) — fact-check the owner's draft, minimal swaps
- [Reference checkouts location](reference-checkouts-location.md) — external sources (Lore etc.) in G:\References\<project>, not G:\tmp/scratchpads
- [Team = solo + agents](team-is-solo-plus-agents-forever.md) — scaling means more agents; speak as we/our
- [Update artifacts with mockups](update-artifacts-with-mockups.md) — any UILayout mockup edit → republish its claude-artifacts copy (Lore Portal mockups / Admin portal)
- [Plans update mockups](plans-update-mockups.md) — user-visible backend plans add/update UILayout/portal mockups; ugly is fine, owner restyles later
- [Out of scope by owner](owner-out-of-scope.md) — C# client, all of Weles, admindiff, admincheck: never plan, run or raise

## Project / architecture / decisions
- [Hetzner test host](hetzner-test-host.md) — ssh hetzner, profile-lorehub + portal, redeploy with host profile, what not to touch
- [Local Postgres](reference_local_postgres.md) — PG 19 service, psql path, bench settings; superuser pw: ask
