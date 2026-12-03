#!/usr/bin/env bash
# Installs Swarog (the monolith) with Docker Compose on a Linux host.
#
#   scripts/docker-install.sh <host> [--self-signed] [--lore-audience] [--admin <name>]
#
#   <host>            the public IP or DNS name clients dial (required)
#   --self-signed     create tls/cert.pem + tls/key.pem with openssl when absent
#   --lore-audience   write LORE_AUDIENCE, LORE_RESOURCE_TEMPLATE, LORE_ROOT_DOMAINS
#                     (derived from <host>) so loreserver can use Swarog as its issuer
#   --admin <name>    create one admin login; the password is prompted, never echoed
#
# An existing .env or tls/cert.pem is never overwritten. Secrets are never put on
# argv or printed.
set -euo pipefail

usage() {
  sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}
die() { echo "docker-install: $*" >&2; exit 1; }

host=""
self_signed=0
lore=0
admin=""
while [ $# -gt 0 ]; do
  case "$1" in
    --self-signed) self_signed=1 ;;
    --lore-audience) lore=1 ;;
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

cd "$(dirname "$0")/.."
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

# compose builds the server with Cargo's default features (profile-full).
swarog_select --profile profile-full
swarog_env_check_features .env "$SWAROG_FEATURES" || exit 1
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
