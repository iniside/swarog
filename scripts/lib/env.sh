#!/usr/bin/env bash
# The env file of a Swarog monolith install. Source after scripts/lib/modules.sh
# and swarog_modules_load. Defines swarog_url_host, swarog_env_get,
# swarog_env_db_password, swarog_env_check_features and swarog_env_write, and
# for a monolith behind a reverse proxy (lore-install.sh) swarog_grpc_url_host,
# swarog_proxied_lore_env, swarog_env_write_proxied and swarog_env_check_proxied.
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

# _swarog_env_append file line: adds KEY=value as a line of its own.
_swarog_env_append() {
  local file="$1" line="$2"
  (
    umask 077
    if [ -s "$file" ] && [ -n "$(tail -c 1 "$file")" ]; then
      echo >>"$file" || exit 1
    fi
    printf '%s\n' "$line" >>"$file" || exit 1
  ) || { _swarog_err "writing ${line%%=*} to $file failed"; return 1; }
}

# swarog_env_ensure_webhooks_kek file: appends WEBHOOKS_SECRETS_KEK (standard base64 of 32 random
# bytes, what webhooks' Kek::required accepts) when the file holds none, and keeps an existing one:
# a redeploy of a host installed before webhooks gets the key the new server refuses to boot
# without. It seals the webhook subscription secrets, so a changed value strands them. The
# outbound allowlist (WEBHOOKS_OUTBOUND_ALLOWLIST) is never written: unset means empty.
swarog_env_ensure_webhooks_kek() {
  local file="$1" have="" key
  swarog_env_get have "$file" WEBHOOKS_SECRETS_KEK || have=""
  [ -z "$have" ] || return 0
  key="$(openssl rand -base64 32)" || { _swarog_err "openssl rand failed"; return 1; }
  _swarog_env_append "$file" "WEBHOOKS_SECRETS_KEK=$key" || return 1
  echo "${SWAROG_INSTALLER:-install}: $file: WEBHOOKS_SECRETS_KEK generated"
}

swarog_env_ensure_store_return_origins() {
  local file="$1" origin="$2" have=""
  swarog_env_get have "$file" STORE_RETURN_ORIGINS || have=""
  [ -z "$have" ] || return 0
  _swarog_env_append "$file" "STORE_RETURN_ORIGINS=$origin" || return 1
  echo "${SWAROG_INSTALLER:-install}: $file: STORE_RETURN_ORIGINS=$origin added"
}

swarog_env_ensure_erp_provider() {
  local file="$1" have=""
  swarog_env_get have "$file" ERP_PROVIDER || have=""
  [ -z "$have" ] || return 0
  _swarog_env_append "$file" "ERP_PROVIDER=fake" || return 1
  echo "${SWAROG_INSTALLER:-install}: $file: ERP_PROVIDER=fake added"
}

# For an env file older than mail in its profile; one of the two keys set is the
# operator's own choice, and the server names the missing one.
swarog_env_ensure_mail() {
  local file="$1" provider="" from=""
  swarog_env_get provider "$file" MAIL_PROVIDER || provider=""
  swarog_env_get from "$file" MAIL_FROM || from=""
  [ -z "$provider$from" ] || return 0
  _swarog_env_append "$file" "MAIL_PROVIDER=log" || return 1
  _swarog_env_append "$file" "MAIL_FROM=noreply@localhost" || return 1
  echo "${SWAROG_INSTALLER:-install}: $file: MAIL_PROVIDER=log and MAIL_FROM=noreply@localhost added; no mail leaves this server"
}

# swarog_env_write --target compose|native --file <path> --host <host>
#   --features <cargo feature string>
# Writes the env file unless it exists. compose: the keys compose.yaml reads
# from .env. native: also what compose.yaml sets inline (database, ports, paths),
# with the database role and name swarog on 127.0.0.1. LORE_* and LOREHUB_* only
# when lorehub is selected, MAIL_* only when mail is, ERP_PROVIDER only when erp is.
swarog_env_write() {
  local target="" file="" host="" features="" have_features=0 url_host set
  while [ $# -gt 0 ]; do
    case "$1" in
      --target) [ $# -ge 2 ] || { _swarog_err "--target needs a value"; return 1; }; target="$2"; shift ;;
      --file) [ $# -ge 2 ] || { _swarog_err "--file needs a path"; return 1; }; file="$2"; shift ;;
      --host) [ $# -ge 2 ] || { _swarog_err "--host needs a value"; return 1; }; host="$2"; shift ;;
      --features) [ $# -ge 2 ] || { _swarog_err "--features needs a value"; return 1; }; features="$2"; have_features=1; shift ;;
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
  local has_lorehub=0 has_mail=0 has_webhooks=0 has_erp=0 has_store=0
  case " $set " in *" lorehub "*) has_lorehub=1 ;; esac
  case " $set " in *" webhooks "*) has_webhooks=1 ;; esac
  case " $set " in *" mail "*) has_mail=1 ;; esac
  case " $set " in *" erp "*) has_erp=1 ;; esac
  case " $set " in *" store "*) has_store=1 ;; esac
  if [ -e "$file" ]; then
    [ "$has_webhooks" = 0 ] || swarog_env_ensure_webhooks_kek "$file" || return 1
    [ "$has_mail" = 0 ] || swarog_env_ensure_mail "$file" || return 1
    [ "$has_erp" = 0 ] || swarog_env_ensure_erp_provider "$file" || return 1
    [ "$has_store" = 0 ] || swarog_env_ensure_store_return_origins "$file" "https://$(swarog_url_host "$host")" || return 1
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
    webhooks_kek="$(openssl rand -base64 32)" || exit 1
    {
      if [ "$target" = compose ]; then
        echo "SWAROG_DB_PASSWORD=$db_password"
        echo "ACCOUNTS_SIGNING_KEK=$kek"
        [ "$has_webhooks" = 0 ] || echo "WEBHOOKS_SECRETS_KEK=$webhooks_kek"
        echo "SWAROG_BIND=0.0.0.0"
        echo "SWAROG_HTTP_PORT=443"
        echo "TLS_MODE=files"
        echo "TLS_CERT_PATH=/tls/cert.pem"
        echo "TLS_KEY_PATH=/tls/key.pem"
      else
        echo "DATABASE_URL=postgres://swarog:$db_password@127.0.0.1:5432/swarog?sslmode=disable"
        echo "ACCOUNTS_SIGNING_KEK=$kek"
        [ "$has_webhooks" = 0 ] || echo "WEBHOOKS_SECRETS_KEK=$webhooks_kek"
        echo "PORT=:443"
        echo "CLIENT_EDGE_ADDR=:9100"
        echo "DATABASE_POOL_MAX_CONNECTIONS=20"
        echo "ACME_CACHE_DIR=/var/lib/swarog/acme"
        echo "TLS_MODE=files"
        echo "TLS_CERT_PATH=/etc/swarog/tls/cert.pem"
        echo "TLS_KEY_PATH=/etc/swarog/tls/key.pem"
      fi
      echo "ACCOUNTS_OIDC_ISSUER=https://$url_host/accounts/oidc"
      if [ "$has_lorehub" = 1 ]; then
        echo "LORE_LOGIN_AUDIENCE=lore-cli"
      fi
      if [ "$has_mail" = 1 ]; then
        echo "MAIL_PROVIDER=log"
        # Mail goes to the log; an IP literal is not a routable sender domain.
        echo "MAIL_FROM=noreply@localhost"
      fi
      if [ "$has_erp" = 1 ]; then
        echo "ERP_PROVIDER=fake"
      fi
      if [ "$has_store" = 1 ]; then
        echo "STORE_RETURN_ORIGINS=https://$url_host"
      fi
      echo "SWAROG_FEATURES=$features"
    } >"$file" || exit 1
    chmod 600 "$file" || exit 1
  ) || { _swarog_err "writing $file failed"; return 1; }
  echo "${SWAROG_INSTALLER:-install}: wrote $file (mode 600)"
}

# swarog_root_domain_ok name: whether name passes the server's root-domain rule
# (authzapi::root_domain_refusal): at most 253 bytes, '.'-separated labels of
# 1-63 bytes of a-z, 0-9 and inner '-'. An IPv4 literal passes; uppercase does not.
swarog_root_domain_ok() {
  local name="$1" label labels
  [ -n "$name" ] && [ "${#name}" -le 253 ] || return 1
  case "$name" in
    *[!abcdefghijklmnopqrstuvwxyz0123456789.-]*|.*|*.|*..*) return 1 ;;
  esac
  IFS=. read -r -a labels <<<"$name"
  for label in "${labels[@]}"; do
    [ "${#label}" -le 63 ] || return 1
    case "$label" in
      -*|*-) return 1 ;;
    esac
  done
}

# swarog_lower_url_authority OUTVAR url: url with its scheme and authority (host
# and port) lowercased and its path kept; a value without "://" is kept as given.
swarog_lower_url_authority() {
  local _swarog_lu_scheme _swarog_lu_rest _swarog_lu_auth _swarog_lu_out="$2"
  case "$2" in
    *://*)
      _swarog_lu_scheme="${2%%://*}"
      _swarog_lu_rest="${2#*://}"
      _swarog_lu_auth="${_swarog_lu_rest%%/*}"
      _swarog_lu_out="${_swarog_lu_scheme,,}://${_swarog_lu_auth,,}${_swarog_lu_rest#"$_swarog_lu_auth"}"
      ;;
  esac
  printf -v "$1" '%s' "$_swarog_lu_out"
}

# swarog_grpc_url_host OUTVAR url: the host of an http:// or https:// URL,
# lowercased. Returns 1, with a message, for another scheme, a URL with user
# info, an IPv6 literal, or a host the server refuses as a root domain
# (swarog_root_domain_ok): the host becomes one of LORE_ROOT_DOMAINS.
swarog_grpc_url_host() {
  local _swarog_gh_rest _swarog_gh_auth _swarog_gh_host
  case "$2" in
    http://*|https://*) ;;
    *) _swarog_err "'$2' is not an http:// or https:// URL"; return 1 ;;
  esac
  _swarog_gh_rest="${2#*://}"
  _swarog_gh_auth="${_swarog_gh_rest%%/*}"
  case "$_swarog_gh_auth" in
    *@*) _swarog_err "'$2' holds user info; give the bare URL"; return 1 ;;
    \[*) _swarog_err "'$2' has an IPv6 host; LORE_ROOT_DOMAINS takes DNS names and IPv4 only, so give a DNS name or an IPv4 address"; return 1 ;;
    *) _swarog_gh_host="${_swarog_gh_auth%%:*}" ;;
  esac
  _swarog_gh_host="${_swarog_gh_host,,}"
  swarog_root_domain_ok "$_swarog_gh_host" \
    || { _swarog_err "'$2' has no host of '.'-separated labels of a-z, 0-9 and inner '-' (1-63 bytes each)"; return 1; }
  printf -v "$1" '%s' "$_swarog_gh_host"
}

# swarog_proxied_lore_env swarog_domain lore_host: the Lore keys of a monolith
# behind a reverse proxy at https://<swarog_domain>, whose loreserver is dialed
# at lore_host, one KEY=value per line. swarog_env_write_proxied writes them and
# swarog_env_check_proxied compares a written file against them.
swarog_proxied_lore_env() {
  local swarog="$1" lore_host="$2" roots
  roots="$swarog"
  [ "$lore_host" = "$swarog" ] || roots="$swarog,$lore_host"
  echo "ACCOUNTS_OIDC_ISSUER=https://$swarog/accounts/oidc"
  echo "LORE_LOGIN_AUDIENCE=lore-cli"
  # LORE_AUDIENCE and LORE_RESOURCE_TEMPLATE go together: a lone one fails startup.
  echo "LORE_AUDIENCE=https://$swarog/lore"
  echo "LORE_RESOURCE_TEMPLATE=https://$swarog/lore/repo/{id}"
  echo "LORE_ROOT_DOMAINS=$roots"
  echo "LOREHUB_CLONE_HOST=$lore_host"
  echo "ADMIN_DEPLOYMENT_NAME=$swarog"
}

# swarog_env_write_proxied --file <path> --swarog-domain <d> --lore-host <h>
#   --database-url <url>
# Writes the env file of a profile-lorehub monolith behind a reverse proxy on this
# host (plain HTTP on 127.0.0.1:8080, the client edge on 127.0.0.1:9100, no TLS
# keys) unless it exists. The signing KEK is generated here; the database URL is
# taken as given (the database and role exist already).
swarog_env_write_proxied() {
  local file="" swarog="" lore_host="" database_url=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --file|--swarog-domain|--lore-host|--database-url)
        [ $# -ge 2 ] || { _swarog_err "$1 needs a value"; return 1; }
        case "$1" in
          --file) file="$2" ;;
          --swarog-domain) swarog="$2" ;;
          --lore-host) lore_host="$2" ;;
          --database-url) database_url="$2" ;;
        esac
        shift ;;
      *) _swarog_err "swarog_env_write_proxied: unknown argument $1"; return 1 ;;
    esac
    shift
  done
  [ -n "$file" ] && [ -n "$swarog" ] && [ -n "$lore_host" ] \
    || { _swarog_err "swarog_env_write_proxied: --file, --swarog-domain and --lore-host are required"; return 1; }
  if [ -e "$file" ]; then
    swarog_env_ensure_webhooks_kek "$file" || return 1
    echo "${SWAROG_INSTALLER:-install}: $file exists, left unchanged"
    return 0
  fi
  [ -n "$database_url" ] || { _swarog_err "swarog_env_write_proxied: --database-url is required for a new file"; return 1; }
  # As swarog_env_write: a subshell for umask and the secrets, noclobber against
  # a file that appeared since the check.
  (
    set -o noclobber
    umask 077
    mkdir -p "$(dirname "$file")" || exit 1
    # Standard base64 of exactly 32 bytes: what accounts' SigningKek::parse accepts.
    kek="$(openssl rand -base64 32)" || exit 1
    webhooks_kek="$(openssl rand -base64 32)" || exit 1
    {
      echo "DATABASE_URL=$database_url"
      echo "ACCOUNTS_SIGNING_KEK=$kek"
      echo "WEBHOOKS_SECRETS_KEK=$webhooks_kek"
      echo "PORT=127.0.0.1:8080"
      echo "CLIENT_EDGE_ADDR=127.0.0.1:9100"
      echo "TRUSTED_PROXY_CIDRS=127.0.0.1/32,::1/128"
      swarog_proxied_lore_env "$swarog" "$lore_host"
      echo "SWAROG_FEATURES=profile-lorehub"
    } >"$file" || exit 1
    chmod 600 "$file" || exit 1
  ) || { _swarog_err "writing $file failed"; return 1; }
  echo "${SWAROG_INSTALLER:-install}: wrote $file (mode 600)"
}

# swarog_env_check_proxied file swarog_domain lore_host: a missing file passes;
# an existing one passes only when every key swarog_proxied_lore_env derives
# holds the value derived from these answers. The file is never rewritten, so a
# changed domain or loreserver host is refused with the wipe advice.
swarog_env_check_proxied() {
  local file="$1" line key want got differs=0
  [ -e "$file" ] || return 0
  while IFS= read -r line; do
    key="${line%%=*}"
    want="${line#*=}"
    swarog_env_get got "$file" "$key" || got="(unset)"
    if [ "$got" != "$want" ]; then
      _swarog_err "$file has $key=$got; these answers derive $key=$want"
      differs=1
    fi
  done < <(swarog_proxied_lore_env "$2" "$3")
  [ "$differs" = 0 ] && return 0
  _swarog_err "$file is never rewritten: to change the domains or the loreserver URL, stop swarog, delete $file"
  _swarog_err "and the files next to it (install.conf, clients.conf, portal.env), drop and recreate the database, and re-run"
  return 1
}
