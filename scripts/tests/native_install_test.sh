#!/usr/bin/env bash
# Tests the argument handling of scripts/native-install.sh (everything it checks
# before it needs root) and the scripts/lib/tls.sh helpers both installers use.
# No root, no systemd, no cargo; runs in Git Bash and on Linux.
#
#   bash scripts/tests/native_install_test.sh
set -uo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
script="$root/scripts/native-install.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
failures=0
fail() { echo "FAIL: $*" >&2; failures=$((failures + 1)); }
pass() { echo "ok: $*"; }

# run args...: runs the installer with stdin closed; sets out, rc.
run() {
  out="$(bash "$script" "$@" </dev/null 2>&1)"
  rc=$?
}

run --help
if [ "$rc" = 2 ] && grep -q 'native-install.sh <host>' <<<"$out" && grep -q -- '--profile <name>' <<<"$out"; then
  pass "--help prints the usage and exits 2"
else
  fail "--help: rc=$rc out=$out"
fi

run
[ "$rc" = 2 ] && pass "no host exits 2" || fail "no host: rc=$rc out=$out"

run 203.0.113.7 --bogus
if [ "$rc" = 2 ] && grep -q 'unknown option --bogus' <<<"$out"; then
  pass "an unknown option exits 2 and names it"
else
  fail "unknown option: rc=$rc out=$out"
fi

run 203.0.113.7 --profile
[ "$rc" = 2 ] && pass "--profile without a value exits 2" || fail "--profile without value: rc=$rc out=$out"

run 'bad;host'
if [ "$rc" = 1 ] && grep -q "host 'bad;host' has characters" <<<"$out"; then
  pass "a host with shell characters is refused"
else
  fail "bad host: rc=$rc out=$out"
fi

run 203.0.113.7 --admin ops
if [ "$rc" = 1 ] && grep -q -- '--admin prompts for the password and stdin is not a terminal' <<<"$out"; then
  pass "--admin without a terminal is refused up-front"
else
  fail "--admin without a tty: rc=$rc out=$out"
fi

if [ "$(id -u)" = 0 ]; then
  echo "skip: running as root, the non-root refusal is not testable here"
else
  run 203.0.113.7 --profile profile-lorehub
  if [ "$rc" = 1 ] && grep -q 'must run as root' <<<"$out"; then
    pass "a non-root run is refused before it touches anything"
  else
    fail "non-root: rc=$rc out=$out"
  fi
fi

grep -qx 'Environment=LORE_ALLOCATOR=system' "$script" \
  && pass "the unit selects the system allocator" || fail "the unit has no LORE_ALLOCATOR=system"

# The tls.sh helpers, sourced the way the installers source them.
SWAROG_INSTALLER=tls-test
# shellcheck source=../lib/env.sh
. "$root/scripts/lib/env.sh"
# shellcheck source=../lib/tls.sh
. "$root/scripts/lib/tls.sh"

expect() { # name got want
  [ "$2" = "$3" ] && pass "$1" || fail "$1: got '$2', want '$3'"
}
expect "connect-to for a name" "$(swarog_readyz_connect_to play.example.com)" "play.example.com:443:127.0.0.1:443"
expect "connect-to for IPv4" "$(swarog_readyz_connect_to 203.0.113.7)" "203.0.113.7:443:127.0.0.1:443"
expect "connect-to for IPv6" "$(swarog_readyz_connect_to 2001:db8::1)" "[2001:db8::1]:443:127.0.0.1:443"
expect "SAN for a name" "$(swarog_tls_san play.example.com)" "DNS:play.example.com"
expect "SAN for IPv4" "$(swarog_tls_san 203.0.113.7)" "IP:203.0.113.7"
expect "SAN for IPv6" "$(swarog_tls_san 2001:db8::1)" "IP:2001:db8::1"

if command -v openssl >/dev/null 2>&1; then
  # Git Bash only: keep "/CN=..." from becoming a Windows path (so the paths
  # below are relative to $tmp), and drop an OPENSSL_CONF that names a missing
  # file. Both are no-ops on Linux.
  export MSYS2_ARG_CONV_EXCL='*'
  if [ -n "${OPENSSL_CONF:-}" ] && [ ! -e "$OPENSSL_CONF" ]; then
    unset OPENSSL_CONF
  fi
  cd "$tmp" || exit 1
  mkdir -p tls
  if swarog_tls_self_signed tls 203.0.113.7 "$(id -u)" 600 >/dev/null; then
    text="$(openssl x509 -in tls/cert.pem -noout -text 2>/dev/null)"
    if grep -q 'IP Address:203.0.113.7' <<<"$text" && grep -q 'CA:FALSE' <<<"$text" && [ -s tls/key.pem ]; then
      pass "self-signed cert has the IP SAN and CA:FALSE"
    else
      fail "self-signed cert content: $text"
    fi
    sum="$(cksum <tls/cert.pem)"
    out="$(swarog_tls_self_signed tls 203.0.113.7 "$(id -u)" 600)"
    if grep -q 'left unchanged' <<<"$out" && [ "$(cksum <tls/cert.pem)" = "$sum" ]; then
      pass "an existing cert is left unchanged"
    else
      fail "re-run over an existing cert: $out"
    fi
  else
    fail "swarog_tls_self_signed failed"
  fi
else
  echo "skip: no openssl, the self-signed recipe is not testable here"
fi

if [ "$failures" -gt 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo "all passed"
