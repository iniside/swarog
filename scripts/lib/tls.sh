#!/usr/bin/env bash
# TLS and readiness helpers shared by the Swarog installers. Defines
# swarog_tls_san, swarog_tls_self_signed, swarog_readyz_connect_to and
# swarog_wait_ready. Source after scripts/lib/env.sh (swarog_url_host).
# Messages are prefixed with SWAROG_INSTALLER.

# swarog_tls_san host: the subjectAltName entry for host; an IPv4 address (or any
# host with ':', an IPv6 literal) gets an IP SAN, a name a DNS SAN.
swarog_tls_san() {
  if printf '%s' "$1" | grep -Eq '^[0-9]{1,3}(\.[0-9]{1,3}){3}$' || [ "${1#*:}" != "$1" ]; then
    printf 'IP:%s' "$1"
  else
    printf 'DNS:%s' "$1"
  fi
}

# swarog_tls_self_signed dir host owner key_mode: creates dir/cert.pem and
# dir/key.pem (self-signed, SAN for host) unless either exists, chowns both to
# owner (chown syntax) and sets the key to key_mode, the certificate to 644. dir
# must exist. Returns 1, with a message, when a step fails.
swarog_tls_self_signed() {
  local dir="$1" host="$2" owner="$3" key_mode="$4" san
  local prefix="${SWAROG_INSTALLER:-install}"
  if [ -e "$dir/cert.pem" ] || [ -e "$dir/key.pem" ]; then
    echo "$prefix: $dir/cert.pem or $dir/key.pem exists, left unchanged"
    return 0
  fi
  san="$(swarog_tls_san "$host")"
  # CA:FALSE: webpki refuses a CA certificate as an end-entity certificate. The
  # caller may run this left of ||, where set -e is off: each step checks itself.
  ( umask 077
    openssl req -x509 -newkey rsa:3072 -sha256 -days 825 -nodes \
      -keyout "$dir/key.pem" -out "$dir/cert.pem" -subj "/CN=$host" \
      -addext "basicConstraints=critical,CA:FALSE" \
      -addext "subjectAltName=$san" \
      -addext "extendedKeyUsage=serverAuth" \
      -addext "keyUsage=critical,digitalSignature,keyEncipherment" 2>/dev/null ) \
    || { echo "$prefix: openssl could not create $dir/cert.pem and key.pem" >&2; return 1; }
  chmod 644 "$dir/cert.pem" && chmod "$key_mode" "$dir/key.pem" \
    || { echo "$prefix: chmod of $dir/cert.pem or key.pem failed" >&2; return 1; }
  chown "$owner" "$dir/key.pem" "$dir/cert.pem" \
    || { echo "$prefix: chown $owner $dir/key.pem failed: the server could not read the key" >&2; return 1; }
  echo "$prefix: created $dir/cert.pem and $dir/key.pem (SAN $san)"
}

# swarog_readyz_connect_to host: the curl --connect-to value that sends
# https://<host>/readyz to 127.0.0.1:443, so the check never depends on reaching
# the host's public address (NAT, a firewall, no hairpin). --connect-to, not
# --resolve: it applies to IP literals too, and keeps SNI and the certificate
# check on host.
swarog_readyz_connect_to() {
  printf '%s:443:127.0.0.1:443' "$(swarog_url_host "$1")"
}

# swarog_wait_ready host cacert logs_hint: polls https://<host>/readyz on
# 127.0.0.1:443, trusting cacert, every 5 s for 5 minutes. Returns 1, with a
# message naming logs_hint, when it never turns green.
swarog_wait_ready() {
  local host="$1" cacert="$2" logs_hint="$3" url_host connect_to i=0
  local prefix="${SWAROG_INSTALLER:-install}"
  url_host="$(swarog_url_host "$host")"
  connect_to="$(swarog_readyz_connect_to "$host")"
  echo "$prefix: waiting for https://$url_host/readyz (via 127.0.0.1)"
  while [ "$i" -lt 60 ]; do
    if curl -fsS --connect-to "$connect_to" --cacert "$cacert" -o /dev/null \
      "https://$url_host/readyz" 2>/dev/null; then
      echo "$prefix: server is ready"
      return 0
    fi
    i=$((i + 1))
    sleep 5
  done
  echo "$prefix: /readyz did not turn green in 5 minutes; see '$logs_hint'" >&2
  return 1
}
