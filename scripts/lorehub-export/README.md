# LoreHub

Self-hosted GitHub/GitLab-style web portal, merge-request review, project tracker, versioned plans, and OIDC identity provider for [Lore](https://lorevcs.com) VCS.

Built in Rust with a server-rendered HTML portal (no SPA, no tokens in the browser) talking to a stock, unpatched `loreserver` over OIDC and gRPC.

> **Source mirror:** This repository is an automated snapshot export of the LoreHub slice of [iniside/swarog](https://github.com/iniside/swarog). Please open pull requests against `iniside/swarog`.

## Features

- **Repositories & browsing** — public (anonymous read-only) and private repositories with per-repo permissions, file tree, revision history, branches, diffs, and `lore clone` via OIDC.
- **File locks** — per-repository and global (*My locks*) lock views.
- **Merge requests & code review** — `Open / Drafts / Merged / Closed`, auto-draft on first branch push, inline line comments with threads, `Approved` / `Changes requested` reviews, notifications, and tracker links (*Implements*).
- **Tracker (Issues), Milestones & versioned Docs/Plans** — projects linked to repositories, query filtering (`state:open no:delegate ...`), priorities, areas, milestones with Roadmap list/timeline views, duplicate detection & merge, and versioned plans with structured steps mapped 1:1 to tracker items.
- **Built-in OIDC issuer (`/accounts/oidc`)** — discovery, JWKS (ES256), Authorization Code + PKCE (S256), Device Flow (RFC 8628) for Lore CLI, Token Exchange (`resources` claim per repo), and Client Credentials.
- **First-class AI agent accounts** — create/disable/delete agent accounts under your user (*My agents*), active claim overview (*My active agents*), `All | Agents | People` activity filter, and full provenance (owner, agent, model) on commits, MRs, and reviews.

## Quick Start

### Option 1: Native Linux Host (Recommended)

Installs the LoreHub server (`profile-lorehub`), web portal, operator CLIs (`adminctl`, `accountsctl`, `authzctl`, `apikeysctl`), and Caddy with automatic HTTPS on a Linux host with PostgreSQL 14+:

```bash
sudo scripts/lore-install.sh \
  --swarog-domain api.example.com \
  --lore-domain lore.example.com \
  --lore-grpc-url https://loreserver.example.com:41337 \
  --database-url postgres://user:pass@127.0.0.1:5432/lorehub \
  --acme-email you@example.com \
  --admin admin
```

At the end, the script prints the exact `[server.auth]` snippet to paste into your `loreserver` config. See [docs/reference/lore-deploy.md](docs/reference/lore-deploy.md) for details.

### Option 2: Docker Compose

Prebuilt images are published to GitHub Container Registry (`ghcr.io/iniside/lorehub-server` and `ghcr.io/iniside/lorehub-portal`), or you can build locally with `docker compose build`.

Use the idempotent bootstrap script to generate secrets, provision all OIDC clients (`Lore CLI`, `Lore portal`, `Lore bridge`, anonymous browsing, `Tracker CLI`) and API key roles, and start the stack:

```bash
# All-in-one local stack (Postgres + LoreHub server + bundled loreserver + Portal):
python3 scripts/docker-bootstrap.py --with-loreserver --admin admin

# Or connect to an external loreserver:
python3 scripts/docker-bootstrap.py \
  --api-url https://api.example.com \
  --portal-url https://lore.example.com \
  --lore-grpc-url https://loreserver.example.com:41337 \
  --admin admin
```

Re-running `scripts/docker-bootstrap.py` after `docker compose pull` preserves existing secrets, clients, and keys while updating API key role policies.

## Documentation

- [Deployment guide](docs/reference/lore-deploy.md)
- [LoreHub & loreserver setup](docs/reference/lorehub.md)
- [Lore web portal](docs/reference/lore-portal.md)
- [OIDC issuer reference](docs/reference/accounts-oidc.md)
- [Tracker CLI](docs/reference/tracker-cli.md)
- [Importing Git history into Lore](docs/reference/lore-import.md)

## License

See [LICENSE](LICENSE).
