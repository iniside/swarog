#!/usr/bin/env bash
# Runs lorehub's ignored test against a real, stock loreserver on throwaway data
# (modules/lorehub/src/tests/live_lore.rs), then removes the container and its files.
# Needs docker, node and the lore CLI. The test waits for the machine rollout lock like any other.
#
#   bash scripts/lore-live-test/loreserver.sh
#
# LORE_TEST_IMAGE, LORE_TEST_PORT and LORE_TEST_ISSUER_PORT override the server image (v0.16.0) and the ports.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
image=${LORE_TEST_IMAGE:-ghcr.io/epicgames/lore/loreserver@sha256:7a2fb1ba6e68f4e1a3dff8583aabf9e345d8d535b75e3517f9043af620b9fbe2}
port=${LORE_TEST_PORT:-26347}
issuer_port=${LORE_TEST_ISSUER_PORT:-26346}
container=swarog-lore-live-test-$$

# A path as docker, node and lore read it: the Windows form under Git Bash.
native() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else printf '%s' "$1"; fi; }

work=$(native "$(mktemp -d)")
issuer=
cleanup() {
  docker rm -f "$container" >/dev/null 2>&1 || true
  [ -z "$issuer" ] || kill "$issuer" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

wait_for() {
  local what=$1
  shift
  for _ in $(seq 1 60); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.5
  done
  echo "lore-live-test: $what did not come up" >&2
  docker logs --tail 20 "$container" >&2 || true
  return 1
}

node "$(native "$here/issuer.mjs")" "$issuer_port" "$work" &
issuer=$!
wait_for "the issuer" test -s "$work/reader"

cat >"$work/docker.toml" <<EOF
[immutable_store.local]
path = "/data"

[mutable_store.local]
path = "/data"

[server.auth]
jwt_issuer = ["http://host.docker.internal:$issuer_port"]
jwt_audience = ["lore"]
resource_claim = "resources"

[server.auth.oidc]
client_id = "lore-live-test"
resource_template = "urc-{id}"
EOF
MSYS_NO_PATHCONV=1 docker run -d --name "$container" --add-host host.docker.internal:host-gateway \
  -p "127.0.0.1:$port:41337/tcp" -p "127.0.0.1:$port:41337/udp" \
  -v "$work/docker.toml:/etc/lore/config/docker.toml:ro" "$image" >/dev/null

# The lore CLI on its own state, never the user's login.
export LORE_GLOBAL_PATH="$work/global" LORE_AUTH_PATH="$work/auth"
LORE_ACCESS_TOKEN=$(cat "$work/admin")
export LORE_ACCESS_TOKEN
mkdir -p "$work/global" "$work/auth" "$work/repo"
(
  cd "$work/repo"
  echo content >text.txt
  wait_for "loreserver" lore repository create "lore://127.0.0.1:$port/live"
  lore stage --scan . >/dev/null
  lore commit init >/dev/null
  lore push >/dev/null
)

cd "$here/../.."
LORE_TEST_URL="http://127.0.0.1:$port" LORE_TEST_REPOSITORY=live \
  LORE_TEST_ADMIN_TOKEN=$LORE_ACCESS_TOKEN LORE_TEST_READ_TOKEN=$(cat "$work/reader") \
  cargo run -q -p verifyctl -- test -- -p lorehub --lib a_real_loreserver -- --ignored
