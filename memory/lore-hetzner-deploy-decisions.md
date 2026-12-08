---
name: lore-hetzner-deploy-decisions
description: "2026-12-08 owner decisions for the Lore+portal installer and the Hetzner full redeploy (subdomains, Caddy, native, fresh DB)"
metadata:
  node_type: memory
  type: project
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-08T19:50:51.829Z
---

Owner decisions 2026-12-08 for the new installer (Swarog profile-lore + Lore portal) and the Hetzner redeploy:
- Installer is simple: run it, it installs (maybe asks a question), portal + Swarog configured and working.
- Contents: Swarog monolith with only the modules Lore needs (profile-lore) + the portal. Nothing else.
- Front: Caddy on 443 (auto Let's Encrypt), routing by host name: lore.arcx.dev -> portal, swarog.arcx.dev -> Swarog (API, /admin, /accounts/oidc). Cloudflare DNS A records, DNS only (grey cloud); host has IPv4 only.
- Native systemd (not Docker); the installer creates the portal's OIDC client itself (new CLI command); loreserver is installed separately — installer only asks how to reach it and prints the loreserver config lines.
- Postgres: reuse the existing one for now (on Hetzner it is the swarog-postgres-1 Docker container, to be exposed on 127.0.0.1:5432 only).
- Full redeploy, fresh DB ("mozemy zaczac od zera, narazie nie jestesmy etapie gdzie potrzbujemy migracji").

**Why:** first real deploy of the portal; owner wants one-shot install.
**How to apply:** the installer plan follows these; ask before touching the host. Related: [[hetzner-installer-test-host]], [[lore-integration-decisions]].

Installer plan approved 2026-12-08 (`docs/plans/2026-12-08-2000-lore-deploy-installer-plan.md`): bridge gets built-in `creator` on kind lore; loreserver keeps its self-signed IP cert for now (portal/bridge dial https://159.69.137.186:41339 with it as CA); installer takes `--database-url`, no role/db creation; Caddy pinned release binary, not COPR; `--lore-audience` removed from native/docker installers.
