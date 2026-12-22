#!/usr/bin/env bash
# Runs an ignored test against a real, stock loreserver on throwaway data, then removes the container
# and its files: lorehub's (modules/lorehub/src/tests/live_lore.rs), or with `portal` the portal's
# download of a file over 1 GiB (portal/src/lore/transfer_tests.rs; needs 3 GB of disk).
# Needs docker, node and the lore CLI. The test waits for the machine rollout lock like any other.
#
#   bash scripts/lore-live-test/loreserver.sh [portal]
#
# LORE_TEST_IMAGE, LORE_TEST_PORT and LORE_TEST_ISSUER_PORT override the server image (v0.16.0) and the ports.
set -euo pipefail

case ${1:-lorehub} in
  lorehub | portal) suite=${1:-lorehub} ;;
  *)
    echo "lore-live-test: no suite '$1'; it is lorehub or portal" >&2
    exit 2
    ;;
esac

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
  # -v: the image keeps /data in a volume of its own, which would outlive the container.
  docker rm -fv "$container" >/dev/null 2>&1 || true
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
  [ "$suite" = lorehub ] || head -c 1200000000 /dev/urandom >large.bin
  wait_for "loreserver" lore repository create "lore://127.0.0.1:$port/live"
  lore stage --scan . >/dev/null
  lore commit init >/dev/null
  lore push >/dev/null
)

if [ "$suite" = portal ]; then
  # A field of the CLI's JSON answers, one object to a line.
  field() { sed -n "s/.*\"$1\":\"\([0-9a-f]*\)\".*/\1/p" | head -n 1; }
  file=$(cd "$work/repo" && lore --json file info large.bin)
  repository=$(cd "$work/repo" && lore repository info | sed -n '1s/.*(\([0-9a-f]*\)).*/\1/p')
  cd "$here/../.."
  LORE_TEST_URL="http://127.0.0.1:$port" LORE_TEST_READ_TOKEN=$(cat "$work/reader") \
    LORE_TEST_REPOSITORY_ID=$repository LORE_TEST_FILE="$work/repo/large.bin" \
    LORE_TEST_FILE_HASH=$(field hash <<<"$file") LORE_TEST_FILE_CONTEXT=$(field context <<<"$file") \
    cargo run -q -p verifyctl -- test -- -p portal a_real_loreserver -- --ignored --nocapture
  exit
fi

cd "$here/../.."
LORE_TEST_URL="http://127.0.0.1:$port" LORE_TEST_REPOSITORY=live \
  LORE_TEST_ADMIN_TOKEN=$LORE_ACCESS_TOKEN LORE_TEST_READ_TOKEN=$(cat "$work/reader") \
  cargo run -q -p verifyctl -- test -- -p lorehub --lib a_real_loreserver -- --ignored
