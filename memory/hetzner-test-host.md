---
name: hetzner-test-host
description: "Lore test host (ssh hetzner): native Swarog profile-lorehub + portal behind Caddy; how to update and redeploy; what not to touch"
metadata:
  node_type: memory
  type: project
  originSessionId: 06be09ba-8f1e-4914-b67f-956ac1ccf67e
  modified: 2026-12-21T21:09:58.924Z
---

Host: `ssh hetzner` (159.69.137.186), CentOS Stream 10. Live test host for Lore; set up 2026-12-08 by the lore-deploy-installer plan.

- systemd units: swarog, swarog-portal, swarog-caddy, loreserver (v0.15.0; old binary kept as /usr/local/bin/loreserver-0.14.0).
- Caddy 443: lore.arcx.dev -> portal 127.0.0.1:8081, swarog.arcx.dev -> Swarog 127.0.0.1:8080. Cloudflare DNS only, IPv4 only.
- Config /etc/swarog/{swarog.env,install.conf,portal.env,bridge.env}; binaries /opt/swarog/bin.
- Source /opt/swarog-src is not git: update with `git archive HEAD <files> | ssh hetzner "tar -x -C /opt/swarog-src"`, build there with `~/.cargo/bin/cargo build --release -p <crate>` (2026-12-15: whole-tree `git archive HEAD | ssh hetzner "tar -x -C /opt/swarog-src"` works; server ~7 min, portal ~2 min; install with cp to .prev, then restart swarog, then swarog-portal).
- **Redeploy builds the host's profile:** read SWAROG_FEATURES in /etc/swarog/swarog.env; here `--no-default-features --features profile-lorehub`, never the default full monolith.
- Postgres = native PostgreSQL 16 (`postgresql.service`, PGDATA /var/lib/pgsql/data), 127.0.0.1:5432, db swarog. The old Docker container swarog-postgres-1 is stopped (exited ~2026-12-14), not in use. loreserver gRPC plaintext http://127.0.0.1:41337 (41339 = HTTP health; v0.15 logs 14 harmless opentelemetry errors at start).
- Debug the portal with `journalctl -u swarog-portal`.
- **A redeploy that adds portal gateway ops must also widen the `lore-portal` API key role** (the installer does it, a plain binary swap does not): `apikeysctl set-policy --name lore-portal --from <stored> --policy <SWAROG_PORTAL_API_POLICY from scripts/lib/portal.sh>` with swarog.env sourced; `create-role` prints stored_policy. Symptom: portal logs `forbidden (403): api key policy forbids this operation`, pages 500. Run SQL with `sudo -u postgres psql -d swarog`. Since 2026-12-15 the host is never wiped (no DROP): a schema break is a forward migration (core-rules, Forward Migration).
- CLI dials `lore://swarog.arcx.dev` (works, 2026-12-10); `lore://159.69.137.186` did not work for the owner. Since 2026-12-11 LOREHUB_CLONE_HOST and PORTAL_CLONE_HOST are swarog.arcx.dev and LORE_ROOT_DOMAINS=swarog.arcx.dev,lore.arcx.dev.
- **lore-install.sh re-run refuses** these hand-set values (it derives clone host and root domains from LORE_GRPC_URL = 127.0.0.1): temporarily set them to the derived values in swarog.env, run, then restore swarog.env and PORTAL_CLONE_HOST in portal.env.
- Test users are created with ACCOUNTS_OPEN_REGISTRATION=1 (systemd drop-in, removed after), a temp apikeys role `test-register` (accounts.register) and a public password-grant client `test-register`, then POST /accounts/register.
- Admin password in /root/swarog-admin.pw. Test users iniside@test.local / reader@test.local, password qwerty (owner allowed sharing).

**How to apply:** ask before stopping or deleting anything on the host. Leave alone: p4d (1666), forgejo (3000), the old /opt/swarog compose tree and old DB (owner: no cleanup), /opt/swarog-loadgen (the `inet swarog_loadgen` nft table no longer exists, 2026-12-16).
- **Firewall (2026-12-16, owner asked):** nft table `inet swarog_fw` from /etc/swarog/firewall.nft, loaded by `swarog-firewall.service` (enabled). Input policy drop; open from the internet: tcp 22, 80, 443, 1666 (p4d), 3000 (forgejo), 41337; udp 443, 41337. Loopback, docker bridges, ICMP allowed. 41339 and the 127.0.0.1 services are closed from outside. A new public port needs a line in that file + `systemctl restart swarog-firewall`; `systemctl stop swarog-firewall` drops it all. SSH still allows password and root login: owner deferred key-only (fear of losing key access). Lore decisions: docs/reference/lorehub.md "Decisions".
