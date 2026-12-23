#!/usr/bin/env bash
# Tests scripts/lore-install.sh (its argument handling before root) and the
# helpers it uses from scripts/lib/{env,portal,proxy}.sh. No root, no systemd,
# no cargo, no network; runs in Git Bash and on Linux.
#
#   bash scripts/tests/lore_install_test.sh
set -uo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
lib="$root/scripts/lib"
script="$root/scripts/lore-install.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
failures=0
fail() { echo "FAIL: $*" >&2; failures=$((failures + 1)); }
pass() { echo "ok: $*"; }
expect() { # name got want
  [ "$2" = "$3" ] && pass "$1" || fail "$1: got '$2', want '$3'"
}

# run args...: runs the installer with stdin closed; sets out, rc.
run() {
  out="$(bash "$script" "$@" </dev/null 2>&1)"
  rc=$?
}

run --help
if [ "$rc" = 2 ] && grep -q -- '--swarog-domain d' <<<"$out" && grep -q -- '--lore-clone-host h' <<<"$out" && grep -q -- '--database-url u' <<<"$out"; then
  pass "--help prints the usage and exits 2"
else
  fail "--help: rc=$rc out=$out"
fi
run --bogus
if [ "$rc" = 2 ] && grep -q 'unknown argument --bogus' <<<"$out"; then
  pass "an unknown argument exits 2 and names it"
else
  fail "unknown argument: rc=$rc out=$out"
fi
run --swarog-domain
[ "$rc" = 2 ] && pass "a flag without a value exits 2" || fail "flag without value: rc=$rc out=$out"
run --lore-clone-host
[ "$rc" = 2 ] && pass "--lore-clone-host without a value exits 2" || fail "--lore-clone-host: rc=$rc out=$out"
run --default-global-role
[ "$rc" = 2 ] && pass "--default-global-role without a value exits 2" || fail "--default-global-role: rc=$rc out=$out"
run --admin ops
if [ "$rc" = 1 ] && grep -q -- '--admin prompts for the password and stdin is not a terminal' <<<"$out"; then
  pass "--admin without a terminal is refused up-front"
else
  fail "--admin without a tty: rc=$rc out=$out"
fi
if [ "$(id -u)" = 0 ]; then
  echo "skip: running as root, the non-root refusal is not testable here"
else
  run --swarog-domain s.example --lore-domain l.example
  if [ "$rc" = 1 ] && grep -q 'must run as root' <<<"$out"; then
    pass "a non-root run is refused before it touches anything"
  else
    fail "non-root: rc=$rc out=$out"
  fi
fi

# shellcheck source=../lib/modules.sh
. "$lib/modules.sh"
# shellcheck source=../lib/env.sh
. "$lib/env.sh"
# shellcheck source=../lib/portal.sh
. "$lib/portal.sh"
# shellcheck source=../lib/proxy.sh
. "$lib/proxy.sh"
# shellcheck source=../lib/tracker.sh
. "$lib/tracker.sh"
SWAROG_INSTALLER=lore_install_test
perm_checked=1
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) perm_checked=0 ;; esac
keys_of() { sed 's/=.*//' "$1" | tr '\n' ' '; }

# The loreserver host: the root domains and the clone host come from it.
h=""
swarog_grpc_url_host h https://159.69.137.186:41339 && expect "gRPC URL host with a port" "$h" 159.69.137.186
h=""
swarog_grpc_url_host h http://lore.example/ && expect "gRPC URL host with a path" "$h" lore.example
h=""
h=""
swarog_grpc_url_host h https://Lore.Example:41339 && expect "gRPC URL host is lowercased" "$h" lore.example
for bad in lore://x.example:41339 https://u:p@x.example x.example:41339 'https://x;y.example' \
  'https://[2001:db8::7]:41339' https://x_y.example https://-x.example https://x..example; do
  if swarog_grpc_url_host h "$bad" 2>/dev/null; then
    fail "gRPC URL '$bad' was accepted"
  else
    pass "gRPC URL '$bad' is refused"
  fi
done
# The server's root-domain rule (authzapi::root_domain_refusal).
long_label="$(printf 'a%.0s' $(seq 64))"
for good in swarog.example 159.69.137.186 a-b.c0.example localhost "$(printf 'a%.0s' $(seq 63)).example"; do
  swarog_root_domain_ok "$good" && pass "root domain '$good' passes" || fail "root domain '$good' was refused"
done
for bad in Swarog.Example "" .example example. a..example -a.example a-.example a_b.example 2001:db8::7 \
  "$long_label.example" "$(printf 'a.%.0s' $(seq 127))a"; do
  if swarog_root_domain_ok "$bad"; then
    fail "root domain '$bad' passed"
  else
    pass "root domain '$bad' is refused"
  fi
done
u=""
swarog_lower_url_authority u HTTPS://Lore.Example:41339/Path && expect "URL authority lowercased, path kept" "$u" \
  https://lore.example:41339/Path
swarog_lower_url_authority u Lore.Example:41339 && expect "a value without :// is kept" "$u" Lore.Example:41339

# The host firewall: active firewalld or ufw must have TCP 80 and 443 open.
fw_state=1 fw_open="" ufw_status=""
firewall-cmd() {
  case "$1" in
    --state) return "$fw_state" ;;
    --query-service=*|--query-port=*) [[ " $fw_open " == *" ${1#--query-*=} "* ]] ;;
    *) return 1 ;;
  esac
}
ufw() { [ -n "$ufw_status" ] && printf '%s\n' "$ufw_status"; }
fw_case() { # name want(0|1) [stderr substring]
  local log rc=0
  log="$(swarog_firewall_open_for_caddy 2>&1)" || rc=$?
  if [ "$rc" = "$2" ] && [[ "$log" == *"${3:-}"* ]]; then pass "$1"; else fail "$1: rc $rc, $log"; fi
}
fw_case "no active firewall passes" 0
fw_state=0
fw_case "firewalld with 80 and 443 closed is refused with the advice" 1 "firewall-cmd --permanent --add-service=http"
fw_open="http 443/tcp"
fw_case "firewalld with http and 443/tcp open passes" 0
fw_open="http"
fw_case "firewalld with only http open names 443" 1 "TCP 443 is closed"
fw_state=1
ufw_status="Status: inactive"
fw_case "inactive ufw passes" 0
ufw_status="$(printf 'Status: active\nDefault: deny (incoming), allow (outgoing)\n\nTo  Action  From\n22/tcp  ALLOW IN  Anywhere\n80/udp  ALLOW IN  Anywhere')"
fw_case "ufw without 80/tcp and 443 is refused with the advice" 1 "ufw allow 80/tcp"
ufw_status="$(printf 'Status: active\nDefault: deny (incoming), allow (outgoing)\n\nTo  Action  From\n80,443/tcp  ALLOW IN  Anywhere')"
fw_case "ufw with 80,443/tcp passes" 0
ufw_status="$(printf 'Status: active\nDefault: deny (incoming), allow (outgoing)\n\nTo  Action  From\n80  ALLOW IN  Anywhere\n400:500/tcp  ALLOW IN  Anywhere')"
fw_case "ufw with 80 and a range holding 443 passes" 0
ufw_status="$(printf 'Status: active\nDefault: allow (incoming), allow (outgoing)')"
fw_case "ufw allowing all incoming passes" 0
unset -f firewall-cmd ufw

expect "root domains: Swarog's name and the loreserver host" \
  "$(swarog_proxied_lore_env swarog.example 159.69.137.186 | sed -n 's/^LORE_ROOT_DOMAINS=//p')" \
  "swarog.example,159.69.137.186"
expect "root domains: one entry when the loreserver host is Swarog's name" \
  "$(swarog_proxied_lore_env swarog.example swarog.example | sed -n 's/^LORE_ROOT_DOMAINS=//p')" "swarog.example"
expect "clone host: equals Swarog's name when lore_host == swarog_domain" \
  "$(swarog_proxied_lore_env swarog.example swarog.example | sed -n 's/^LOREHUB_CLONE_HOST=//p')" "swarog.example"
expect "clone host is the loreserver host" \
  "$(swarog_proxied_lore_env swarog.example 159.69.137.186 | sed -n 's/^LOREHUB_CLONE_HOST=//p')" "159.69.137.186"

# swarog.env: behind the proxy, written once.
f="$tmp/etc/swarog.env"
dsn='postgres://swarog:pw0rd@127.0.0.1:5432/swarog?sslmode=disable'
log="$(swarog_env_write_proxied --file "$f" --swarog-domain swarog.example --lore-host 159.69.137.186 \
  --database-url "$dsn" 2>&1)" || fail "swarog_env_write_proxied failed: $log"
want_keys="DATABASE_URL ACCOUNTS_SIGNING_KEK WEBHOOKS_SECRETS_KEK PORT CLIENT_EDGE_ADDR TRUSTED_PROXY_CIDRS ACCOUNTS_OIDC_ISSUER LORE_LOGIN_AUDIENCE LORE_AUDIENCE LORE_RESOURCE_TEMPLATE LORE_ROOT_DOMAINS LOREHUB_CLONE_HOST ADMIN_DEPLOYMENT_NAME SWAROG_FEATURES "
expect "swarog.env keys, in order, and no TLS_*" "$(keys_of "$f")" "$want_keys"
want_values="DATABASE_URL=$dsn
PORT=127.0.0.1:8080
CLIENT_EDGE_ADDR=127.0.0.1:9100
TRUSTED_PROXY_CIDRS=127.0.0.1/32,::1/128
ACCOUNTS_OIDC_ISSUER=https://swarog.example/accounts/oidc
LORE_LOGIN_AUDIENCE=lore-cli
LORE_AUDIENCE=https://swarog.example/lore
LORE_RESOURCE_TEMPLATE=https://swarog.example/lore/repo/{id}
LORE_ROOT_DOMAINS=swarog.example,159.69.137.186
LOREHUB_CLONE_HOST=159.69.137.186
ADMIN_DEPLOYMENT_NAME=swarog.example
SWAROG_FEATURES=profile-lorehub"
expect "swarog.env values" "$(grep -v '^ACCOUNTS_SIGNING_KEK=\|^WEBHOOKS_SECRETS_KEK=' "$f")" "$want_values"
kek=""
swarog_env_get kek "$f" ACCOUNTS_SIGNING_KEK
if [ -n "$kek" ] && [[ "$log" != *"$kek"* ]] && [[ "$log" != *pw0rd* ]]; then
  pass "the KEK is generated into the file and no secret is in the writer's output"
else
  fail "KEK missing or a secret leaked: log=$log"
fi
if [ "$perm_checked" = 1 ]; then
  expect "swarog.env mode 600" "$(stat -c %a "$f")" 600
else
  echo "skip: file mode (not enforced by this filesystem)"
fi
sum="$(cksum <"$f")"
log="$(swarog_env_write_proxied --file "$f" --swarog-domain other.example --lore-host 198.51.100.1 \
  --database-url postgres://x@y/z 2>&1)"
if [ "$(cksum <"$f")" = "$sum" ] && [[ "$log" == *"exists, left unchanged"* ]]; then
  pass "an existing swarog.env is left untouched"
else
  fail "existing swarog.env rewritten: $log"
fi
# A swarog.env from before webhooks gets a key appended once and keeps it on the next run.
old="$tmp/etc/old-swarog.env"
grep -v '^WEBHOOKS_SECRETS_KEK=' "$f" >"$old"
log="$(swarog_env_write_proxied --file "$old" --swarog-domain swarog.example --lore-host 159.69.137.186 \
  --database-url "$dsn" 2>&1)" || fail "swarog_env_write_proxied on an old env failed: $log"
wk=""
swarog_env_get wk "$old" WEBHOOKS_SECRETS_KEK
if [ -n "$wk" ] && [ "$(printf %s "$wk" | base64 -d | wc -c)" = 32 ] && [[ "$log" != *"$wk"* ]]; then
  pass "an old swarog.env gets a 32-byte WEBHOOKS_SECRETS_KEK and the key is not printed"
else
  fail "no usable WEBHOOKS_SECRETS_KEK appended: wk=$wk log=$log"
fi
oldsum="$(cksum <"$old")"
swarog_env_write_proxied --file "$old" --swarog-domain swarog.example --lore-host 159.69.137.186 \
  --database-url "$dsn" >/dev/null 2>&1
[ "$(cksum <"$old")" = "$oldsum" ] && pass "the appended WEBHOOKS_SECRETS_KEK is kept on the next run" \
  || fail "WEBHOOKS_SECRETS_KEK changed on a second run"
swarog_env_check_proxied "$f" swarog.example 159.69.137.186 2>/dev/null \
  && pass "the same answers pass the swarog.env check" || fail "same answers refused"
swarog_env_check_proxied "$tmp/none.env" a.example b.example \
  && pass "no swarog.env passes the check" || fail "missing swarog.env refused"
log="$(swarog_env_check_proxied "$f" swarog2.example 159.69.137.186 2>&1)"
if [ $? = 1 ] && [[ "$log" == *"ACCOUNTS_OIDC_ISSUER=https://swarog.example/accounts/oidc"* ]] \
  && [[ "$log" == *"drop and recreate the database"* ]] && [ "$(cksum <"$f")" = "$sum" ]; then
  pass "a changed Swarog domain against swarog.env is refused with the wipe advice"
else
  fail "changed Swarog domain: $log"
fi
log="$(swarog_env_check_proxied "$f" swarog.example 198.51.100.1 2>&1)"
if [ $? = 1 ] && [[ "$log" == *"LOREHUB_CLONE_HOST=159.69.137.186"* ]]; then
  pass "a changed loreserver host against swarog.env is refused"
else
  fail "changed loreserver host: $log"
fi

# swarog.env when lore_host == swarog_domain.
fsame="$tmp/etc/swarog-same.env"
swarog_env_write_proxied --file "$fsame" --swarog-domain swarog.example --lore-host swarog.example \
  --database-url "$dsn" >/dev/null 2>&1 || fail "swarog_env_write_proxied (same host) failed"
expect "same-host swarog.env LORE_ROOT_DOMAINS" \
  "$(sed -n 's/^LORE_ROOT_DOMAINS=//p' "$fsame")" "swarog.example"
expect "same-host swarog.env LOREHUB_CLONE_HOST" \
  "$(sed -n 's/^LOREHUB_CLONE_HOST=//p' "$fsame")" "swarog.example"
swarog_env_check_proxied "$fsame" swarog.example swarog.example 2>/dev/null \
  && pass "same-host swarog.env passes check" || fail "same-host swarog.env check refused"
log="$(swarog_env_check_proxied "$fsame" swarog.example 159.69.137.186 2>&1)"
if [ $? = 1 ] && [[ "$log" == *"LOREHUB_CLONE_HOST=swarog.example"* ]]; then
  pass "changed clone host against same-host swarog.env is refused"
else
  fail "changed clone host against same-host swarog.env: $log"
fi

# install.conf: the recorded answers.
c="$tmp/etc/install.conf"
swarog_install_conf swarog.example lore.example https://159.69.137.186:41339 /root/ca.pem "" | swarog_write_private "$c"
if grep -q '^LORE_CLONE_HOST=' "$c"; then
  fail "5-arg swarog_install_conf emitted LORE_CLONE_HOST"
else
  pass "5-arg swarog_install_conf omits LORE_CLONE_HOST"
fi
swarog_check_answers "$c" swarog.example lore.example https://159.69.137.186:41339 2>/dev/null \
  && pass "the recorded answers pass" || fail "recorded answers refused"
swarog_check_answers "$c" swarog.example lore.example https://159.69.137.186:41339 159.69.137.186 2>/dev/null \
  && pass "legacy install.conf without LORE_CLONE_HOST passes when lore_host matches LORE_GRPC_URL host" \
  || fail "legacy install.conf matching lore_host refused"
log="$(swarog_check_answers "$c" swarog.example lore.example https://159.69.137.186:41339 swarog.example 2>&1)"
[ $? = 1 ] && [[ "$log" == *"LORE_GRPC_URL=https://159.69.137.186:41339"* ]] \
  && pass "legacy install.conf without LORE_CLONE_HOST refuses mismatched lore_host" \
  || fail "legacy install.conf mismatched lore_host: $log"
log="$(swarog_check_answers "$c" swarog.example lore2.example https://159.69.137.186:41339 2>&1)"
[ $? = 1 ] && [[ "$log" == *"LORE_DOMAIN=lore.example"* ]] \
  && pass "a changed portal domain is refused" || fail "changed portal domain: $log"
log="$(swarog_check_answers "$c" swarog.example lore.example https://159.69.137.186:41340 2>&1)"
[ $? = 1 ] && pass "a changed gRPC URL is refused" || fail "changed gRPC URL: $log"

c2="$tmp/etc/install-clone.conf"
swarog_install_conf swarog.example lore.example http://127.0.0.1:41337 "" "" swarog.example | swarog_write_private "$c2"
expect "6-arg swarog_install_conf records LORE_CLONE_HOST" \
  "$(sed -n 's/^LORE_CLONE_HOST=//p' "$c2")" "swarog.example"
swarog_check_answers "$c2" swarog.example lore.example http://127.0.0.1:41337 swarog.example 2>/dev/null \
  && pass "explicit LORE_CLONE_HOST passes when matching" || fail "explicit LORE_CLONE_HOST matching refused"
log="$(swarog_check_answers "$c2" swarog.example lore.example http://127.0.0.1:41337 127.0.0.1 2>&1)"
[ $? = 1 ] && [[ "$log" == *"LORE_CLONE_HOST=swarog.example"* ]] \
  && pass "explicit LORE_CLONE_HOST refuses changed clone host" || fail "explicit LORE_CLONE_HOST changed: $log"

# The answers: flag, else recorded, else a terminal, else refused.
a=""
swarog_resolve_answer a "--lore-domain" given.example recorded.example </dev/null && expect "a flag wins" "$a" given.example
a=""
swarog_resolve_answer a "--lore-domain" "" recorded.example </dev/null && expect "the recorded answer is reused" "$a" recorded.example
a=""
log="$(swarog_resolve_answer a "--lore-grpc-url" "" "" </dev/null 2>&1)"
if [ $? = 1 ] && [[ "$log" == *"--lore-grpc-url is required and stdin is not a terminal"* ]]; then
  pass "a missing required answer without a terminal is refused"
else
  fail "missing answer without a tty: $log"
fi

# The portal's API key role: an existing role's stored policy is read from
# apikeysctl's stored_policy= line (tools/apikeysctl's tests pin it) and
# compared as a set.
printf 'role lore-portal created with policy a.b\n' >"$tmp/out"
if swarog_env_get p "$tmp/out" stored_policy; then fail "a created role reports a kept policy"; else pass "a created role reports no kept policy"; fi
printf 'role lore-portal exists; its stored policy full is kept\nstored_policy=full\n' >"$tmp/out"
p=""
swarog_env_get p "$tmp/out" stored_policy && expect "an existing role's kept policy" "$p" full \
  || fail "an existing role's kept policy was not read"
swarog_policy_same "lorehub.list,lorehub.create" "lorehub.create,lorehub.list" && pass "policies in another order are the same" \
  || fail "policies in another order differ"
if swarog_policy_same "full" "$SWAROG_PORTAL_API_POLICY"; then fail "full equals the portal policy"; else pass "full is not the portal policy"; fi
if swarog_policy_same "lorehub.list" "lorehub.list,lorehub.create"; then fail "a narrower policy equals a wider one"; else pass "a narrower policy differs"; fi

# swarog_portal_role_policy against an apikeysctl stub that records its argv:
# set-policy runs only for a role holding another policy, and its failure fails
# the step.
stub_rc=0
apikeysctl_stub() { printf '%s\n' "$@" >"$tmp/argv"; return "$stub_rc"; }
role_policy() { # output-text; sets log, rc
  rm -f "$tmp/argv"
  printf '%s' "$1" >"$tmp/out"
  log="$(swarog_portal_role_policy "$tmp/out" lore-portal "$SWAROG_PORTAL_API_POLICY" apikeysctl_stub 2>&1)"
  rc=$?
}
role_policy $'role lore-portal created with policy p\n'
if [ "$rc" = 0 ] && [ ! -e "$tmp/argv" ]; then pass "a created role is not set"; else fail "a created role: rc $rc, $log"; fi
role_policy "stored_policy=$SWAROG_PORTAL_API_POLICY"$'\n'
if [ "$rc" = 0 ] && [ ! -e "$tmp/argv" ]; then pass "a role with the portal's policy is kept"; else fail "a kept role: rc $rc, $log"; fi
role_policy $'stored_policy=full\n'
want="$(printf '%s\n' set-policy --name lore-portal --from full --policy "$SWAROG_PORTAL_API_POLICY")"
expect "a role with another policy is set to the portal's" "$rc $(cat "$tmp/argv" 2>/dev/null)" "0 $want"
stub_rc=3
role_policy $'stored_policy=full\n'
if [ "$rc" = 1 ] && [[ "$log" == *"apikeysctl set-policy lore-portal failed (exit 3)"* ]]; then
  pass "a failed set-policy fails the step"
else
  fail "a failed set-policy: rc $rc, $log"
fi
stub_rc=0

# The tracker CLI's role: the same settling under its own name and policy, which
# names the six accounts agent ops, no public read and no op twice
# (tools/apikeysctl's tests check it against the contracts).
rm -f "$tmp/argv"
printf 'stored_policy=%s\n' "$SWAROG_PORTAL_API_POLICY" >"$tmp/out"
log="$(swarog_portal_role_policy "$tmp/out" tracker "$SWAROG_TRACKER_API_POLICY" apikeysctl_stub 2>&1)"
rc=$?
want="$(printf '%s\n' set-policy --name tracker --from "$SWAROG_PORTAL_API_POLICY" --policy "$SWAROG_TRACKER_API_POLICY")"
expect "a tracker role holding another policy is set to the tracker's" "$rc $(cat "$tmp/argv" 2>/dev/null)" "0 $want"
rm -f "$tmp/argv"
printf 'stored_policy=%s\n' "$SWAROG_TRACKER_API_POLICY" >"$tmp/out"
log="$(swarog_portal_role_policy "$tmp/out" tracker "$SWAROG_TRACKER_API_POLICY" apikeysctl_stub 2>&1)"
if [ "$?" = 0 ] && [ ! -e "$tmp/argv" ]; then pass "a tracker role with its policy is kept"; else fail "a kept tracker role: $log"; fi
tracker_ops="$(tr ',' '\n' <<<"$SWAROG_TRACKER_API_POLICY")"
expect "the tracker policy names no op twice" "$(sort <<<"$tracker_ops" | uniq -d)" ""
expect "the tracker policy's accounts ops are the six agent ops" "$(grep '^accounts\.' <<<"$tracker_ops" | sort | tr '\n' ' ')" \
  "accounts.createAgent accounts.deleteAgent accounts.disableAgent accounts.enableAgent accounts.issueAgentSession accounts.listAgents "
expect "the tracker policy has no public read" "$(grep -ci 'public' <<<"$tracker_ops")" 0
expect "the tracker policy has only tracker and accounts ops" "$(grep -cv '^tracker\.\|^accounts\.' <<<"$tracker_ops")" 0
if swarog_policy_same "$SWAROG_TRACKER_API_POLICY" "$SWAROG_PORTAL_API_POLICY"; then fail "the tracker policy equals the portal's"; else pass "the tracker policy is not the portal's"; fi
expect "the tracker profile hint" "$(swarog_tracker_profile_hint s.example c_trk1 /etc/swarog/tracker-cli.key)" \
  "tracker profile add <name> --gateway https://s.example --api-key-file <a copy of /etc/swarog/tracker-cli.key> --client-id c_trk1"
# The installer's tracker CLI client: public, audience swarog, the device and
# refresh grants only (a root-only step, so its line is checked as written).
tracker_client="$(grep '^ensure_client TRACKER_CLI ' "$script")"
expect "the tracker CLI client line" "$tracker_client" \
  'ensure_client TRACKER_CLI 0 swarog --name "Tracker CLI" --public --grant "$device_code" --grant refresh_token'
# The installer settles the tracker role with the tracker policy, checked as written
# (the policy's content, no public read included, has its authority in tools/apikeysctl's tests).
expect "the tracker role line" "$(grep '^ensure_api_role tracker ' "$script")" \
  'ensure_api_role tracker "$SWAROG_TRACKER_API_POLICY"'
expect "the agent-implementer role line" "$(grep '^ensure_api_role agent-implementer ' "$script")" \
  'ensure_api_role agent-implementer "$SWAROG_AGENT_IMPLEMENTER_API_POLICY"'
expect "the agent-reviewer role line" "$(grep '^ensure_api_role agent-reviewer ' "$script")" \
  'ensure_api_role agent-reviewer "$SWAROG_AGENT_REVIEWER_API_POLICY"'

expect "lore-install.sh never reassigns an agent policy" "$(grep -cE 'SWAROG_AGENT_(IMPLEMENTER|REVIEWER)_API_POLICY=' "$script")" 0
for agent_policy in "$SWAROG_AGENT_IMPLEMENTER_API_POLICY" "$SWAROG_AGENT_REVIEWER_API_POLICY"; do
  expect "an agent policy names no op twice" "$(tr ',' '\n' <<<"$agent_policy" | sort | uniq -d)" ""
done

# The default global role's name check mirrors authzapi::check_name.
for r in repo-creator a 0.b_c-d "$(printf 'a%.0s' {1..64})"; do
  swarog_role_name_ok "$r" && pass "role name '$r' accepted" || fail "role name '$r' refused"
done
for r in "" -a Repo "a b" "a/b" "$(printf 'a%.0s' {1..65})"; do
  if swarog_role_name_ok "$r"; then fail "role name '$r' accepted"; else pass "role name '$r' refused"; fi
done

# clients.conf and portal.env: a recreated client reaches portal.env.
cl="$tmp/etc/clients.conf"
printf 'client_id=c_cli1\n' >"$tmp/out"
swarog_record_client "$cl" LORE_CLI "$tmp/out" 0 || fail "recording the CLI client"
printf 'client_id=c_portal1\nclient_secret=cs_one\n' >"$tmp/out"
swarog_record_client "$cl" PORTAL "$tmp/out" 1 || fail "recording the portal client"
portal_text() {
  local id secret
  swarog_env_get id "$cl" PORTAL_CLIENT_ID
  swarog_env_get secret "$cl" PORTAL_CLIENT_SECRET
  swarog_portal_env swarog.example lore.example https://159.69.137.186:41339 159.69.137.186 /etc/swarog/lore-ca.pem \
    "$id" "$secret" c_public cs_public ak_portal | swarog_write_private "$tmp/etc/portal.env"
}
portal_text
want_portal="PORTAL_OIDC_ISSUER=https://swarog.example/accounts/oidc
PORTAL_OIDC_CLIENT_ID=c_portal1
PORTAL_OIDC_CLIENT_SECRET=cs_one
PORTAL_OIDC_REDIRECT_URI=https://lore.example/callback
PORTAL_LORE_GRPC_URL=https://159.69.137.186:41339
PORTAL_LORE_GRPC_CA_FILE=/etc/swarog/lore-ca.pem
PORTAL_LORE_RESOURCE_TEMPLATE=https://swarog.example/lore/repo/{id}
PORTAL_CLONE_HOST=159.69.137.186
PORTAL_LISTEN_ADDR=127.0.0.1:8081
PORTAL_TRUSTED_PROXIES=127.0.0.1,::1
PORTAL_DEPLOYMENT_NAME=lore.example
PORTAL_PUBLIC_CLIENT_ID=c_public
PORTAL_PUBLIC_CLIENT_SECRET=cs_public
PORTAL_GATEWAY_URL=http://127.0.0.1:8080
PORTAL_API_KEY=ak_portal"
expect "portal.env text" "$(cat "$tmp/etc/portal.env")" "$want_portal"
printf 'client_id=c_portal2\nclient_secret=cs_two\n' >"$tmp/out"
swarog_record_client "$cl" PORTAL "$tmp/out" 1 || fail "recording the recreated portal client"
expect "clients.conf replaces only the recreated entry" "$(cat "$cl")" "LORE_CLI_CLIENT_ID=c_cli1
PORTAL_CLIENT_ID=c_portal2
PORTAL_CLIENT_SECRET=cs_two"
portal_text
if grep -qx 'PORTAL_OIDC_CLIENT_ID=c_portal2' "$tmp/etc/portal.env" && grep -qx 'PORTAL_OIDC_CLIENT_SECRET=cs_two' "$tmp/etc/portal.env" \
  && ! grep -q c_portal1 "$tmp/etc/portal.env"; then
  pass "portal.env regenerated with the new client id and secret"
else
  fail "portal.env after a new client: $(cat "$tmp/etc/portal.env")"
fi
if [ "$perm_checked" = 1 ]; then
  expect "clients.conf mode 600" "$(stat -c %a "$cl")" 600
  expect "portal.env mode 600" "$(stat -c %a "$tmp/etc/portal.env")" 600
fi
sum="$(cksum <"$cl")"
printf 'client_id=c_bridge\n' >"$tmp/out"
if swarog_record_client "$cl" BRIDGE "$tmp/out" 1 2>/dev/null || [ "$(cksum <"$cl")" != "$sum" ]; then
  fail "a confidential client output without a secret was recorded"
else
  pass "a confidential client output without a secret is refused, clients.conf unchanged"
fi
expect "bridge.env without a CA" "$(swarog_bridge_env http://lore.example:41339 "" c_b cs_b c_pub)" "LORE_GRPC_URL=http://lore.example:41339
LOREHUB_BRIDGE_CLIENT_ID=c_b
LOREHUB_BRIDGE_CLIENT_SECRET=cs_b
LOREHUB_PUBLIC_CLIENT_ID=c_pub"

# The units.
u="$(swarog_service_unit "Swarog" /etc/swarog/swarog.env /etc/swarog/bridge.env /opt/swarog/bin/server postgresql.service)"
if grep -qx 'EnvironmentFile=/etc/swarog/swarog.env' <<<"$u" && grep -qx 'EnvironmentFile=-/etc/swarog/bridge.env' <<<"$u" \
  && grep -qx 'Environment=LORE_ALLOCATOR=system' <<<"$u" && ! grep -q CAP_NET_BIND_SERVICE <<<"$u"; then
  pass "swarog unit: optional bridge.env, the system allocator, no bind capability"
else
  fail "swarog unit: $u"
fi
u="$(swarog_service_unit "Lore portal" /etc/swarog/portal.env "" /opt/swarog/bin/portal swarog.service)"
if ! grep -q 'EnvironmentFile=-' <<<"$u" && ! grep -q LORE_ALLOCATOR <<<"$u" && grep -qx 'After=network-online.target swarog.service' <<<"$u"; then
  pass "portal unit: after swarog, no optional env file"
else
  fail "portal unit: $u"
fi
grep -qx 'AmbientCapabilities=CAP_NET_BIND_SERVICE' <<<"$(swarog_caddy_unit)" && grep -qx 'User=caddy' <<<"$(swarog_caddy_unit)" \
  && pass "caddy unit: own user, bind capability" || fail "caddy unit"

# The Caddyfile.
want_caddy="$(printf '{\n\temail ops@example.com\n}\n\nlore.example {\n\treverse_proxy 127.0.0.1:8081\n}\n\nswarog.example {\n\t@grpc path /lore.user.v1.*\n\treverse_proxy @grpc h2c://127.0.0.1:8080\n\treverse_proxy 127.0.0.1:8080\n}')"
expect "Caddyfile with an email: gRPC over h2c first, then the catch-all" \
  "$(swarog_caddyfile swarog.example lore.example ops@example.com)" "$want_caddy"
if ! grep -q email <<<"$(swarog_caddyfile swarog.example lore.example "")"; then
  pass "Caddyfile without an email has no global block"
else
  fail "Caddyfile without an email: $(swarog_caddyfile swarog.example lore.example "")"
fi

# The release checksum lookup.
printf '%s  caddy_2.11.9_linux_arm64.tar.gz\n%s  caddy_2.11.9_linux_amd64.tar.gz\r\n' "$(printf 'b%.0s' {1..128})" \
  "$(printf 'a%.0s' {1..128})" >"$tmp/sums"
s=""
swarog_checksum_of s "$tmp/sums" caddy_2.11.9_linux_amd64.tar.gz && expect "checksum of the amd64 asset" "$s" "$(printf 'a%.0s' {1..128})"
if swarog_checksum_of s "$tmp/sums" caddy_2.11.9_linux_amd64.tar.gz.sig 2>/dev/null; then
  fail "an unlisted asset got a checksum"
else
  pass "an unlisted asset has no checksum"
fi
expect "the pinned asset name" "$SWAROG_CADDY_ASSET" caddy_2.11.9_linux_amd64.tar.gz

# The loreserver settings.
settings="$(swarog_loreserver_settings swarog.example c_cli1)"
if grep -qx 'client_id = "c_cli1"' <<<"$settings" && grep -qx 'jwt_audience = \["https://swarog.example/lore", "lore-cli"\]' <<<"$settings" \
  && grep -Fqx 'resource_template = "https://swarog.example/lore/repo/{id}"' <<<"$settings" \
  && grep -qx 'user_url = "https://swarog.example"' <<<"$settings"; then
  pass "loreserver settings name the CLI client, both audiences and resource_template"
else
  fail "loreserver settings: $settings"
fi

if [ "$failures" -gt 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo "all passed"
