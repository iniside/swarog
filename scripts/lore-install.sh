#!/usr/bin/env bash
# Installs Swarog (profile-lore) and the Lore portal natively behind Caddy on a
# Linux host, for a loreserver that runs elsewhere.
#
#   sudo scripts/lore-install.sh [--swarog-domain d] [--lore-domain d]
#                                [--lore-grpc-url u] [--lore-grpc-ca f]
#                                [--database-url u] [--acme-email e] [--admin <name>]
#
#   --swarog-domain d   Swarog's public name (API, /admin, the OIDC issuer, gRPC)
#   --lore-domain d     the portal's public name
#   --lore-grpc-url u   loreserver's gRPC URL, e.g. http://203.0.113.7:41337
#   --lore-grpc-ca f    a PEM file that replaces the system roots for that URL
#   --database-url u    the DSN of an existing PostgreSQL 14+ database (the role and
#                       database exist); asked silently when omitted, which keeps
#                       its password off argv; unused once swarog.env exists
#   --acme-email e      the account email Caddy gives Let's Encrypt
#   --admin <name>      create one admin login; the password is prompted (needs a
#                       terminal) before the build, never echoed
#
# Both domains, the gRPC URL and (on a first install) the database URL are
# required: a missing one is asked on a terminal, else refused. The answers are
# kept in /etc/swarog/install.conf and reused on a re-run, which rebuilds,
# rewrites the units and the Caddyfile, keeps swarog.env, regenerates portal.env
# and bridge.env, and creates an OIDC client only when its stored id is gone.
# The domains and the gRPC URL cannot change without a wipe. Needs systemd,
# rustup + cargo, a C linker, curl, tar, sha512sum and ss; installs Caddy
# v2.11.9 (x86_64). Secrets are never put on argv or printed.
set -euo pipefail

usage() {
  awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0" >&2
  exit 2
}
die() { echo "lore-install: $*" >&2; exit 1; }

swarog_domain="" lore_domain="" grpc_url="" grpc_ca="" database_url="" acme_email="" admin=""
while [ $# -gt 0 ]; do
  case "$1" in
    --swarog-domain|--lore-domain|--lore-grpc-url|--lore-grpc-ca|--database-url|--acme-email|--admin)
      [ $# -ge 2 ] || usage
      case "$1" in
        --swarog-domain) swarog_domain="$2" ;;
        --lore-domain) lore_domain="$2" ;;
        --lore-grpc-url) grpc_url="$2" ;;
        --lore-grpc-ca) grpc_ca="$2" ;;
        --database-url) database_url="$2" ;;
        --acme-email) acme_email="$2" ;;
        --admin) admin="$2" ;;
      esac
      shift ;;
    -h|--help) usage ;;
    *) echo "lore-install: unknown argument $1" >&2; usage ;;
  esac
  shift
done
# The admin password is prompted before the build; without a terminal there is no
# one to answer, so refuse now instead of failing after the install.
if [ -n "$admin" ] && [ ! -t 0 ]; then
  die "--admin prompts for the password and stdin is not a terminal; run it interactively, or drop --admin and run adminctl create-user later"
fi

[ "$(id -u)" = 0 ] || die "must run as root (it creates system users, /etc/swarog, /opt/swarog, /etc/caddy and systemd units)"

cd "$(dirname "$0")/.."
SWAROG_INSTALLER=lore-install
# shellcheck source=lib/modules.sh
. scripts/lib/modules.sh
# shellcheck source=lib/env.sh
. scripts/lib/env.sh
# shellcheck source=lib/host.sh
. scripts/lib/host.sh
# shellcheck source=lib/portal.sh
. scripts/lib/portal.sh
# shellcheck source=lib/proxy.sh
. scripts/lib/proxy.sh

etc=/etc/swarog
env_file="$etc/swarog.env"
conf="$etc/install.conf"
clients="$etc/clients.conf"
portal_env="$etc/portal.env"
bridge_env="$etc/bridge.env"
ca_copy="$etc/lore-ca.pem"
bin=/opt/swarog/bin
unit_dir=/etc/systemd/system

# The answers: a flag, else what install.conf recorded, else a terminal prompt.
recorded() { # key: the value install.conf records, or nothing
  local value=""
  swarog_env_get value "$conf" "$1" || value=""
  printf '%s' "$value"
}
swarog_resolve_answer swarog_domain "--swarog-domain (Swarog's public name)" "$swarog_domain" "$(recorded SWAROG_DOMAIN)" || exit 1
swarog_resolve_answer lore_domain "--lore-domain (the portal's public name)" "$lore_domain" "$(recorded LORE_DOMAIN)" || exit 1
swarog_resolve_answer grpc_url "--lore-grpc-url (loreserver's gRPC URL)" "$grpc_url" "$(recorded LORE_GRPC_URL)" || exit 1
[ -n "$grpc_ca" ] || grpc_ca="$(recorded LORE_GRPC_CA)"
[ -n "$acme_email" ] || acme_email="$(recorded ACME_EMAIL)"
# Lowercased before anything is derived: the server refuses an uppercase root
# domain at boot, and swarog.env is written once.
swarog_domain="${swarog_domain,,}"
lore_domain="${lore_domain,,}"
swarog_lower_url_authority grpc_url "$grpc_url"
for d in "$swarog_domain" "$lore_domain"; do
  swarog_root_domain_ok "$d" \
    || die "domain '$d' is not a DNS name of '.'-separated labels of a-z, 0-9 and inner '-' (1-63 bytes each)"
  case "$d" in
    *.*) ;;
    *) die "domain '$d' is not a DNS name with a dot" ;;
  esac
done
[ "$swarog_domain" != "$lore_domain" ] || die "--swarog-domain and --lore-domain must differ"
lore_host=""
swarog_grpc_url_host lore_host "$grpc_url" || exit 1
if [ -n "$grpc_ca" ]; then
  [ -r "$grpc_ca" ] || die "--lore-grpc-ca $grpc_ca is not a readable file"
  case "$grpc_url" in
    https://*) ;;
    *) die "--lore-grpc-ca needs an https:// --lore-grpc-url" ;;
  esac
fi
case "$acme_email" in
  *[!A-Za-z0-9._%+@-]*) die "--acme-email '$acme_email' has characters an email address does not" ;;
esac
swarog_check_answers "$conf" "$swarog_domain" "$lore_domain" "$grpc_url" || exit 1
swarog_env_check_proxied "$env_file" "$swarog_domain" "$lore_host" || exit 1

# The database URL: swarog.env's once it exists, else the answer.
if [ -e "$env_file" ]; then
  written_url=""
  swarog_env_get written_url "$env_file" DATABASE_URL || die "no DATABASE_URL in $env_file"
  if [ -n "$database_url" ] && [ "$database_url" != "$written_url" ]; then
    die "--database-url differs from the DATABASE_URL in $env_file, which is never rewritten"
  fi
  database_url="$written_url"
  unset written_url
else
  swarog_resolve_answer database_url "--database-url (postgres://user:password@host:port/db)" "$database_url" "" 1 || exit 1
fi
case "$database_url" in
  postgres://*|postgresql://*) ;;
  *) die "the database URL is not a postgres:// or postgresql:// URL" ;;
esac
case "$database_url" in
  *[[:space:]\"\'\\]*) die "the database URL holds whitespace, a quote or a backslash, which a systemd env file does not keep" ;;
esac

# Before the password prompt and the build: Caddy's certificate needs 80 and 443.
swarog_firewall_open_for_caddy || exit 1

# Asked now, so the long build below runs unattended.
admin_password=""
if [ -n "$admin" ]; then
  printf 'Password for admin %s: ' "$admin" >&2
  read -rs admin_password || die "no password read for admin $admin"
  echo >&2
  [ -n "$admin_password" ] || die "empty password"
fi

swarog_require_build_host || exit 1
for tool in curl tar sha512sum ss openssl; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is required"
done
swarog_ports_free_for_caddy 80 443 || exit 1

# Build before touching the system, so a failed build changes nothing. The server
# is its own invocation so its fixed profile does not unify with the tools.
swarog_pin_toolchain || exit 1
cargo build --release --locked -p server --no-default-features --features profile-lore
cargo build --release --locked -p portal -p adminctl -p accountsctl -p authzctl

# PostgreSQL 14+ (the lore bridge's leader lock needs it), through the built tool.
pg_major="$(DATABASE_URL="$database_url" target/release/accountsctl check-db | sed -n 's/^postgres_major=//p')" \
  || die "cannot reach the database; check the database URL and that PostgreSQL accepts it"
[ "${pg_major:-0}" -ge 14 ] 2>/dev/null || die "PostgreSQL $pg_major is older than 14"

swarog_install_bins "$bin" server portal adminctl accountsctl authzctl || exit 1
swarog_ensure_system_user swarog /var/lib/swarog || exit 1
install -d -m 750 -o root -g swarog "$etc"
swarog_env_write_proxied --file "$env_file" --swarog-domain "$swarog_domain" --lore-host "$lore_host" \
  --database-url "$database_url"
chown root:swarog "$env_file"
chmod 600 "$env_file"
unset database_url
swarog_install_conf "$swarog_domain" "$lore_domain" "$grpc_url" "$grpc_ca" "$acme_email" \
  | swarog_write_private "$conf" || die "writing $conf failed"
ca_env=""
if [ -n "$grpc_ca" ]; then
  # The services read it as swarog: a root-owned copy the group can read.
  install -m 640 -o root -g swarog "$grpc_ca" "$ca_copy"
  ca_env="$ca_copy"
fi

# with_swarog_env cmd...: runs cmd with the database, KEK and issuer of swarog.env
# in its environment (never on argv). The file is read, never sourced.
with_swarog_env() {
  local db kek issuer
  swarog_env_get db "$env_file" DATABASE_URL || die "no DATABASE_URL in $env_file"
  swarog_env_get kek "$env_file" ACCOUNTS_SIGNING_KEK || die "no ACCOUNTS_SIGNING_KEK in $env_file"
  swarog_env_get issuer "$env_file" ACCOUNTS_OIDC_ISSUER || die "no ACCOUNTS_OIDC_ISSUER in $env_file"
  DATABASE_URL="$db" ACCOUNTS_SIGNING_KEK="$kek" ACCOUNTS_OIDC_ISSUER="$issuer" "$@"
}

# The server. bridge.env is regenerated below once the bridge client is granted,
# so a stale one (a client from a wiped database) never holds up this boot.
rm -f "$bridge_env"
swarog_service_unit "Swarog game backend (monolith, profile-lore)" "$env_file" "$bridge_env" "$bin/server" \
  "postgresql.service" >"$unit_dir/swarog.service.new"
chmod 644 "$unit_dir/swarog.service.new"
mv -f "$unit_dir/swarog.service.new" "$unit_dir/swarog.service"
systemctl daemon-reload
systemctl enable swarog.service >/dev/null
systemctl restart swarog.service
swarog_wait_http "swarog" "http://127.0.0.1:8080/readyz" "journalctl -u swarog" || exit 1

# ensure_client prefix confidential accountsctl-create-client-args...: keeps the
# client clients.conf names when it still exists, else creates one and records
# it. The output goes to a 0600 temp file and into clients.conf only on exit 0.
ensure_client() {
  local prefix="$1" confidential="$2" id="" rc=0 out
  shift 2
  swarog_env_get id "$clients" "${prefix}_CLIENT_ID" || id=""
  if [ -n "$id" ]; then
    with_swarog_env "$bin/accountsctl" client-exists "$id" || rc=$?
    case "$rc" in
      0) echo "lore-install: client $id ($prefix) exists, kept"; return 0 ;;
      1) echo "lore-install: client $id ($prefix) is gone; creating a new one" ;;
      *) die "accountsctl client-exists $id failed (exit $rc)" ;;
    esac
  fi
  out="$(umask 077 && mktemp "$etc/.client.XXXXXX")"
  rc=0
  with_swarog_env "$bin/accountsctl" create-client "$@" >"$out" || rc=$?
  if [ "$rc" != 0 ]; then
    rm -f "$out"
    die "accountsctl create-client for $prefix failed (exit $rc)"
  fi
  if ! swarog_record_client "$clients" "$prefix" "$out" "$confidential"; then
    rm -f "$out"
    die "recording the $prefix client in $clients failed"
  fi
  rm -f "$out"
  swarog_env_get id "$clients" "${prefix}_CLIENT_ID"
  echo "lore-install: created client $id ($prefix)"
}

device_code="urn:ietf:params:oauth:grant-type:device_code"
token_exchange="urn:ietf:params:oauth:grant-type:token-exchange"
root_domains=""
swarog_env_get root_domains "$env_file" LORE_ROOT_DOMAINS || die "no LORE_ROOT_DOMAINS in $env_file"
lore_audience=""
swarog_env_get lore_audience "$env_file" LORE_AUDIENCE || die "no LORE_AUDIENCE in $env_file"
root_args=()
IFS=, read -r -a root_list <<<"$root_domains"
for d in "${root_list[@]}"; do
  root_args+=(--root-domain "$d")
done
ensure_client LORE_CLI 0 --name "Lore CLI" --public --grant "$device_code" --grant refresh_token \
  --grant "$token_exchange" --audience lore-cli --scope offline_access "${root_args[@]}"
ensure_client PORTAL 1 --name "Lore portal" --confidential --grant authorization_code --grant refresh_token \
  --grant "$token_exchange" --audience lore-cli --redirect-uri "https://$lore_domain/callback" --scope openid
ensure_client BRIDGE 1 --name "Lore bridge" --confidential --grant client_credentials \
  --default-audience "$lore_audience"
# The anonymous browsing client: no global role; the lore admin's visibility
# toggle grants it public-viewer per repository. The portal asks for its list token
# with no audience, so the default audience is Lore's.
ensure_client PUBLIC 1 --name "Lore portal (anonymous)" --confidential --grant client_credentials \
  --default-audience "$lore_audience"

cli_id="" portal_id="" portal_secret="" bridge_id="" bridge_secret="" public_id="" public_secret=""
swarog_env_get cli_id "$clients" LORE_CLI_CLIENT_ID || die "no LORE_CLI_CLIENT_ID in $clients"
swarog_env_get portal_id "$clients" PORTAL_CLIENT_ID || die "no PORTAL_CLIENT_ID in $clients"
swarog_env_get portal_secret "$clients" PORTAL_CLIENT_SECRET || die "no PORTAL_CLIENT_SECRET in $clients"
swarog_env_get bridge_id "$clients" BRIDGE_CLIENT_ID || die "no BRIDGE_CLIENT_ID in $clients"
swarog_env_get bridge_secret "$clients" BRIDGE_CLIENT_SECRET || die "no BRIDGE_CLIENT_SECRET in $clients"
swarog_env_get public_id "$clients" PUBLIC_CLIENT_ID || die "no PUBLIC_CLIENT_ID in $clients"
swarog_env_get public_secret "$clients" PUBLIC_CLIENT_SECRET || die "no PUBLIC_CLIENT_SECRET in $clients"

# The bridge client's global role on kind lore. Exit 3: lore has not declared the
# kind yet (it does so in the background of start); retried for 2 minutes.
i=0
while :; do
  rc=0
  with_swarog_env "$bin/authzctl" grant-global --kind lore --client "$bridge_id" --role creator || rc=$?
  [ "$rc" = 0 ] && break
  [ "$rc" = 3 ] && [ "$i" -lt 24 ] || die "authzctl grant-global for the bridge client failed (exit $rc)"
  i=$((i + 1))
  sleep 5
done
echo "lore-install: bridge client $bridge_id holds role creator on kind lore"
swarog_bridge_env "$grpc_url" "$ca_env" "$bridge_id" "$bridge_secret" "$public_id" \
  | swarog_write_private "$bridge_env" || die "writing $bridge_env failed"
unset bridge_secret
systemctl restart swarog.service
# Only that the server came back: lore-bridge is red until loreserver runs with
# the settings printed at the end.
swarog_wait_http "swarog after the restart" "http://127.0.0.1:8080/readyz" "journalctl -u swarog" || exit 1

# The portal.
swarog_portal_env "$swarog_domain" "$lore_domain" "$grpc_url" "$lore_host" "$ca_env" "$portal_id" "$portal_secret" \
  "$public_id" "$public_secret" | swarog_write_private "$portal_env" || die "writing $portal_env failed"
unset portal_secret public_secret
swarog_service_unit "Lore portal" "$portal_env" "" "$bin/portal" "swarog.service" >"$unit_dir/swarog-portal.service.new"
chmod 644 "$unit_dir/swarog-portal.service.new"
mv -f "$unit_dir/swarog-portal.service.new" "$unit_dir/swarog-portal.service"
systemctl daemon-reload
systemctl enable swarog-portal.service >/dev/null
systemctl restart swarog-portal.service
swarog_wait_http "the portal" "http://127.0.0.1:8081/healthz" "journalctl -u swarog-portal" || exit 1

# Caddy: the only listener on 80 and 443.
swarog_caddy_install || exit 1
swarog_ensure_system_user caddy /var/lib/caddy || exit 1
install -d -m 755 -o root -g root /etc/caddy
swarog_caddyfile "$swarog_domain" "$lore_domain" "$acme_email" >/etc/caddy/.Caddyfile.new
chmod 644 /etc/caddy/.Caddyfile.new
mv -f /etc/caddy/.Caddyfile.new /etc/caddy/Caddyfile
swarog_caddy_unit >"$unit_dir/swarog-caddy.service.new"
chmod 644 "$unit_dir/swarog-caddy.service.new"
mv -f "$unit_dir/swarog-caddy.service.new" "$unit_dir/swarog-caddy.service"
systemctl daemon-reload
systemctl enable swarog-caddy.service >/dev/null
systemctl restart swarog-caddy.service
# Through Caddy on 127.0.0.1, certificate issuance included; --connect-to keeps
# SNI and the certificate check on the name. The discovery document proves the
# issuer URL; /readyz is not polled, as lore-bridge turns it red until loreserver
# takes the settings printed below.
swarog_wait_http "the OIDC issuer through caddy" "https://$swarog_domain/accounts/oidc/.well-known/openid-configuration" \
  "journalctl -u swarog-caddy" \
  --connect-to "$swarog_domain:443:127.0.0.1:443" || exit 1
swarog_wait_http "the portal through caddy" "https://$lore_domain/healthz" "journalctl -u swarog-caddy" \
  --connect-to "$lore_domain:443:127.0.0.1:443" || exit 1

if [ -n "$admin" ]; then
  admin_db=""
  swarog_env_get admin_db "$env_file" DATABASE_URL || die "no DATABASE_URL in $env_file"
  # printf is a builtin and DATABASE_URL goes in the environment: neither is on argv.
  printf '%s\n' "$admin_password" \
    | DATABASE_URL="$admin_db" "$bin/adminctl" create-user "$admin" --role admin --password-stdin
  unset admin_password admin_db
fi

echo
echo "lore-install: Swarog:  https://$swarog_domain (admin: https://$swarog_domain/admin)"
echo "lore-install: portal:  https://$lore_domain"
echo "lore-install: Swarog's /readyz check lore-bridge goes green only once loreserver runs with the settings below"
echo "lore-install: the OIDC client ids and secrets are in $clients (mode 600)"
echo
echo "Apply to loreserver's config (and restart it), then log in with 'lore login lore://$lore_host':"
echo
swarog_loreserver_settings "$swarog_domain" "$cli_id"
