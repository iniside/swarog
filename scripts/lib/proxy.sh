#!/usr/bin/env bash
# The Caddy reverse proxy of lore-install.sh: the pinned release binary, its
# unit, the Caddyfile and the readiness waits. Source from the repository root
# after scripts/lib/modules.sh (_swarog_err). Messages are prefixed with
# SWAROG_INSTALLER. The text builders print to stdout and touch nothing.

# The pinned Caddy release, installed from its GitHub release tarball.
SWAROG_CADDY_VERSION=2.11.9
SWAROG_CADDY_ASSET="caddy_${SWAROG_CADDY_VERSION}_linux_amd64.tar.gz"
SWAROG_CADDY_CHECKSUMS="caddy_${SWAROG_CADDY_VERSION}_checksums.txt"
SWAROG_CADDY_RELEASE="https://github.com/caddyserver/caddy/releases/download/v${SWAROG_CADDY_VERSION}"

# swarog_caddyfile swarog_domain lore_domain acme_email: the Caddyfile. The portal
# is one upstream. On the Swarog site gRPC (lore.user.v1) goes over h2c and
# everything else over HTTP/1.1, because the WebSocket /push cannot cross an
# HTTP/2 upstream; the matcher route is first, the catch-all last.
swarog_caddyfile() {
  if [ -n "$3" ]; then
    printf '{\n\temail %s\n}\n\n' "$3"
  fi
  printf '%s {\n\treverse_proxy 127.0.0.1:8081\n}\n\n' "$2"
  printf '%s {\n' "$1"
  printf '\t@grpc path /lore.user.v1.*\n'
  printf '\treverse_proxy @grpc h2c://127.0.0.1:8080\n'
  printf '\treverse_proxy 127.0.0.1:8080\n'
  printf '}\n'
}

# swarog_caddy_unit: the systemd unit of the caddy user's proxy, the only
# process that binds 80 and 443. Certificates and state live in /var/lib/caddy.
swarog_caddy_unit() {
  cat <<'UNIT'
[Unit]
Description=Caddy reverse proxy for Swarog and the Lore portal
After=network-online.target
Wants=network-online.target

[Service]
Type=notify
User=caddy
Group=caddy
Environment=XDG_DATA_HOME=/var/lib/caddy XDG_CONFIG_HOME=/var/lib/caddy
ExecStart=/usr/local/bin/caddy run --config /etc/caddy/Caddyfile --adapter caddyfile
ExecReload=/usr/local/bin/caddy reload --config /etc/caddy/Caddyfile --adapter caddyfile --force
StateDirectory=caddy
StateDirectoryMode=0700
WorkingDirectory=/var/lib/caddy
TimeoutStopSec=5s
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
Restart=on-failure
RestartSec=5
LimitNOFILE=1048576

[Install]
WantedBy=multi-user.target
UNIT
}

# swarog_checksum_of OUTVAR checksums_file asset: the hex digest the release's
# checksums file ('<hex>  <asset>' lines) lists for asset. Returns 1 when the
# asset is not listed exactly once.
swarog_checksum_of() {
  local _swarog_co_line _swarog_co_sum="" _swarog_co_n=0
  while IFS= read -r _swarog_co_line || [ -n "$_swarog_co_line" ]; do
    _swarog_co_line="${_swarog_co_line%$'\r'}"
    case "$_swarog_co_line" in
      *" $3"|*" *$3")
        _swarog_co_sum="${_swarog_co_line%% *}"
        _swarog_co_n=$((_swarog_co_n + 1)) ;;
    esac
  done <"$2"
  if [ "$_swarog_co_n" != 1 ]; then
    _swarog_err "$2 lists $3 $_swarog_co_n times"
    return 1
  fi
  case "$_swarog_co_sum" in
    ""|*[!0-9a-f]*) _swarog_err "$2 has no hex digest for $3"; return 1 ;;
  esac
  printf -v "$1" '%s' "$_swarog_co_sum"
}

# swarog_caddy_install: /usr/local/bin/caddy at SWAROG_CADDY_VERSION, from the
# release tarball whose SHA-512 matches the release's checksums file. Skipped
# when that version is installed already. x86_64 only (the pinned asset).
swarog_caddy_install() {
  local dest=/usr/local/bin/caddy dir want got
  if [ -x "$dest" ] && "$dest" version 2>/dev/null | grep -q "^v${SWAROG_CADDY_VERSION}\( \|$\)"; then
    echo "${SWAROG_INSTALLER:-install}: caddy v${SWAROG_CADDY_VERSION} is installed"
    return 0
  fi
  [ "$(uname -m)" = x86_64 ] || { _swarog_err "the pinned caddy asset is linux_amd64; this host is $(uname -m)"; return 1; }
  dir="$(mktemp -d)" || return 1
  if ! curl -fsSL -o "$dir/$SWAROG_CADDY_ASSET" "$SWAROG_CADDY_RELEASE/$SWAROG_CADDY_ASSET" \
    || ! curl -fsSL -o "$dir/checksums.txt" "$SWAROG_CADDY_RELEASE/$SWAROG_CADDY_CHECKSUMS"; then
    _swarog_err "downloading caddy v${SWAROG_CADDY_VERSION} from $SWAROG_CADDY_RELEASE failed"
    rm -rf "$dir"
    return 1
  fi
  if ! swarog_checksum_of want "$dir/checksums.txt" "$SWAROG_CADDY_ASSET"; then
    rm -rf "$dir"
    return 1
  fi
  got="$(sha512sum "$dir/$SWAROG_CADDY_ASSET")"
  got="${got%% *}"
  if [ "$got" != "$want" ]; then
    _swarog_err "$SWAROG_CADDY_ASSET has SHA-512 $got; the release's checksums file lists $want"
    rm -rf "$dir"
    return 1
  fi
  mkdir "$dir/x" && tar -xzf "$dir/$SWAROG_CADDY_ASSET" -C "$dir/x" caddy \
    && install -m 755 -o root -g root "$dir/x/caddy" "$dest.new" && mv -f "$dest.new" "$dest" \
    || { _swarog_err "installing caddy into $dest failed"; rm -rf "$dir"; return 1; }
  rm -rf "$dir"
  echo "${SWAROG_INSTALLER:-install}: installed caddy v${SWAROG_CADDY_VERSION} (SHA-512 checked) in $dest"
}

# _swarog_ufw_allows status port: whether ufw's status text holds an ALLOW rule
# whose ports (a list, a range, any protocol but udp) take TCP port.
_swarog_ufw_allows() {
  awk -v p="$2" '
    /ALLOW/ {
      spec = $1; proto = ""; n = index(spec, "/")
      if (n) { proto = substr(spec, n + 1); spec = substr(spec, 1, n - 1) }
      if (proto == "udp") next
      k = split(spec, parts, ",")
      for (i = 1; i <= k; i++) {
        m = split(parts[i], r, ":")
        if (m == 1 && parts[i] == p) found = 1
        if (m == 2 && p + 0 >= r[1] + 0 && p + 0 <= r[2] + 0) found = 1
      }
    }
    END { exit !found }' <<<"$1"
}

# swarog_firewall_open_for_caddy: when firewalld or ufw is active, TCP 80 and 443
# are open in it (firewalld: its default zone). Returns 1 with the commands that
# open them otherwise, so Caddy's certificate wait never runs into a closed port.
swarog_firewall_open_for_caddy() {
  local missing="" status port
  if command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd --query-service=http >/dev/null 2>&1 || firewall-cmd --query-port=80/tcp >/dev/null 2>&1 \
      || missing="$missing 80"
    firewall-cmd --query-service=https >/dev/null 2>&1 || firewall-cmd --query-port=443/tcp >/dev/null 2>&1 \
      || missing="$missing 443"
    if [ -n "$missing" ]; then
      _swarog_err "firewalld is active and TCP$missing is closed; run 'firewall-cmd --permanent --add-service=http --add-service=https && firewall-cmd --reload' and re-run"
      return 1
    fi
  fi
  if command -v ufw >/dev/null 2>&1; then
    status="$(ufw status verbose 2>/dev/null)" || status=""
    case "$status" in
      "Status: active"*) ;;
      *) return 0 ;;
    esac
    case "$status" in
      *"allow (incoming)"*) return 0 ;;
    esac
    for port in 80 443; do
      _swarog_ufw_allows "$status" "$port" || missing="$missing $port"
    done
    if [ -n "$missing" ]; then
      _swarog_err "ufw is active and TCP$missing is closed; run 'ufw allow 80/tcp && ufw allow 443/tcp' and re-run"
      return 1
    fi
  fi
}

# swarog_ports_free_for_caddy port...: each TCP port is free or held by caddy
# (a re-run). Returns 1 naming the holder otherwise. Needs ss and root.
swarog_ports_free_for_caddy() {
  local port held
  for port in "$@"; do
    held="$(ss -Hltnp "sport = :$port")" || { _swarog_err "ss failed"; return 1; }
    [ -z "$held" ] && continue
    case "$held" in
      *'"caddy"'*) ;;
      *) _swarog_err "TCP port $port is in use: $held; free it for caddy"; return 1 ;;
    esac
  done
}

# swarog_wait_http label url logs_hint [curl args...]: polls url every 5 s for
# 5 minutes until it answers 2xx. Returns 1, naming logs_hint, when it never does.
swarog_wait_http() {
  local label="$1" url="$2" logs_hint="$3" i=0
  local prefix="${SWAROG_INSTALLER:-install}"
  shift 3
  echo "$prefix: waiting for $url"
  while [ "$i" -lt 60 ]; do
    if curl -fsS --connect-timeout 5 --max-time 10 -o /dev/null "$@" "$url" 2>/dev/null; then
      echo "$prefix: $label is ready"
      return 0
    fi
    i=$((i + 1))
    sleep 5
  done
  echo "$prefix: $url did not answer in 5 minutes; see '$logs_hint'" >&2
  return 1
}
