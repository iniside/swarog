#!/usr/bin/env bash
# Tests the argument handling of scripts/native-install.sh: everything it checks
# before it needs root. No root, no systemd, no cargo; runs in Git Bash and on Linux.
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

if [ "$(id -u)" = 0 ]; then
  echo "skip: running as root, the non-root refusal is not testable here"
else
  run 203.0.113.7 --profile profile-lore
  if [ "$rc" = 1 ] && grep -q 'must run as root' <<<"$out"; then
    pass "a non-root run is refused before it touches anything"
  else
    fail "non-root: rc=$rc out=$out"
  fi
fi

if [ "$failures" -gt 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo "all passed"
