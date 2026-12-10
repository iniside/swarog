---
name: redeploy-with-the-hosts-profile
description: A redeploy builds the same feature profile the host was installed with (read SWAROG_FEATURES in /etc/swarog/swarog.env first)
metadata:
  node_type: memory
  type: feedback
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-09T18:23:07.201Z
---

When redeploying Swarog to a host, build the binary with the profile that host runs. On Hetzner that is `cargo build --release -p server --no-default-features --features profile-lore` (SWAROG_FEATURES=profile-lore in /etc/swarog/swarog.env), never the default full monolith.

**Why:** 2026-12-09 I redeployed Hetzner with a default-features build (full monolith) instead of profile-lore; the owner noticed and accepted it ("no ale trudno") but it was wrong. See [[lore-hetzner-deploy-decisions]].

**How to apply:** before any redeploy, read SWAROG_FEATURES on the host and pass the same features to cargo build.
