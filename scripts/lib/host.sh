#!/usr/bin/env bash
# Build-host helpers shared by the native installers (native-install.sh and
# lore-install.sh): the preflight of a host that builds from this checkout, the
# toolchain pin, the swarog system user and the binary install. Source from the
# repository root after scripts/lib/modules.sh (_swarog_err). Messages are
# prefixed with SWAROG_INSTALLER.

# swarog_require_build_host: systemd running, a C linker, rustup and cargo.
swarog_require_build_host() {
  if ! { [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; }; then
    _swarog_err "systemd is not running on this host"
    return 1
  fi
  if ! command -v cc >/dev/null 2>&1; then
    _swarog_err "a C linker (cc) is required; Debian/Ubuntu: apt install build-essential, Fedora/RHEL: dnf install gcc"
    return 1
  fi
  if ! { command -v rustup >/dev/null 2>&1 && command -v cargo >/dev/null 2>&1; }; then
    _swarog_err "rustup and cargo are required in root's PATH; install them from https://rustup.rs (then source ~/.cargo/env)"
    return 1
  fi
}

# swarog_pin_toolchain: exports RUSTUP_TOOLCHAIN from the Dockerfile's
# 'ENV RUSTUP_TOOLCHAIN=' line (one pin for every installer) and installs it.
swarog_pin_toolchain() {
  local toolchain
  toolchain="$(sed -n 's/^ENV RUSTUP_TOOLCHAIN=\([^[:space:]]*\).*$/\1/p' Dockerfile | head -n 1)"
  [ -n "$toolchain" ] || { _swarog_err "no 'ENV RUSTUP_TOOLCHAIN=' line in Dockerfile"; return 1; }
  export RUSTUP_TOOLCHAIN="$toolchain"
  rustup toolchain install "$toolchain" --profile minimal
}

# swarog_ensure_system_user name home: a system user and group without a login
# shell or a created home.
swarog_ensure_system_user() {
  local nologin
  id -u "$1" >/dev/null 2>&1 && return 0
  nologin="$(command -v nologin || echo /usr/sbin/nologin)"
  useradd --system --user-group --home-dir "$2" --no-create-home --shell "$nologin" "$1" || return 1
  echo "${SWAROG_INSTALLER:-install}: created system user $1"
}

# swarog_install_bins dir name...: copies target/release/<name> into dir by
# rename, so a running process keeps its open file.
swarog_install_bins() {
  local dir="$1" b
  shift
  install -d -m 755 "$dir" || return 1
  for b in "$@"; do
    install -m 755 -o root -g root "target/release/$b" "$dir/.$b.new" || return 1
    mv -f "$dir/.$b.new" "$dir/$b" || return 1
  done
  echo "${SWAROG_INSTALLER:-install}: installed $* in $dir"
}
