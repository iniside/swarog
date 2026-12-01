---
name: hetzner-installer-test-host
description: "Installer test target — ssh alias hetzner (CentOS Stream 10, Docker), native loreserver; Swarog replaces arc-lore-auth there"
metadata:
  node_type: memory
  type: project
  originSessionId: 8214c2ca-dbe5-496f-9b45-71068b5bf051
  modified: 2026-12-01T08:16:20.371Z
---

Before the next roadmap step the owner wants an installer, tested on another machine that already runs Lore (decided 2026-12-01). The installer is Docker-based (compose.yaml + Dockerfile); the owner leaned that way and I recommended it.

Host: `ssh hetzner` — CentOS Stream 10 with Docker 29 and Compose v5. loreserver runs natively (systemd `loreserver`, config /opt/loreserver/config, ports 41337/41339). It also runs p4d (port 1666) and forgejo (port 3000), which are not ours.

The owner decided: `arc-lore-auth` (systemd, ports 8080/8443, its JWKS + gRPC auth for Lore) and `arcloreweb` (port 41380) are replaced by Swarog and may be removed. The ~40 commits in the Lore repo there have no value, so Lore data may be reset.

No domain yet (decided 2026-12-01): Swarog is exposed on the bare IP with a self-signed cert (SAN = IP, TLS_MODE=files), the same way arc-lore-auth does it today: loreserver trusts it through /opt/loreserver/auth-ca-bundle.crt, and its config has auth_url, jwt_audience and jwt_issuer. ACME and a domain come later. loreserver is 0.14.0; check its wire against vendor/lore-wire (Lore 317f48b9) first.

**Why:** an end-to-end test of the Lore user-service against a real loreserver on a clean host.
**How to apply:** plan the installer after the lore-user-service plan finishes. Switch loreserver's user_url/jwt_audience/JWKS over to Swarog. Ask before stopping or deleting anything on the host. Leave p4d and forgejo alone. Related: [[lore-integration-decisions]], [[docker-is-distribution-and-multihost-bench]].
