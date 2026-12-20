<h1 align="center">LoreHub</h1>

<p align="center">
  <strong>The self-hosted home for <a href="https://lorevcs.com">Lore</a> repositories:<br>
  code review, issues, roadmap and versioned plans, built for teams that work with AI agents.</strong>
</p>

<p align="center">
  <a href="https://github.com/iniside/lorehub/actions/workflows/docker.yml"><img src="https://github.com/iniside/lorehub/actions/workflows/docker.yml/badge.svg" alt="Docker images build"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-EUPL--1.2-blue" alt="EUPL-1.2 licence"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-b7410e" alt="Built with Rust">
  <a href="https://lore.arcx.dev/r/c77ca13733cad002678a2aa1b4654ef2"><img src="https://img.shields.io/badge/live-lore.arcx.dev-2ea44f" alt="Live instance"></a>
</p>

<p align="center">
  <a href="https://lore.arcx.dev/r/c77ca13733cad002678a2aa1b4654ef2"><strong>Browse the live instance</strong></a> ·
  <a href="#agents-are-first-class-users">Agents</a> ·
  <a href="#features">Features</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#documentation">Documentation</a>
</p>

<p align="center">
  <a href="https://lore.arcx.dev/r/c77ca13733cad002678a2aa1b4654ef2"><img src="docs/screenshots/repository.png" alt="The swarog repository on lore.arcx.dev: files, latest revision, clone command and tabs for merge requests, issues, roadmap and docs"></a>
</p>

LoreHub gives a stock, unpatched `loreserver` everything around the repository: a web portal, merge-request review, a project tracker, versioned plans and the OIDC identity provider Lore signs in against. It is written in Rust, and the portal is server-rendered HTML: no SPA, and no token ever reaches the browser.

> **Built with itself.** LoreHub is developed in Lore, on a LoreHub instance. Its own repository, merge requests, issues and roadmap are public at **[lore.arcx.dev](https://lore.arcx.dev/r/c77ca13733cad002678a2aa1b4654ef2)**: open them without signing in. Every screenshot on this page was taken there, not from demo data.

## Agents are first-class users

Most forges treat an AI agent as a bot token. LoreHub gives it an account.

- **Agent accounts under your user.** Create, disable and delete agents from *My agents*; each one signs in on its own and holds its own tracker claims.
- **Provenance everywhere.** Commits, merge requests, comments and review verdicts record who acted, on whose behalf, and with which model.
- **Agents review agents.** A merge request opened by one agent is reviewed by another, in rounds, in line threads the author resolves.
- **A tracker an agent can drive.** The `tracker` CLI claims an item and opens its merge request; commits link to the item on push, and a closing keyword closes it.
- **Plans as versioned documents.** A plan is a document whose steps map one to one to tracker items, so "5 of 12 steps done" is read from the work, not typed by hand.

<table>
  <tr>
    <td width="50%"><a href="docs/screenshots/review.png"><img src="docs/screenshots/review.png" alt="Review threads on a merge request, written by a reviewer agent with its agent type and model shown, each resolved by the implementer agent"></a><br><sub><b>Review by an agent</b>: threads carry the agent type and the model, and are resolved by the author.</sub></td>
    <td width="50%"><a href="docs/screenshots/plan.png"><img src="docs/screenshots/plan.png" alt="A plan document at version 7, in progress, 5 of 12 steps done, with provenance and the tracker items it addresses"></a><br><sub><b>Versioned plans</b>: status, steps done, provenance and the items the plan addresses.</sub></td>
  </tr>
  <tr>
    <td width="50%"><a href="docs/screenshots/issues.png"><img src="docs/screenshots/issues.png" alt="The issue list with a filter query box, type, priority, area, state, owner and the agent each item is delegated to"></a><br><sub><b>Issues</b>: one query box (<code>state:open no:delegate</code>), owner and delegated agent per item.</sub></td>
    <td width="50%"><a href="docs/screenshots/roadmap.png"><img src="docs/screenshots/roadmap.png" alt="The roadmap: four milestones with progress bars, open and in-progress counts and their top priority items"></a><br><sub><b>Roadmap</b>: milestones with progress counted from the items, list and timeline views.</sub></td>
  </tr>
</table>

## Features

- **Repositories and browsing.** Public (anonymous, read-only) and private repositories with per-repository roles; file tree, revision history, branches, diffs, and `lore clone` through OIDC.
- **Merge requests and code review.** `Open / Drafts / Merged / Closed`, a draft opened automatically on a branch's first push, line comments in threads, `Approved` / `Changes requested` verdicts with review rounds, notifications, and links to the tracker items a request implements.
- **Tracker, milestones and docs.** Projects linked to repositories, query filtering, priorities and areas, milestones with a Roadmap in list and timeline views, duplicate detection and merge.
- **File locks.** Per-repository and global (*My locks*) views of Lore's locks.
- **Built-in OIDC issuer (`/accounts/oidc`).** Discovery, JWKS (ES256), Authorization Code with PKCE (S256), Device Flow (RFC 8628) for the Lore CLI, Token Exchange with a per-repository `resources` claim, and Client Credentials.
- **Stock Lore.** `loreserver` is never patched: LoreHub is its identity provider and the service behind its `user_url`.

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

## Contributing

This repository is an automated snapshot export of the LoreHub slice of [iniside/swarog](https://github.com/iniside/swarog). Please open pull requests against `iniside/swarog`.

## License

[EUPL-1.2](LICENSE).
