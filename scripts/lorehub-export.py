#!/usr/bin/env python3
"""Export the LoreHub slice of Swarog into a standalone repository mirror.

Computes the exact Rust crate closure for LoreHub via `cargo metadata`, copies
only those crates plus required UI/script/doc assets, rewrites the exported
root Cargo.toml and cmd/server/Cargo.toml so no game-only crates are referenced,
applies overlay files from scripts/lorehub-export/, optionally runs
`cargo check`, and optionally commits & pushes a snapshot to the target repo.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT_PACKAGES = [
    "server",
    "portal",
    "adminctl",
    "accountsctl",
    "authzctl",
    "apikeysctl",
    "tracker-cli",
    "lore-import",
]

DROP_SERVER_DEPS = {
    "config",
    "characters",
    "inventory",
    "rating",
    "match_module",
    "leaderboard",
    "wallet",
    "mail",
    "friends",
    "groups",
    "storage",
    "party",
    "webui",
    "shop",
    "store",
    "shipping",
    "opinions",
    "wishes",
    "companies",
    "payments",
    "subscriptions",
    "loyalty",
    "giftcards",
    "erp",
}

KEEP_SERVER_FEATURES = {
    "default",
    "profile-lorehub",
    "audit",
    "notifications",
    "lorehub",
    "review",
    "tracker",
}

STATIC_DIRS = [
    "UILayout/design-system",
    "UILayout/portal/assets",
    "scripts/lib",
    "vendor",
]

STATIC_FILES = [
    "LICENSE",
    ".gitignore",
    "rustfmt.toml",
    "rust-toolchain.toml",
    "scripts/lore-install.sh",
    "docs/reference/lorehub.md",
    "docs/reference/lore-portal.md",
    "docs/reference/lore-deploy.md",
    "docs/reference/accounts-oidc.md",
    "docs/reference/tracker-cli.md",
    "docs/reference/lore-import.md",
]

OVERLAY_MAP = {
    ".dockerignore": ".dockerignore",
    ".env.example": ".env.example",
    "README.md": "README.md",
    "Dockerfile": "Dockerfile",
    "compose.yaml": "compose.yaml",
    "lore-docker.toml.example": "lore-docker.toml.example",
    "docker-bootstrap.py": "scripts/docker-bootstrap.py",
    "docker.yml": ".github/workflows/docker.yml",
}

OVERLAY_DIRS = {
    "screenshots": "docs/screenshots",
}

SKIP_DIR_NAMES = {"target", ".git", "__pycache__", ".pytest_cache", "node_modules"}
SKIP_SUFFIXES = {".exe", ".pdb", ".pyc"}


def run(cmd: list[str], cwd: Path, capture: bool = False) -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(
            cmd,
            cwd=str(cwd),
            check=True,
            text=True,
            capture_output=capture,
        )
    except subprocess.CalledProcessError as exc:
        if exc.stderr:
            sys.stderr.write(exc.stderr)
        raise


def compute_crate_closure(repo_root: Path) -> list[str]:
    proc = run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=repo_root, capture=True)
    meta = json.loads(proc.stdout)
    ws = {p["id"]: p for p in meta["packages"]}
    by_name = {p["name"]: p for p in meta["packages"]}

    missing = [r for r in ROOT_PACKAGES if r not in by_name]
    if missing:
        raise RuntimeError(f"Root packages not found in workspace: {', '.join(missing)}")

    seen: set[str] = set()
    stack = [by_name[r]["id"] for r in ROOT_PACKAGES]
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        pkg = ws[pid]
        for dep in pkg["dependencies"]:
            if pkg["name"] == "server" and dep["name"] in DROP_SERVER_DEPS:
                continue
            if dep["name"] in by_name:
                stack.append(by_name[dep["name"]]["id"])

    ws_root = Path(meta["workspace_root"]).resolve()
    paths = sorted(
        Path(ws[pid]["manifest_path"]).resolve().parent.relative_to(ws_root).as_posix()
        for pid in seen
    )
    return paths


def copy_tree(src: Path, dst: Path) -> None:
    for root, dirs, files in os.walk(src):
        dirs[:] = [d for d in dirs if d not in SKIP_DIR_NAMES]
        rel = Path(root).relative_to(src)
        target_dir = dst / rel
        target_dir.mkdir(parents=True, exist_ok=True)
        for name in files:
            if any(name.endswith(sfx) for sfx in SKIP_SUFFIXES):
                continue
            src_file = Path(root) / name
            dst_file = target_dir / name
            shutil.copy2(src_file, dst_file)


def filter_root_cargo_toml(content: str, kept_paths: set[str]) -> str:
    out_lines: list[str] = []
    section = ""
    in_members = False
    member_re = re.compile(r'^\s*"([^"]+)"\s*,?\s*$')
    path_dep_re = re.compile(r'path\s*=\s*"([^"]+)"')

    for line in content.splitlines(keepends=True):
        stripped = line.strip()
        if stripped.startswith("[") and not stripped.startswith("[["):
            section = stripped
            in_members = False
            out_lines.append(line)
            continue

        if section == "[workspace]" and stripped.startswith("members") and "[" in stripped:
            in_members = True
            out_lines.append(line)
            continue

        if in_members:
            if stripped.startswith("]"):
                in_members = False
                out_lines.append(line)
                continue
            m = member_re.match(line)
            if m:
                if m.group(1) in kept_paths:
                    out_lines.append(line)
                continue
            # Drop comments inside members that may describe removed crates.
            if stripped.startswith("#"):
                continue
            out_lines.append(line)
            continue

        if section == "[workspace.dependencies]":
            m = path_dep_re.search(line)
            if m and m.group(1) not in kept_paths:
                continue

        out_lines.append(line)

    return "".join(out_lines)


def filter_server_cargo_toml(content: str) -> str:
    out_lines: list[str] = []
    section = ""
    key_re = re.compile(r"^\s*([A-Za-z0-9_-]+)\s*=")
    pending_desc: list[str] = []

    for line in content.splitlines(keepends=True):
        stripped = line.strip()
        if stripped.startswith("["):
            if pending_desc:
                pending_desc.clear()
            section = stripped
            out_lines.append(line)
            continue

        if section == "[features]":
            if stripped.startswith("# desc:"):
                pending_desc.append(line)
                continue
            m = key_re.match(line)
            if m:
                feat = m.group(1)
                if feat == "default":
                    pending_desc.clear()
                    out_lines.append('default = ["profile-lorehub"]\n')
                    continue
                if feat in KEEP_SERVER_FEATURES:
                    out_lines.extend(pending_desc)
                    pending_desc.clear()
                    out_lines.append(line)
                else:
                    pending_desc.clear()
                continue
            out_lines.append(line)
            continue

        if section == "[dependencies]":
            m = key_re.match(line)
            if m and m.group(1) in DROP_SERVER_DEPS:
                continue

        out_lines.append(line)

    return "".join(out_lines)


def clear_worktree(dst: Path) -> None:
    if not dst.exists():
        dst.mkdir(parents=True, exist_ok=True)
        return
    for entry in dst.iterdir():
        if entry.name in {".git", "target"}:
            continue
        if entry.is_dir():
            shutil.rmtree(entry)
        else:
            entry.unlink()


def export_tree(repo_root: Path, out_dir: Path, kept_paths: list[str]) -> None:
    kept_set = set(kept_paths)
    clear_worktree(out_dir)

    for rel in kept_paths:
        copy_tree(repo_root / rel, out_dir / rel)

    for rel in STATIC_DIRS:
        src = repo_root / rel
        if src.exists():
            copy_tree(src, out_dir / rel)

    for rel in STATIC_FILES:
        src = repo_root / rel
        if src.exists():
            dst = out_dir / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)

    # Copy Cargo.lock as starting point so external crate versions stay pinned.
    src_lock = repo_root / "Cargo.lock"
    if src_lock.exists():
        shutil.copy2(src_lock, out_dir / "Cargo.lock")

    # Filter root Cargo.toml and cmd/server/Cargo.toml.
    root_toml = (repo_root / "Cargo.toml").read_text(encoding="utf-8")
    (out_dir / "Cargo.toml").write_text(filter_root_cargo_toml(root_toml, kept_set), encoding="utf-8")

    server_toml_path = out_dir / "cmd/server/Cargo.toml"
    server_toml = server_toml_path.read_text(encoding="utf-8")
    server_toml_path.write_text(filter_server_cargo_toml(server_toml), encoding="utf-8")

    # Apply LoreHub-specific overlays.
    overlay_root = repo_root / "scripts/lorehub-export"
    for src_name, dst_rel in OVERLAY_MAP.items():
        src = overlay_root / src_name
        if not src.exists():
            raise FileNotFoundError(f"Missing overlay file: {src}")
        dst = out_dir / dst_rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)

    for src_name, dst_rel in OVERLAY_DIRS.items():
        src = overlay_root / src_name
        if not src.is_dir():
            raise FileNotFoundError(f"Missing overlay directory: {src}")
        copy_tree(src, out_dir / dst_rel)

    # Prune Cargo.lock to the exported workspace without bumping external crates.
    run(["cargo", "metadata", "--format-version", "1", "--offline"], cwd=out_dir, capture=True)


def run_check(out_dir: Path) -> None:
    print("lorehub-export: running cargo check on exported workspace...")
    run(
        ["cargo", "check", "--locked", "-p", "server", "--no-default-features", "--features", "profile-lorehub"],
        cwd=out_dir,
    )
    run(
        [
            "cargo",
            "check",
            "--locked",
            "-p",
            "portal",
            "-p",
            "adminctl",
            "-p",
            "accountsctl",
            "-p",
            "authzctl",
            "-p",
            "apikeysctl",
            "-p",
            "tracker-cli",
            "-p",
            "lore-import",
        ],
        cwd=out_dir,
    )


def git_short_sha(repo_root: Path) -> str:
    proc = run(["git", "rev-parse", "--short", "HEAD"], cwd=repo_root, capture=True)
    return proc.stdout.strip()


def prepare_target_clone(repo_url: str, branch: str, out_dir: Path) -> None:
    if (out_dir / ".git").exists():
        run(["git", "fetch", "origin"], cwd=out_dir)
        # Switch to branch if it exists on origin, else orphan/current.
        res = subprocess.run(
            ["git", "rev-parse", "--verify", f"origin/{branch}"],
            cwd=str(out_dir),
            capture_output=True,
            text=True,
        )
        if res.returncode == 0:
            run(["git", "checkout", "-B", branch, f"origin/{branch}"], cwd=out_dir)
        else:
            run(["git", "checkout", "-B", branch], cwd=out_dir)
    else:
        out_dir.parent.mkdir(parents=True, exist_ok=True)
        run(["git", "clone", repo_url, str(out_dir)], cwd=out_dir.parent)
        res = subprocess.run(
            ["git", "rev-parse", "--verify", f"origin/{branch}"],
            cwd=str(out_dir),
            capture_output=True,
            text=True,
        )
        if res.returncode == 0:
            run(["git", "checkout", "-B", branch, f"origin/{branch}"], cwd=out_dir)
        else:
            run(["git", "checkout", "-b", branch], cwd=out_dir)


def main() -> int:
    parser = argparse.ArgumentParser(description="Export LoreHub slice from Swarog to a standalone repo.")
    parser.add_argument(
        "--out",
        type=Path,
        default=None,
        help="Output directory (default: ../lorehub-export, or a temp dir with --push).",
    )
    parser.add_argument(
        "--repo",
        default="https://github.com/iniside/lorehub.git",
        help="Target git repository URL for --push.",
    )
    parser.add_argument("--branch", default="main", help="Target git branch (default: main).")
    parser.add_argument("--check", action="store_true", help="Run cargo check on the exported tree.")
    parser.add_argument("--push", action="store_true", help="Clone/update --repo, commit snapshot, and push.")
    parser.add_argument("--dry-run", action="store_true", help="With --push, commit locally without pushing.")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    kept_paths = compute_crate_closure(repo_root)
    print(f"lorehub-export: resolved {len(kept_paths)} crates from cargo metadata")

    tmp_ctx = None
    if args.out is not None:
        out_dir = args.out.resolve()
    elif args.push:
        tmp_ctx = tempfile.TemporaryDirectory(prefix="lorehub-export-")
        out_dir = Path(tmp_ctx.name) / "lorehub"
    else:
        out_dir = (repo_root.parent / "lorehub-export").resolve()

    try:
        if args.push:
            prepare_target_clone(args.repo, args.branch, out_dir)

        export_tree(repo_root, out_dir, kept_paths)
        print(f"lorehub-export: wrote standalone tree to {out_dir}")

        if args.check:
            run_check(out_dir)

        if args.push:
            status = run(["git", "status", "--porcelain"], cwd=out_dir, capture=True).stdout.strip()
            if not status:
                print("lorehub-export: no changes to commit")
                return 0
            sha = git_short_sha(repo_root)
            msg = f"sync: swarog@{sha}"
            run(["git", "add", "-A"], cwd=out_dir)
            run(["git", "commit", "-m", msg], cwd=out_dir)
            if args.dry_run:
                print(f"lorehub-export: committed '{msg}' in {out_dir} (--dry-run, not pushed)")
            else:
                run(["git", "push", "-u", "origin", args.branch], cwd=out_dir)
                print(f"lorehub-export: pushed '{msg}' to {args.repo} ({args.branch})")
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()

    return 0


if __name__ == "__main__":
    sys.exit(main())
