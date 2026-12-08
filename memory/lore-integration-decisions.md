---
name: lore-integration-decisions
description: "Owner decisions (2026-11-23) for Lore support — Swarog as OIDC IdP, Tier 2, stock loreserver, in-repo zero-sharing portal, review state in Swarog tables"
metadata:
  node_type: memory
  type: project
  originSessionId: 8214c2ca-dbe5-496f-9b45-71068b5bf051
  modified: 2026-12-08T10:20:44.537Z
---

Owner decisions for the Lore extension, 2026-11-23/24. October P1–P5 (docs/research/2026-10-22-1539-…) are RESEARCH, not decisions; the owner corrected this 2026-11-24 ("to nie byla decyzja tylko resreach"), so re-check them, don't cite them as closed:
- Lore server is never modified; track the latest stable tag (v0.14.0 at decision time). No Weles/installer integration: the operator installs loreserver, Swarog only knows its address.
- Auth is **Tier 2** (ResourceGrants, per-repo urc-{id} via token exchange). Swarog is a full OIDC provider + lore.user.v1 at user_url; no UrcAuthApi adapter.
- The portal (browse + review + comments + merge requests) lives in this repo as a separate zero-sharing project like weles; mockup brief in docs/design/2026-11-23-2205-lore-portal-mockup-brief-summary.md.
- Review/comment/MR state lives in Swarog module tables (not Lore revision metadata as the source of truth).
- RBAC is a separate module/service `authz` (2026-11-24). Modules own their action catalogs; authz owns roles (operator data) and grants (global + per resource) and answers actions(user, kind, resource); modules never see role names. The contract stays in api/authz; it moves to core/ only if core/admin operators adopt it. accounts (token exchange), lore and review consume authzapi. Service clients and PATs are authz principals too (no grants in accounts); modules grant creators via authzapi::grant_creator, which resolves an operator-configured creator role per kind (both 2026-11-24).
- Tokens (2026-11-26): one token mechanism, not two. Player access tokens move from opaque DB sessions to ES256 JWTs before A3 ("lepiej to zrobic teraz inaczej bedziemy mieli dwa systemy tokenow"), with refresh families kept in the DB and immediate revocation via an event. Every refresh family has a client. OIDC clients (Lore CLI = public, no secret; portal = confidential) are created in the admin portal with grant types, audience, root_domains and scopes, never hard-coded ("nie bedziemy robic hardcode"). A client limits what a program may ask for; user permissions come from authz. Sizing answers (2026-11-26, "ok mozesz zrobic zgodnie z rekomendacjami"): the gateway pulls revocations from a new accounts capability every 5 s and refuses tokens once its list is 60 s stale (works in both topologies; gateway-svc has no DB); the game is a portal-created client and login ops take a `client_id` (SDK regenerated); access JWTs live 15 min.
- Merge: 2026-11-23 the portal was review-only (merge from the Lore client). Replaced 2026-12-06 ("swietnie dopisz to do todo"): the portal gets Merge/Squash via a Swarog worker on Lore v0.15.0's public revision tree/graph APIs; order = bump to v0.15.0, feasibility research, plan (docs/todo/lore.md ### Portal merge). Lore has no shelve and won't (use a branch). The upstream Lore PR option stays deferred.

- Portal scope (2026-12-08, owner): the portal copies GitHub/GitLab behaviour, not browse+review only ("calosc ma kopiowac zachowanie github/gitlab"; the 2026-11-24 rule "portal never calls lore ops" was wrong). Repo management = new player #[http] ops in the `lore` module (option A, not authz, not a separate lore-web module): create (gated by global `create-repo` as today; operator-configured default global roles granted to every new user), members (owner/admin grant roles up to their own level, only owner grants owner, by handle), visibility (public = anyone browses in the portal without login; private = owner + granted users only), delete, rename, branch protection - all for the repo owner. Lore is never patched: anonymous CLI clone is impossible and accepted ("jak sie nie da clonowac to sie nie da"). Order: Step 12 = login + browse, 12b = "my repos" (create/members/visibility/default roles/delete/rename/protection), 13 = review.

**Why:** owner direction in the Lore design session; research in docs/research/2026-11-23-2308-lore-v0-14-integration-summary.md.
**How to apply:** don't re-propose Tier 1, Lore patches, a UrcAuthApi adapter, or a portal module inside Swarog. Related: [[never-monolith-only-features]], [[shared-postgres-is-the-model]].
