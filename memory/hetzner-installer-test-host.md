---
name: hetzner-installer-test-host
description: "Lore test host — ssh alias hetzner (CentOS Stream 10); since 2026-12-08 native Swarog + portal behind Caddy (lore/swarog.arcx.dev); old Docker tree and DB left in place"
metadata:
  node_type: memory
  type: project
  originSessionId: 8214c2ca-dbe5-496f-9b45-71068b5bf051
  modified: 2026-12-08T21:27:54.665Z
---

Host: `ssh hetzner` (159.69.137.186), CentOS Stream 10.

Since 2026-12-08 (lore-deploy-installer plan, live and working): native systemd units swarog, swarog-portal, swarog-caddy, loreserver. Caddy 443: lore.arcx.dev -> portal 127.0.0.1:8081, swarog.arcx.dev -> Swarog 127.0.0.1:8080. Config /etc/swarog/{swarog.env,install.conf,portal.env,bridge.env}; binaries /opt/swarog/bin; source /opt/swarog-src is not git (update with `git archive HEAD <files> | ssh hetzner "tar -x -C /opt/swarog-src"`, build `~/.cargo/bin/cargo build --release -p <crate>` there). Postgres is the swarog-postgres-1 Docker container, db swarog. loreserver gRPC is plaintext http://127.0.0.1:41337 (41339 is HTTP health). Debug the portal via `journalctl -u swarog-portal` (logs every request and each Not found cause). Owner account lukasz#8539 has role creator on both repos (granted by hand; existing repos registered by hand). Owner 2026-12-08: leave the old gamebackend DB, old Docker tree /opt/swarog compose and old password as they are — no cleanup ("nie bedzie czyscic hetznera").

Older setup (before 2026-12-08): Swarog monolith from /opt/swarog (compose, self-signed cert on the bare IP, TLS_MODE=files). loreserver runs natively (systemd `loreserver`, /opt/loreserver/config/local.toml, ports 41337/41339) with Swarog as its IdP; setup is in docs/reference/lore.md. p4d (1666) and forgejo (3000) are not ours.

State 2026-12-01: lore-live-monolith plan done (d545edc5); the live monolith run passed (writer push, reader push refused). arc-lore-auth and arcloreweb are deleted (owner approved). The test-register API key and "Test game" client stay until the owner's full redeploy. Admin password is in /root/swarog-admin.pw; helper scripts /root/portal-act.sh. Test players: iniside@test.local and reader@test.local, password qwerty (test host; owner allowed sharing).

loreserver upgraded to v0.15.0 on 2026-12-08 from the release tarball (the old binary is kept as /usr/local/bin/loreserver-0.14.0; the unpacked release is in /root/loreserver-v0.15.0.i6FQ). The config needed no change. v0.15 logs 14 opentelemetry InstrumentCreationFailed errors at startup; they are harmless. The local CLI C:\Users\lukas\bin\lore.exe is 0.15.0, with lore-0.14.0.exe beside it.

Loadgen (2026-12-04, plan remote-loadgen-stack): owner allowed the tool's own nft table `inet swarog_loadgen` (policy accept, only the load ports) to be installed and left on the host; the tool-owned checkout is /opt/swarog-loadgen. The host has no other firewall; 443/3000/1666/41337/41339 stay open to the internet by owner choice ("narazie niech zostana").

**Why:** the test host for live Lore runs; the owner plans a full redeploy later.
**How to apply:** ask before stopping or deleting anything on the host; leave p4d and forgejo alone. The split live run is an open owner check in docs/todo/lore.md. Related: [[lore-integration-decisions]], [[docker-is-distribution-and-multihost-bench]].
