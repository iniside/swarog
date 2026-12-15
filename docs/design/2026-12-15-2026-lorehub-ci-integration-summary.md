# LoreHub CI integration: notes so far

Date: 2026-12-15

Status: notes from a discussion with the owner so the topic is not lost. **Nothing is decided, planned or built.**
LoreHub has no CI integration today: no outbound webhooks, no build statuses, no `.github` or other CI config.

## What already exists to build on

- **Trigger source:** lorehub publishes durable `lorehub.branch_pushed` / `branch_created` events with the new head,
  the verified `pushed_by` and `on_default_branch` (`docs/reference/lorehub.md`, "The event bridge"). Events are
  state differences (A→B→C between two reads is one push), which suits CI: it builds the latest head.
- **Merge gate:** `review` computes `merge_blockers` / `merge_allowed` (`api/review/api/src/lib.rs`); a required
  check could become one more blocker. The gate is advisory (see Lore limits below).
- **Webhook pattern:** the store discussion already sketched an inbound webhook design: gateway passthrough, signature,
  inbox deduplicated by event id, sealed secrets
  (`docs/design/2026-12-12-1034-store-module-decisions-summary.md`).
- **Lore client in CI is technically possible:** Lore ships a Linux installer and non-interactive login
  (`lore auth login lore://<host> --token-type api-key --token …`, `LORE_TOKEN`, client credentials,
  `LORE_ACCESS_TOKEN`). Lore's own system design names CI attaching `build-id` / `build-status` to revision
  metadata as an intended use (`G:/References/lore/docs/explanation/system-design.md`, metadata section).

## Lore limits (not ours to solve)

1. **No server-side test merge.** A merge in Lore is made by a client and pushed; there is no equivalent of GitHub's
   `refs/pull/N/merge`. CI can build only the source head, or merge locally on the runner.
2. **No enforcement.** loreserver cannot refuse a push based on our decision, so required checks stay advisory like
   the rest of the review gate.

## Our real problems

1. **No outbound webhook mechanism at all.** Needed: per-repository subscriptions to events (push, branch, merge
   request, review), HMAC signature with a sealed per-repository secret, a durable delivery queue with retry and
   backoff (like review's merge-check queue), and a delivery log in the portal for debugging.
2. **SSRF.** Webhook URLs are entered by users and called by our server, which has internal listeners on the host
   (gateway on loopback, admin, Postgres). Private and loopback addresses must be refused, also after DNS resolution
   and on redirects.
3. **A plain webhook does not trigger GitHub or GitLab.** They need their own trigger APIs (`repository_dispatch` with
   a GitHub token, a GitLab pipeline trigger token). Options: per-provider adapters (we store third-party secrets),
   or a generic webhook plus a relay run by the user. Leaning: adapters for two providers plus the generic webhook.
4. **CI identity towards us.** A job must clone and report a status. Today there are only client credentials with a
   global role (a long-lived key to everything). Idea: mint a short-lived token per run, scoped to one repository
   (read plus status report), and pass it in the trigger payload, the same model as GitHub's `GITHUB_TOKEN`.
   Nothing long-lived of ours sits in the CI's secrets.
5. **Status API and semantics.** Status keyed by (repository, revision signature, context) with state and URL; a
   merge request shows the statuses of its current source head and a new push makes the old ones stale (like
   `reviewed_head`). Open: who may report (only the per-run token?), retention.
6. **Where the pipeline lives.** On GitHub/GitLab only a thin shim remains: install `lore`, log in with the per-run
   token, clone, run a script from the Lore checkout. Worth shipping as a ready template (reusable action, GitLab
   include).

## GitHub / GitLab vs Jenkins / TeamCity / Buildkite

- **GitHub Actions, GitLab CI:** Lore can never be their source, so this is a workaround. Their checkout, triggers
  and checks UI are unused; they only run the shim. Hosted runners are ephemeral with little disk, so they suit
  integration testing and small repositories, not full game builds.
- **Jenkins (SCM plugin), TeamCity (VCS plugin), Buildkite (`checkout` hook):** a real integration is possible, with
  persistent agents, which is what game studios use. Likely later.
- **Webhooks are needed either way.** Native plugins still need a push notification instead of polling (Jenkins
  `notifyCommit`-style endpoints, TeamCity commit hook notification, Buildkite's create-build API; recalled, not
  checked). Webhooks also serve non-CI uses: chat notifications, deploys, external trackers, studio scripts.

## Free CI for testing

Free tiers seen on 2026-12-15 (secondary sources, may change): GitHub Actions 2000 min/month for private
repositories, unlimited for public; GitLab.com ~400 compute min/month; Buildkite Free (5 users, 10 concurrent jobs,
~2000 hosted vCPU-min); CircleCI 30,000 credits/month. All but CircleCI also allow a free self-hosted runner. A real
Swarog `verifyctl` run would exhaust these quickly; integration tests need only a trivial pipeline.

## Possible order (not decided)

1. Webhooks as a general layer, independent of CI.
2. CI layer: per-run token, status API, statuses on the merge request.
3. Providers: GitHub Actions shim first as a free test bed, GitLab next, native Jenkins / TeamCity plugins later.
