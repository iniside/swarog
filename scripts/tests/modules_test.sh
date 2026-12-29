#!/usr/bin/env bash
# Tests scripts/lib/modules.sh and scripts/lib/env.sh against the real
# cmd/server/Cargo.toml. No cargo, no network; runs in Git Bash and on Linux.
#
#   bash scripts/tests/modules_test.sh
set -uo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
lib="$root/scripts/lib"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
failures=0
fail() { echo "FAIL: $*" >&2; failures=$((failures + 1)); }
pass() { echo "ok: $*"; }

# run_modules args...: runs modules.sh non-interactively; sets out, err, rc.
run_modules() {
  out="$(bash "$lib/modules.sh" "$@" </dev/null 2>"$tmp/err")"
  rc=$?
  err="$(cat "$tmp/err")"
}

# sorted words: a canonical form for comparing module sets.
sorted() { tr ' ' '\n' <<<"$1" | sed '/^$/d' | sort | tr '\n' ' '; }

base="metrics admin gateway accounts apikeys scheduler authz"
modules_of() { sed -n 's/^modules=//p' <<<"$out"; }
features_of() { sed -n 's/^features=//p' <<<"$out"; }

run_modules --profile profile-lorehub
if [ "$rc" = 0 ] && [ "$(features_of)" = profile-lorehub ] \
  && [ "$(sorted "$(modules_of)")" = "$(sorted "$base lorehub review tracker audit notifications webhooks")" ]; then
  pass "profile-lorehub resolves to base + lorehub, review, tracker, audit, notifications, webhooks"
else
  fail "profile-lorehub: rc=$rc out=$out err=$err"
fi

run_modules --profile profile-shop
if [ "$rc" = 0 ] && [ "$(features_of)" = profile-shop ] \
  && [ "$(sorted "$(modules_of)")" = "$(sorted "$base store shipping opinions wishes companies payments subscriptions loyalty giftcards notifications mail erp shop")" ]; then
  pass "profile-shop resolves to base + store + shipping + opinions + wishes + companies + payments + subscriptions + loyalty + giftcards + notifications + mail + erp + shop"
else
  fail "profile-shop: rc=$rc out=$out err=$err"
fi

run_modules --modules review
if [ "$rc" = 0 ] && [ "$(features_of)" = "lorehub,review" ] \
  && [ "$(sorted "$(modules_of)")" = "$(sorted "$base lorehub review")" ]; then
  pass "--modules review pulls in lorehub (and base authz)"
else
  fail "--modules review: rc=$rc out=$out err=$err"
fi

run_modules --modules inventory
if [ "$rc" = 0 ] && [ "$(features_of)" = "config,characters,inventory" ]; then
  pass "--modules inventory pulls in characters and config transitively"
else
  fail "--modules inventory: rc=$rc out=$out err=$err"
fi

run_modules
if [ "$rc" = 0 ] && [ "$(features_of)" = profile-full ] \
  && [ "$(wc -w <<<"$(modules_of)")" -eq 37 ]; then
  pass "no selection and no TTY selects the Cargo default (profile-full, 37 modules)"
else
  fail "default selection: rc=$rc out=$out err=$err"
fi

run_modules --profile profile-game
case " $(modules_of) " in
  *" lorehub "*|*" review "*|*" webui "*) fail "profile-game holds lore, review or webui: $out" ;;
  *" mail "*) [ "$rc" = 0 ] && pass "profile-game: game modules and mail, no lore" || fail "profile-game rc=$rc" ;;
  *) fail "profile-game has no mail: $out" ;;
esac

run_modules --modules nope
if [ "$rc" != 0 ] && [[ "$err" == *"unknown profile or module 'nope'"* ]] && [[ "$err" == *profile-lorehub* ]]; then
  pass "an unknown module exits non-zero and lists the valid names"
else
  fail "unknown module: rc=$rc err=$err"
fi

run_modules --profile profile-nope
if [ "$rc" != 0 ] && [[ "$err" == *"unknown profile 'profile-nope'"* ]]; then
  pass "an unknown profile exits non-zero"
else
  fail "unknown profile: rc=$rc err=$err"
fi

# The reader refuses a [features] section outside the format.
toml="$root/cmd/server/Cargo.toml"
sed 's/^audit = \["dep:audit"\]$/audit = ["dep:audit"] # trailing/' "$toml" >"$tmp/bad1.toml"
sed '/^# desc: a Lore server/d' "$toml" >"$tmp/bad2.toml"
sed 's/^review = \["dep:review", "lorehub"\]$/review = ["dep:review", "lorex"]/' "$toml" >"$tmp/bad3.toml"
for bad in bad1 bad2 bad3; do
  cmp -s "$toml" "$tmp/$bad.toml" && { fail "$bad: the sed did not change Cargo.toml (format drifted?)"; continue; }
  run_modules --cargo-toml "$tmp/$bad.toml" --profile profile-lorehub
  if [ "$rc" != 0 ]; then pass "$bad.toml is refused: $err"; else fail "$bad.toml accepted: $out"; fi
done

# env.sh
# shellcheck source=../lib/modules.sh
. "$lib/modules.sh"
# shellcheck source=../lib/env.sh
. "$lib/env.sh"
SWAROG_INSTALLER=modules_test
swarog_modules_load || { echo "FAIL: swarog_modules_load" >&2; exit 1; }

keys_of() { sed 's/=.*//' "$1" | tr '\n' ' '; }
perm_checked=1
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) perm_checked=0 ;; esac

today_keys="SWAROG_DB_PASSWORD ACCOUNTS_SIGNING_KEK WEBHOOKS_SECRETS_KEK SWAROG_BIND SWAROG_HTTP_PORT TLS_MODE TLS_CERT_PATH TLS_KEY_PATH ACCOUNTS_OIDC_ISSUER LORE_LOGIN_AUDIENCE MAIL_PROVIDER MAIL_FROM ERP_PROVIDER STORE_RETURN_ORIGINS SWAROG_FEATURES "
f="$tmp/full.env"
log="$(swarog_env_write --target compose --file "$f" --host 2001:db8::1 --features profile-full 2>&1)" || fail "compose profile-full write failed: $log"
if [ "$(keys_of "$f")" = "$today_keys" ]; then
  pass "compose profile-full writes today's .env keys, in order, plus SWAROG_FEATURES"
else
  fail "compose keys: $(keys_of "$f")"
fi
swarog_env_get kek "$f" ACCOUNTS_SIGNING_KEK
swarog_env_db_password dbpw "$f" compose
swarog_env_get issuer "$f" ACCOUNTS_OIDC_ISSUER
if [ -n "$kek" ] && [ -n "$dbpw" ] && [[ "$log" != *"$kek"* ]] && [[ "$log" != *"$dbpw"* ]]; then
  pass "secrets are in the file and not in the writer's output"
else
  fail "secret leak or missing secret: log=$log"
fi
[ "$issuer" = "https://[2001:db8::1]/accounts/oidc" ] && pass "an IPv6 host is bracketed in URLs" || fail "issuer=$issuer"
swarog_env_get origins "$f" STORE_RETURN_ORIGINS
[ "$origins" = "https://[2001:db8::1]" ] && pass "the store's return origin is the host's https origin" || fail "origins=$origins"
if [ "$perm_checked" = 1 ]; then
  [ "$(stat -c %a "$f")" = 600 ] && pass "env file mode 600" || fail "mode $(stat -c %a "$f")"
else
  echo "skip: file mode (not enforced by this filesystem)"
fi
before="$(cat "$f")"
log="$(swarog_env_write --target compose --file "$f" --host other --features profile-lorehub 2>&1)"
if [ "$(cat "$f")" = "$before" ] && [[ "$log" == *"exists, left unchanged"* ]]; then
  pass "an existing env file is never overwritten"
else
  fail "existing file rewritten: $log"
fi

f="$tmp/olderp.env"
swarog_env_write --target compose --file "$f" --host e.example --features profile-full >/dev/null 2>&1
grep -v '^ERP_PROVIDER=' "$f" >"$f.old" && mv "$f.old" "$f"
log="$(swarog_env_write --target compose --file "$f" --host e.example --features profile-full 2>&1)"
if [ "$(grep -c '^ERP_PROVIDER=' "$f")" = 1 ] && grep -qx 'ERP_PROVIDER=fake' "$f" && [[ "$log" == *"ERP_PROVIDER=fake added"* ]]; then
  pass "an existing profile-full env file without ERP_PROVIDER gets ERP_PROVIDER=fake"
else
  fail "ERP_PROVIDER not appended: log=$log keys=$(keys_of "$f")"
fi
oldsum="$(cksum <"$f")"
swarog_env_write --target compose --file "$f" --host e.example --features profile-full >/dev/null 2>&1
[ "$(cksum <"$f")" = "$oldsum" ] && pass "an existing ERP_PROVIDER is kept on the next run" \
  || fail "ERP_PROVIDER changed on a second run"

f="$tmp/oldstore.env"
swarog_env_write --target compose --file "$f" --host s.example --features profile-shop >/dev/null 2>&1
grep -v '^STORE_RETURN_ORIGINS=' "$f" >"$f.old" && mv "$f.old" "$f"
log="$(swarog_env_write --target compose --file "$f" --host s.example --features profile-shop 2>&1)"
if [ "$(grep -c '^STORE_RETURN_ORIGINS=' "$f")" = 1 ] && grep -qx 'STORE_RETURN_ORIGINS=https://s.example' "$f" \
  && [[ "$log" == *"STORE_RETURN_ORIGINS=https://s.example added"* ]]; then
  pass "an existing profile-shop env file without STORE_RETURN_ORIGINS gets the host's origin"
else
  fail "STORE_RETURN_ORIGINS not appended: log=$log keys=$(keys_of "$f")"
fi

f="$tmp/oldmail.env"
swarog_env_write --target compose --file "$f" --host s.example --features profile-shop >/dev/null 2>&1
grep -v '^MAIL_' "$f" >"$f.old" && mv "$f.old" "$f"
swarog_env_write --target compose --file "$f" --host s.example --features profile-shop >/dev/null 2>&1
swarog_env_write --target compose --file "$f" --host s.example --features profile-shop >/dev/null 2>&1
if [ "$(grep '^MAIL_' "$f")" = "$(printf 'MAIL_PROVIDER=log\nMAIL_FROM=noreply@localhost')" ]; then
  pass "an existing profile-shop env file without MAIL_* gets the log provider, once"
else
  fail "MAIL_* not appended: keys=$(keys_of "$f")"
fi
grep -v '^MAIL_FROM=' "$f" | sed 's/^MAIL_PROVIDER=.*/MAIL_PROVIDER=smtp/' >"$f.old" && mv "$f.old" "$f"
before="$(cat "$f")"
swarog_env_write --target compose --file "$f" --host s.example --features profile-shop >/dev/null 2>&1
[ "$(cat "$f")" = "$before" ] && pass "a chosen MAIL_PROVIDER is left alone" || fail "MAIL_* changed beside a chosen provider"

f="$tmp/lore.env"
swarog_env_write --target compose --file "$f" --host lore.example --features profile-lorehub >/dev/null 2>&1
if grep -q '^LORE_LOGIN_AUDIENCE=' "$f" && ! grep -q '^MAIL_' "$f" && grep -qx 'SWAROG_FEATURES=profile-lorehub' "$f"; then
  pass "profile-lorehub: LORE_LOGIN_AUDIENCE, no MAIL_*"
else
  fail "profile-lorehub env: $(keys_of "$f")"
fi

f="$tmp/game.env"
swarog_env_write --target compose --file "$f" --host g.example --features profile-game >/dev/null 2>&1
if grep -q '^MAIL_PROVIDER=' "$f" && ! grep -q '^LORE_' "$f" && ! grep -q '^LOREHUB_' "$f"; then
  pass "profile-game: MAIL_*, no LORE_* or LOREHUB_*"
else
  fail "profile-game env: $(keys_of "$f")"
fi

f="$tmp/etc/swarog/swarog.env"
swarog_env_write --target native --file "$f" --host 203.0.113.7 --features profile-lorehub >/dev/null 2>&1
native_keys="DATABASE_URL ACCOUNTS_SIGNING_KEK WEBHOOKS_SECRETS_KEK PORT CLIENT_EDGE_ADDR DATABASE_POOL_MAX_CONNECTIONS ACME_CACHE_DIR TLS_MODE TLS_CERT_PATH TLS_KEY_PATH ACCOUNTS_OIDC_ISSUER LORE_LOGIN_AUDIENCE SWAROG_FEATURES "
swarog_env_db_password dbpw "$f" native
swarog_env_get tlscert "$f" TLS_CERT_PATH
if [ "$(keys_of "$f")" = "$native_keys" ] && [[ "$dbpw" =~ ^[0-9a-f]{48}$ ]] && [ "$tlscert" = /etc/swarog/tls/cert.pem ]; then
  pass "native target: inline compose keys, /etc/swarog/tls paths, db password readable"
else
  fail "native env: keys=$(keys_of "$f") pw-shape-ok=$([[ "$dbpw" =~ ^[0-9a-f]{48}$ ]] && echo y || echo n)"
fi

# The profile rule.
old="$tmp/old.env"
printf 'SWAROG_DB_PASSWORD=x\nACCOUNTS_SIGNING_KEK=y\n' >"$old"
swarog_env_check_features "$old" profile-full 2>/dev/null && pass "no SWAROG_FEATURES means profile-full" || fail "old .env refused for profile-full"
if swarog_env_check_features "$old" profile-lorehub 2>"$tmp/err"; then
  fail "old .env accepted profile-lorehub"
else
  grep -q 'set SWAROG_FEATURES in' "$tmp/err" && pass "a different selection is refused with the edit instruction" || fail "refusal text: $(cat "$tmp/err")"
fi
swarog_env_check_features "$tmp/lore.env" "audit,lorehub,notifications,review,tracker,webhooks" 2>/dev/null && pass "the same module set under another spelling passes" || fail "lore set spelled as modules refused"
swarog_env_check_features "$tmp/none.env" profile-game && pass "a missing env file passes the rule" || fail "missing file refused"

swarog_select --recorded "lorehub,review" </dev/null
[ "$SWAROG_FEATURES" = "lorehub,review" ] && pass "--recorded selects the recorded features" || fail "--recorded gave $SWAROG_FEATURES"

# A file that appears between the existence check and the write (here created
# by the url_host call that sits between them) fails the write: noclobber.
f="$tmp/race.env"
eval "orig_$(declare -f swarog_url_host)"
swarog_url_host() { echo "planted" >"$f"; orig_swarog_url_host "$@"; }
log="$(swarog_env_write --target compose --file "$f" --host r.example --features profile-lorehub 2>&1)"
race_rc=$?
eval "$(declare -f orig_swarog_url_host | sed '1s/orig_swarog_url_host/swarog_url_host/')"
if [ "$race_rc" != 0 ] && [[ "$log" != *"wrote"* ]] && [ "$(cat "$f")" = planted ]; then
  pass "a file appearing before the write fails it: non-zero, no 'wrote', file untouched"
else
  fail "race: rc=$race_rc log=$log content=$(cat "$f")"
fi

# Names are validated before any expansion: '*' never globs into file names.
here="$PWD"
cd "$tmp"
run_modules --modules '*'
cd "$here"
if [ "$rc" != 0 ] && [[ "$err" == *"'*' is not a profile or module name"* ]]; then
  pass "--modules '*' is refused as a name, not globbed"
else
  fail "--modules '*': rc=$rc err=$err"
fi
run_modules --modules 'Lore'
[ "$rc" != 0 ] && [[ "$err" == *"'Lore' is not a profile or module name"* ]] \
  && pass "a malformed name is refused" || fail "--modules Lore: rc=$rc err=$err"
run_modules --modules ''
[ "$rc" = 0 ] && [ "$(features_of)" = "" ] && [ "$(sorted "$(modules_of)")" = "$(sorted "$base")" ] \
  && pass "--modules '' builds the base only (empty closure under set -u)" || fail "--modules '': rc=$rc out=$out err=$err"

# docker-install.sh: the selection it builds, against stub docker/curl/openssl.
# run_install dir args...: copies the installer into dir and runs it there with
# stdin closed; the stub docker logs the SWAROG_FEATURES each compose build saw.
run_install() {
  local dir="$1"; shift
  mkdir -p "$dir/scripts/lib" "$dir/cmd/server" "$dir/tls" "$tmp/bin"
  cp "$root/scripts/docker-install.sh" "$dir/scripts/"
  cp "$lib/modules.sh" "$lib/env.sh" "$lib/tls.sh" "$dir/scripts/lib/"
  cp "$root/cmd/server/Cargo.toml" "$dir/cmd/server/"
  : >"$dir/tls/cert.pem"; : >"$dir/tls/key.pem"
  printf '#!/bin/sh\n[ "$2" = build ] && echo "build SWAROG_FEATURES=$SWAROG_FEATURES" >>"%s/docker.log"\nexit 0\n' "$dir" >"$tmp/bin/docker"
  printf '#!/bin/sh\nexit 0\n' >"$tmp/bin/curl"
  printf '#!/bin/sh\nexit 0\n' >"$tmp/bin/openssl"
  chmod +x "$tmp/bin/docker" "$tmp/bin/curl" "$tmp/bin/openssl"
  rm -f "$dir/docker.log"
  PATH="$tmp/bin:$PATH" bash "$dir/scripts/docker-install.sh" 203.0.113.9 "$@" </dev/null >"$tmp/out" 2>&1
  rc=$?
  built="$(cat "$dir/docker.log" 2>/dev/null)"
}

run_install "$tmp/d1"
swarog_env_get recorded "$tmp/d1/.env" SWAROG_FEATURES
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=profile-full" ] && [ "$recorded" = profile-full ] \
  && pass "docker-install: no flags, no .env, no TTY builds and records profile-full" \
  || fail "docker-install default: rc=$rc built=$built recorded=$recorded $(cat "$tmp/out")"

run_install "$tmp/d2" --profile profile-lorehub
swarog_env_get recorded "$tmp/d2/.env" SWAROG_FEATURES
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=profile-lorehub" ] && [ "$recorded" = profile-lorehub ] \
  && pass "docker-install --profile profile-lorehub builds and records it" \
  || fail "docker-install --profile: rc=$rc built=$built recorded=$recorded $(cat "$tmp/out")"

run_install "$tmp/d2"
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=profile-lorehub" ] \
  && pass "docker-install re-run without flags builds the selection .env records" \
  || fail "docker-install re-run: rc=$rc built=$built $(cat "$tmp/out")"

run_install "$tmp/d2" --profile profile-game
[ "$rc" != 0 ] && [ -z "$built" ] && grep -q 'set SWAROG_FEATURES in' "$tmp/out" \
  && pass "docker-install refuses a selection .env does not record, before building, with the edit instruction" \
  || fail "docker-install mismatch: rc=$rc built=$built $(cat "$tmp/out")"

run_install "$tmp/d2" --modules review,tracker,audit,notifications,webhooks
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=audit,notifications,lorehub,review,tracker,webhooks" ] \
  && pass "docker-install --modules with the recorded module set builds its closure" \
  || fail "docker-install --modules: rc=$rc built=$built $(cat "$tmp/out")"

# The base-only selection is recorded as an empty value, not as absent.
recorded=unset
run_install "$tmp/d4" --modules ''
swarog_env_get recorded "$tmp/d4/.env" SWAROG_FEATURES
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=" ] && grep -qx 'SWAROG_FEATURES=' "$tmp/d4/.env" \
  && pass "docker-install --modules '' builds and records an empty SWAROG_FEATURES" \
  || fail "docker-install base only: rc=$rc built=$built recorded=$recorded $(cat "$tmp/out")"

run_install "$tmp/d4"
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=" ] \
  && pass "docker-install re-run of a base-only .env builds the base only" \
  || fail "docker-install base-only re-run: rc=$rc built=$built $(cat "$tmp/out")"

# compose.yaml: an empty SWAROG_FEATURES is the base only, an unset one is
# profile-full. docker compose config needs no daemon; skipped without compose.
if docker compose version >/dev/null 2>&1; then
  mkdir -p "$tmp/c"
  cp "$root/compose.yaml" "$tmp/c/"
  arg_empty="$(cd "$tmp/c" && SWAROG_FEATURES= docker compose -p swarogtest config 2>&1 | grep 'SWAROG_FEATURES:')"
  arg_unset="$(cd "$tmp/c" && env -u SWAROG_FEATURES docker compose -p swarogtest config 2>&1 | grep 'SWAROG_FEATURES:')"
  [[ "$arg_empty" =~ ^\ *SWAROG_FEATURES:\ \"\"$ ]] && [[ "$arg_unset" =~ ^\ *SWAROG_FEATURES:\ profile-full$ ]] \
    && pass "compose: empty SWAROG_FEATURES builds the base only, unset builds profile-full" \
    || fail "compose build arg: empty=[$arg_empty] unset=[$arg_unset]"
else
  echo "skip: docker compose not available"
fi

mkdir -p "$tmp/d3"
cp "$old" "$tmp/d3/.env"
run_install "$tmp/d3"
[ "$rc" = 0 ] && [ "$built" = "build SWAROG_FEATURES=profile-full" ] \
  && pass "docker-install: an .env without SWAROG_FEATURES builds profile-full" \
  || fail "docker-install old .env: rc=$rc built=$built $(cat "$tmp/out")"

run_install "$tmp/d5" --admin ops
[ "$rc" = 1 ] && [ -z "$built" ] && [ ! -e "$tmp/d5/.env" ] \
  && grep -q -- '--admin prompts for the password and stdin is not a terminal' "$tmp/out" \
  && pass "docker-install --admin without a terminal is refused before the build" \
  || fail "docker-install --admin no tty: rc=$rc built=$built $(cat "$tmp/out")"

if [ "$failures" -gt 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo "all passed"
