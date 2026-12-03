#!/usr/bin/env bash
# Installs Swarog (the monolith) natively on a Linux host as a systemd service.
#
#   scripts/native-install.sh <host> [--profile <name> | --modules a,b,c]
#                             [--self-signed] [--lore-audience] [--admin <name>]
#
#   <host>            the public IP or DNS name clients dial (required)
#   --profile <name>  build a profile from cmd/server/Cargo.toml (profile-lore, ...)
#   --modules a,b,c   build these modules (and what they require) on top of the base
#                     (neither: the selection /etc/swarog/swarog.env records, else a
#                     prompt on a terminal, else profile-full)
#   --self-signed     create /etc/swarog/tls/cert.pem + key.pem with openssl when absent
#   --lore-audience   write LORE_AUDIENCE, LORE_RESOURCE_TEMPLATE, LORE_ROOT_DOMAINS
#                     (derived from <host>) so loreserver can use Swarog as its issuer
#   --admin <name>    create one admin login; the password is prompted (needs a
#                     terminal) before the build, never echoed
#
# Runs as root from a checkout. Needs systemd, rustup + cargo, a C linker, openssl,
# curl, sudo and a running local PostgreSQL 14+ on 127.0.0.1:5432 (not installed
# here). A re-run rebuilds, replaces the binaries and restarts the service. An
# existing /etc/swarog/swarog.env or TLS file is never overwritten; secrets are
# never put on argv or printed.
set -euo pipefail

usage() {
  sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}
die() { echo "native-install: $*" >&2; exit 1; }

host=""
self_signed=0
lore=0
admin=""
select_args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --profile|--modules)
      [ $# -ge 2 ] || usage
      select_args+=("$1" "$2"); shift ;;
    --self-signed) self_signed=1 ;;
    --lore-audience) lore=1 ;;
    --admin)
      [ $# -ge 2 ] || usage
      admin="$2"; shift ;;
    -h|--help) usage ;;
    -*) echo "native-install: unknown option $1" >&2; usage ;;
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
# The admin password is prompted before the build; without a terminal there is no
# one to answer, so refuse now instead of failing after the install.
if [ -n "$admin" ] && [ ! -t 0 ]; then
  die "--admin prompts for the password and stdin is not a terminal; run it interactively, or drop --admin and run adminctl create-user later"
fi

[ "$(id -u)" = 0 ] || die "must run as root (it creates a system user, /etc/swarog, /opt/swarog and a systemd unit)"

cd "$(dirname "$0")/.."
SWAROG_INSTALLER=native-install
# shellcheck source=lib/modules.sh
. scripts/lib/modules.sh
# shellcheck source=lib/env.sh
. scripts/lib/env.sh
# shellcheck source=lib/tls.sh
. scripts/lib/tls.sh
swarog_modules_load cmd/server/Cargo.toml

etc=/etc/swarog
env_file="$etc/swarog.env"
tls="$etc/tls"
bin=/opt/swarog/bin
unit=/etc/systemd/system/swarog.service

[ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1 || die "systemd is not running on this host"
for tool in openssl curl sudo; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is required"
done
command -v cc >/dev/null 2>&1 || die "a C linker (cc) is required; Debian/Ubuntu: apt install build-essential, Fedora/RHEL: dnf install gcc"
command -v rustup >/dev/null 2>&1 && command -v cargo >/dev/null 2>&1 \
  || die "rustup and cargo are required in root's PATH; install them from https://rustup.rs (then source ~/.cargo/env)"

# The local PostgreSQL. The installer never installs it: the distro package does.
pg_hint="install PostgreSQL 14+ and start it; Debian/Ubuntu: apt install postgresql, Fedora/RHEL: dnf install postgresql-server && postgresql-setup --initdb && systemctl enable --now postgresql"
id -u postgres >/dev/null 2>&1 || die "no 'postgres' system user: $pg_hint"
# cd /: psql as postgres cannot enter root's working directory.
pg_version="$(cd / && sudo -u postgres psql -XtAc 'show server_version_num' 2>/dev/null)" \
  || die "cannot run psql as the postgres user: $pg_hint"
[ "$pg_version" -ge 140000 ] 2>/dev/null || die "PostgreSQL server_version_num $pg_version is older than 14: $pg_hint"
pg_port="$(cd / && sudo -u postgres psql -XtAc 'show port')"
[ "$pg_port" = 5432 ] || die "PostgreSQL listens on port $pg_port; DATABASE_URL in $env_file expects 5432"

# The selection: the flags, else what the env file records, else a prompt or the default.
recorded=""
if [ "${#select_args[@]}" = 0 ] && [ -e "$env_file" ]; then
  swarog_env_get recorded "$env_file" SWAROG_FEATURES || recorded=profile-full
  select_args=(--recorded "$recorded")
fi
# The +"..." form: bash before 4.4 treats an empty array as unset under set -u.
swarog_select ${select_args[@]+"${select_args[@]}"} || exit 1
swarog_env_check_features "$env_file" "$SWAROG_FEATURES" || exit 1
echo "native-install: modules: ${SWAROG_MODULES[*]}"

# Asked now, so the long build below runs unattended.
admin_password=""
if [ -n "$admin" ]; then
  printf 'Password for admin %s: ' "$admin" >&2
  read -rs admin_password || die "no password read for admin $admin"
  echo >&2
  [ -n "$admin_password" ] || die "empty password"
fi

# One toolchain pin for both installers: the Dockerfile's.
toolchain="$(sed -n 's/^ENV RUSTUP_TOOLCHAIN=\([^[:space:]]*\).*$/\1/p' Dockerfile | head -n 1)"
[ -n "$toolchain" ] || die "no 'ENV RUSTUP_TOOLCHAIN=' line in Dockerfile"
export RUSTUP_TOOLCHAIN="$toolchain"
rustup toolchain install "$toolchain" --profile minimal

# Build before touching the system, so a failed build changes nothing. adminctl is
# its own invocation so the server's selection does not unify with its features.
cargo build --release --locked -p server --no-default-features --features "$SWAROG_FEATURES"
cargo build --release --locked -p adminctl

if ! id -u swarog >/dev/null 2>&1; then
  nologin="$(command -v nologin || echo /usr/sbin/nologin)"
  useradd --system --user-group --home-dir /var/lib/swarog --no-create-home --shell "$nologin" swarog
  echo "native-install: created system user swarog"
fi

install -d -m 750 -o root -g swarog "$etc"
env_args=(--target native --file "$env_file" --host "$host" --features "$SWAROG_FEATURES")
if [ "$lore" = 1 ]; then
  env_args+=(--lore-audience)
fi
swarog_env_write "${env_args[@]}"
chown root:swarog "$env_file"
chmod 600 "$env_file"

# The database: role and database swarog, the password the env file holds. The SQL
# goes to psql on stdin (a here-document), so the password is never on argv.
db_password=""
swarog_env_db_password db_password "$env_file" native || die "no DATABASE_URL in $env_file"
case "$db_password" in
  ""|*[!A-Za-z0-9]*) die "the DATABASE_URL password in $env_file is not alphanumeric; set one of letters and digits there by hand (do not delete the file: its ACCOUNTS_SIGNING_KEK signs the accounts already in the database)" ;;
esac
# The SETs keep the ALTER ROLE text out of the server log under any logging config.
(cd / && sudo -u postgres psql -X -q -v ON_ERROR_STOP=1 >/dev/null) <<SQL || die "provisioning the swarog role and database failed"
SET log_statement = 'none';
SET log_min_duration_statement = -1;
SET log_min_duration_sample = -1;
SET log_min_error_statement = 'panic';
SELECT 'CREATE ROLE swarog LOGIN' WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'swarog')\gexec
ALTER ROLE swarog WITH LOGIN PASSWORD '$db_password';
SELECT 'CREATE DATABASE swarog OWNER swarog' WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'swarog')\gexec
SQL
# The server logs in over TCP with this password: prove that works before starting
# it. PGPASSWORD goes in the environment, not on argv.
if ! PGPASSWORD="$db_password" psql -X -q "postgresql://swarog@127.0.0.1:5432/swarog?sslmode=disable" \
  -c 'select 1' >/dev/null; then
  hba="$(cd / && sudo -u postgres psql -XtAc 'show hba_file' 2>/dev/null || echo pg_hba.conf)"
  die "role swarog cannot log in to 127.0.0.1:5432 with its password; add 'host swarog swarog 127.0.0.1/32 scram-sha-256' to $hba above any other 127.0.0.1 line (Fedora/RHEL postgresql-setup defaults to ident) and run 'systemctl reload postgresql'"
fi
unset db_password
echo "native-install: PostgreSQL role and database swarog ready"

install -d -m 750 -o root -g swarog "$tls"
if [ "$self_signed" = 1 ]; then
  swarog_tls_self_signed "$tls" "$host" root:swarog 640 || exit 1
fi
[ -r "$tls/cert.pem" ] && [ -e "$tls/key.pem" ] || die "$tls/cert.pem and key.pem are missing; add them (key root:swarog 640) or pass --self-signed"

# Replace the binaries by rename, so a running server keeps its open file.
install -d -m 755 "$bin"
for b in server adminctl; do
  install -m 755 -o root -g root "target/release/$b" "$bin/.$b.new"
  mv -f "$bin/.$b.new" "$bin/$b"
done
echo "native-install: installed server and adminctl in $bin"

# The unit is the installer's own file and is rewritten on every run.
cat >"$unit.new" <<UNIT
[Unit]
Description=Swarog game backend (monolith)
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
Type=simple
User=swarog
Group=swarog
EnvironmentFile=$env_file
ExecStart=$bin/server
# /var/lib/swarog: the ACME cache (ACME_CACHE_DIR) and the only writable path.
StateDirectory=swarog swarog/acme
StateDirectoryMode=0750
WorkingDirectory=/var/lib/swarog
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
Restart=on-failure
RestartSec=5
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNIT
chmod 644 "$unit.new"
mv -f "$unit.new" "$unit"
systemctl daemon-reload
systemctl enable swarog.service >/dev/null
# restart starts a stopped unit, so the first run and a re-run are the same call.
systemctl restart swarog.service

swarog_wait_ready "$host" "$tls/cert.pem" "journalctl -u swarog" || exit 1

if [ -n "$admin" ]; then
  database_url=""
  swarog_env_get database_url "$env_file" DATABASE_URL || die "no DATABASE_URL in $env_file"
  # printf is a builtin and DATABASE_URL goes in the environment: neither is on argv.
  printf '%s\n' "$admin_password" \
    | DATABASE_URL="$database_url" "$bin/adminctl" create-user "$admin" --role admin --password-stdin
  unset admin_password database_url
fi

echo "native-install: open TCP 443 (HTTPS, admin portal) and UDP 9100 (player edge) in the host firewall,"
echo "native-install: e.g. 'ufw allow 443/tcp && ufw allow 9100/udp' or 'firewall-cmd --permanent --add-port=443/tcp --add-port=9100/udp && firewall-cmd --reload'"
