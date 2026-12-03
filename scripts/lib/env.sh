#!/usr/bin/env bash
# The env file of a Swarog monolith install. Source after scripts/lib/modules.sh
# and swarog_modules_load. Defines swarog_url_host, swarog_env_get,
# swarog_env_db_password, swarog_env_check_features and swarog_env_write.
#
# Secrets are generated inside swarog_env_write and go only into the file: never
# on argv, never on stdout. The file is created with mode 600 and never
# overwritten; SWAROG_FEATURES in it records the selection it was written for.

# swarog_url_host host: the host as it goes into a URL (an IPv6 literal bracketed).
swarog_url_host() {
  case "$1" in
    *:*) printf '[%s]' "$1" ;;
    *) printf '%s' "$1" ;;
  esac
}

# swarog_env_get OUTVAR file key: the last value of key in file; returns 1 when
# the key is absent. The file is read, never sourced.
swarog_env_get() {
  local _swarog_eg_line _swarog_eg_value="" _swarog_eg_found=1
  [ -r "$2" ] || return 1
  while IFS= read -r _swarog_eg_line || [ -n "$_swarog_eg_line" ]; do
    _swarog_eg_line="${_swarog_eg_line%$'\r'}"
    case "$_swarog_eg_line" in
      "$3="*) _swarog_eg_value="${_swarog_eg_line#*=}"; _swarog_eg_found=0 ;;
    esac
  done <"$2"
  printf -v "$1" '%s' "$_swarog_eg_value"
  return "$_swarog_eg_found"
}

# swarog_env_db_password OUTVAR file target: the database password the env file
# holds (compose: SWAROG_DB_PASSWORD; native: the password in DATABASE_URL).
swarog_env_db_password() {
  local _swarog_dp_value
  case "$3" in
    compose) swarog_env_get _swarog_dp_value "$2" SWAROG_DB_PASSWORD || return 1 ;;
    native)
      swarog_env_get _swarog_dp_value "$2" DATABASE_URL || return 1
      _swarog_dp_value="${_swarog_dp_value#postgres://swarog:}"
      _swarog_dp_value="${_swarog_dp_value%%@*}"
      ;;
    *) _swarog_err "unknown env target '$3'"; return 1 ;;
  esac
  printf -v "$1" '%s' "$_swarog_dp_value"
}

# swarog_env_check_features file features: the profile rule. A missing file
# passes; a file without SWAROG_FEATURES was written for profile-full; a
# selection whose module set differs from the recorded one is refused.
swarog_env_check_features() {
  local file="$1" features="$2" recorded recorded_set selected_set
  [ -e "$file" ] || return 0
  swarog_env_get recorded "$file" SWAROG_FEATURES || recorded=profile-full
  swarog_module_set recorded_set "$recorded" || { _swarog_err "$file records SWAROG_FEATURES=$recorded, which is not a valid selection"; return 1; }
  swarog_module_set selected_set "$features" || return 1
  if [ "$recorded_set" != "$selected_set" ]; then
    _swarog_err "$file was written for SWAROG_FEATURES=$recorded ($recorded_set)"
    _swarog_err "this run selected '$features' ($selected_set)"
    _swarog_err "the env file is never rewritten: set SWAROG_FEATURES in $file to the selection you want and re-run with it"
    return 1
  fi
}

# swarog_env_write --target compose|native --file <path> --host <host>
#   --features <cargo feature string> [--lore-audience]
# Writes the env file unless it exists. compose: the keys compose.yaml reads
# from .env. native: also what compose.yaml sets inline (database, ports, paths),
# with the database role and name swarog on 127.0.0.1. LORE_* only when lore is
# selected, MAIL_* only when mail is.
swarog_env_write() {
  local target="" file="" host="" features="" have_features=0 lore_audience=0 url_host set
  while [ $# -gt 0 ]; do
    case "$1" in
      --target) [ $# -ge 2 ] || { _swarog_err "--target needs a value"; return 1; }; target="$2"; shift ;;
      --file) [ $# -ge 2 ] || { _swarog_err "--file needs a path"; return 1; }; file="$2"; shift ;;
      --host) [ $# -ge 2 ] || { _swarog_err "--host needs a value"; return 1; }; host="$2"; shift ;;
      --features) [ $# -ge 2 ] || { _swarog_err "--features needs a value"; return 1; }; features="$2"; have_features=1; shift ;;
      --lore-audience) lore_audience=1 ;;
      *) _swarog_err "swarog_env_write: unknown argument $1"; return 1 ;;
    esac
    shift
  done
  case "$target" in
    compose|native) ;;
    *) _swarog_err "swarog_env_write: --target must be compose or native"; return 1 ;;
  esac
  [ -n "$file" ] && [ -n "$host" ] && [ "$have_features" = 1 ] || { _swarog_err "swarog_env_write: --file, --host and --features are required"; return 1; }
  swarog_module_set set "$features" || return 1
  local has_lore=0 has_mail=0
  case " $set " in *" lore "*) has_lore=1 ;; esac
  case " $set " in *" mail "*) has_mail=1 ;; esac
  if [ "$lore_audience" = 1 ] && [ "$has_lore" = 0 ]; then
    _swarog_err "--lore-audience needs the lore module in the selection"
    return 1
  fi
  if [ -e "$file" ]; then
    echo "${SWAROG_INSTALLER:-install}: $file exists, left unchanged"
    return 0
  fi
  url_host="$(swarog_url_host "$host")"
  # The subshell keeps umask and the secrets out of the caller; noclobber makes
  # a file that appeared since the check fail instead of being overwritten. It
  # runs left of ||, where set -e is off, so each step exits on failure itself.
  (
    set -o noclobber
    umask 077
    mkdir -p "$(dirname "$file")" || exit 1
    db_password="$(openssl rand -hex 24)" || exit 1
    # Standard base64 of exactly 32 bytes: what accounts' SigningKek::parse accepts.
    kek="$(openssl rand -base64 32)" || exit 1
    {
      if [ "$target" = compose ]; then
        echo "SWAROG_DB_PASSWORD=$db_password"
        echo "ACCOUNTS_SIGNING_KEK=$kek"
        echo "SWAROG_BIND=0.0.0.0"
        echo "SWAROG_HTTP_PORT=443"
        echo "TLS_MODE=files"
        echo "TLS_CERT_PATH=/tls/cert.pem"
        echo "TLS_KEY_PATH=/tls/key.pem"
      else
        echo "DATABASE_URL=postgres://swarog:$db_password@127.0.0.1:5432/swarog?sslmode=disable"
        echo "ACCOUNTS_SIGNING_KEK=$kek"
        echo "PORT=:443"
        echo "PLAYER_EDGE_ADDR=:9100"
        echo "DATABASE_POOL_MAX_CONNECTIONS=20"
        echo "ACME_CACHE_DIR=/var/lib/swarog/acme"
        echo "TLS_MODE=files"
        echo "TLS_CERT_PATH=/etc/swarog/tls/cert.pem"
        echo "TLS_KEY_PATH=/etc/swarog/tls/key.pem"
      fi
      echo "ACCOUNTS_OIDC_ISSUER=https://$url_host/accounts/oidc"
      if [ "$has_lore" = 1 ]; then
        echo "LORE_LOGIN_AUDIENCE=lore-cli"
      fi
      if [ "$has_mail" = 1 ]; then
        echo "MAIL_PROVIDER=log"
        # Mail goes to the log; an IP literal is not a routable sender domain.
        echo "MAIL_FROM=noreply@localhost"
      fi
      if [ "$lore_audience" = 1 ]; then
        echo "LORE_AUDIENCE=https://$url_host/lore"
        echo "LORE_RESOURCE_TEMPLATE=https://$url_host/lore/repo/{id}"
        echo "LORE_ROOT_DOMAINS=$host"
      fi
      echo "SWAROG_FEATURES=$features"
    } >"$file" || exit 1
    chmod 600 "$file" || exit 1
  ) || { _swarog_err "writing $file failed"; return 1; }
  echo "${SWAROG_INSTALLER:-install}: wrote $file (mode 600)"
}
