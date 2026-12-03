#!/usr/bin/env bash
# Installs Swarog (the monolith) with Docker Compose on a Linux host.
#
#   scripts/docker-install.sh <host> [--profile <name> | --modules a,b,c]
#                             [--self-signed] [--lore-audience] [--admin <name>]
#
#   <host>            the public IP or DNS name clients dial (required)
#   --profile <name>  the module profile the server is built with (listed below)
#   --modules a,b,c   build these modules (plus the base and what they require)
#                     instead of a profile
#   --self-signed     create tls/cert.pem + tls/key.pem with openssl when absent
#   --lore-audience   write LORE_AUDIENCE, LORE_RESOURCE_TEMPLATE, LORE_ROOT_DOMAINS
#                     (derived from <host>) so loreserver can use Swarog as its issuer
#   --admin <name>    create one admin login; the password is prompted, never echoed
#
# Without --profile or --modules: a re-run uses the selection .env records; a
# first install asks when stdin is a terminal, else builds profile-full. .env
# records the selection (SWAROG_FEATURES; absent means profile-full) and a
# selection with another module set is refused. A module dropped from the
# selection keeps its schema and data in Postgres; nothing is dropped.
#
# An existing .env or tls/cert.pem is never overwritten. Secrets are never put on
# argv or printed.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"

usage() {
  awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0" >&2
  # The profiles come from cmd/server/Cargo.toml, the graph cargo builds.
  ( SWAROG_INSTALLER=docker-install
    . "$root/scripts/lib/modules.sh"
    swarog_modules_load "$root/cmd/server/Cargo.toml" || exit 0
    echo >&2
    echo "Profiles (always built: ${SWAROG_BASE[*]}):" >&2
    for p in "${SWAROG_PROFILES[@]}"; do
      echo "  $p: ${SWAROG_PROFILE_DESC[$p]}" >&2
    done
    echo "Modules: ${SWAROG_MODULE_FEATURES[*]}" >&2 )
  exit 2
}
die() { echo "docker-install: $*" >&2; exit 1; }

host=""
self_signed=0
lore=0
admin=""
select_args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --self-signed) self_signed=1 ;;
    --lore-audience) lore=1 ;;
    --profile|--modules)
      [ $# -ge 2 ] || usage
      select_args+=("$1" "$2"); shift ;;
    --admin)
      [ $# -ge 2 ] || usage
      admin="$2"; shift ;;
    -h|--help) usage ;;
    -*) echo "docker-install: unknown option $1" >&2; usage ;;
    *)
      [ -z "$host" ] || usage
      host="$1" ;;
  esac
  shift
done
[ -n "$host" ] || usage
case "$host" in
  *[!A-Za-z0-9.:-]*) die "host '$host' has characters other than letters, digits, '.', '-' and ':'" ;;
esac

cd "$root"
SWAROG_INSTALLER=docker-install
# shellcheck source=lib/modules.sh
. scripts/lib/modules.sh
# shellcheck source=lib/env.sh
. scripts/lib/env.sh
swarog_modules_load cmd/server/Cargo.toml

docker compose version >/dev/null 2>&1 || die "'docker compose' is not available"
command -v openssl >/dev/null 2>&1 || die "openssl is required"
if [ "$self_signed" = 1 ] && [ "$(id -u)" != 0 ]; then
  die "--self-signed must run as root: the key is chowned to uid 65532 for the container"
fi

# An IPv4 address (or any host with ':' for IPv6) gets an IP SAN, a name a DNS SAN.
if printf '%s' "$host" | grep -Eq '^[0-9]{1,3}(\.[0-9]{1,3}){3}$' || [ "${host#*:}" != "$host" ]; then
  san="IP:$host"
else
  san="DNS:$host"
fi
url_host="$(swarog_url_host "$host")"

# The selection: the flags, else what an existing .env records, else the
# interactive menu on a terminal, else the Cargo default (profile-full).
if [ "${#select_args[@]}" = 0 ] && [ -e .env ]; then
  swarog_env_get recorded .env SWAROG_FEATURES || recorded=profile-full
  select_args=(--recorded "$recorded")
fi
swarog_select ${select_args[@]+"${select_args[@]}"} || exit 1
swarog_env_check_features .env "$SWAROG_FEATURES" || exit 1
echo "docker-install: building features '${SWAROG_FEATURES}' (modules: ${SWAROG_MODULES[*]})"
env_args=(--target compose --file .env --host "$host" --features "$SWAROG_FEATURES")
if [ "$lore" = 1 ]; then
  env_args+=(--lore-audience)
fi
swarog_env_write "${env_args[@]}"

if [ "$self_signed" = 1 ]; then
  if [ -e tls/cert.pem ] || [ -e tls/key.pem ]; then
    echo "docker-install: tls/cert.pem or tls/key.pem exists, left unchanged"
  else
    mkdir -p tls
    chmod 755 tls
    # CA:FALSE: webpki refuses a CA certificate as an end-entity certificate.
    ( umask 077
      openssl req -x509 -newkey rsa:3072 -sha256 -days 825 -nodes \
        -keyout tls/key.pem -out tls/cert.pem -subj "/CN=$host" \
        -addext "basicConstraints=critical,CA:FALSE" \
        -addext "subjectAltName=$san" \
        -addext "extendedKeyUsage=serverAuth" \
        -addext "keyUsage=critical,digitalSignature,keyEncipherment" 2>/dev/null )
    chmod 644 tls/cert.pem
    chmod 600 tls/key.pem
    chown 65532 tls/key.pem tls/cert.pem || die "chown 65532 tls/key.pem failed: the container (uid 65532) could not read the key"
    echo "docker-install: created tls/cert.pem and tls/key.pem (SAN $san)"
  fi
fi
[ -r tls/cert.pem ] && [ -e tls/key.pem ] || die "tls/cert.pem and tls/key.pem are missing; add them or pass --self-signed"

# The environment wins over .env in compose's interpolation, so the build uses
# this selection even when an older .env does not record one.
export SWAROG_FEATURES
docker compose build
docker compose up -d

echo "docker-install: waiting for https://$url_host/readyz"
ok=0
i=0
while [ "$i" -lt 60 ]; do
  if curl -fsS --cacert tls/cert.pem -o /dev/null "https://$url_host/readyz" 2>/dev/null; then
    ok=1; break
  fi
  i=$((i + 1))
  sleep 5
done
[ "$ok" = 1 ] || die "/readyz did not turn green in 5 minutes; see 'docker compose logs server'"
echo "docker-install: server is ready"

if [ -n "$admin" ]; then
  printf 'Password for admin %s: ' "$admin" >&2
  read -rs ADMINCTL_PASSWORD
  echo >&2
  [ -n "$ADMINCTL_PASSWORD" ] || die "empty password"
  export ADMINCTL_PASSWORD
  ADMINCTL_USER="$admin" docker compose --profile seed run --rm -T -e ADMINCTL_PASSWORD admin-seed
  unset ADMINCTL_PASSWORD
fi
