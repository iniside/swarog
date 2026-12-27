#!/usr/bin/env bash
# Runs the ignored tests against a real, stock loreserver on throwaway data, then removes the container
# and its files: lorehub's (modules/lorehub/src/tests/live_lore.rs, live_merges.rs, live_changes.rs, live_suggestions.rs, live_uploads.rs), or with `portal` the portal's
# download of a file over 1 GiB (portal/src/lore/transfer_tests.rs; needs 3 GB of disk), with `portal-merges` the
# merge bases the portal reads (portal/src/lore/history_tests.rs), or with
# `loreclient` that crate's connection and merges over Lore's own crates (core/loreclient/src/tests.rs,
# live_tests.rs, live_squash_tests.rs, live_update_tests.rs, live_change_tests.rs, live_stored_tests.rs, live_branch_tests.rs, live_line_tests.rs); a word after it picks tests by name. `loreclient-measure` runs live_measure.rs of that
# crate in a release build, which prints memory and threads.
# Needs docker, node and the lore CLI. The test waits for the machine rollout lock like any other.
#
#   bash scripts/lore-live-test/loreserver.sh [portal|portal-merges|loreclient [name]|loreclient-measure]
#
# LORE_TEST_IMAGE, LORE_TEST_PORT and LORE_TEST_ISSUER_PORT override the server image (v0.16.0) and the ports.
set -euo pipefail

case ${1:-lorehub} in
  lorehub | portal | portal-merges | loreclient | loreclient-measure) suite=${1:-lorehub} ;;
  *)
    echo "lore-live-test: no suite '$1'; it is lorehub, portal, portal-merges, loreclient or loreclient-measure" >&2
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
  [ "$suite" != portal ] || head -c 1200000000 /dev/urandom >large.bin
  # The create can hang for good while the server starts; killed, the next try passes.
  wait_for "loreserver" timeout 20 lore repository create "lore://127.0.0.1:$port/live"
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
    cargo run -q -p verifyctl -- test -- -p portal a_real_loreserver_serves -- --ignored --nocapture
  exit
fi

if [ "$suite" = loreclient ] || [ "$suite" = loreclient-measure ]; then
  repository=$(cd "$work/repo" && lore repository info | sed -n '1s/.*(\([0-9a-f]*\)).*/\1/p')
  head=$(cd "$work/repo" && lore --json revision info | sed -n 's/.*"revision":"\([0-9a-f]\{64\}\)".*/\1/p' | head -n 1)
  cd "$here/../.."
  export LORE_TEST_LORE_URL="lore://127.0.0.1:$port" LORE_TEST_REPOSITORY_ID=$repository LORE_TEST_HEAD=$head
  LORE_TEST_READ_TOKEN=$(cat "$work/reader")
  export LORE_TEST_READ_TOKEN LORE_TEST_WORK="$work" LORE_TEST_ISSUER="127.0.0.1:$issuer_port"
  if [ "$suite" = loreclient-measure ]; then
    LORE_ALLOCATOR=system \
      cargo run -q -p verifyctl -- test -- --release -p loreclient measures_merges -- --ignored --nocapture --test-threads=1
    exit
  fi
  # One at a time: the tests are one process, which caps the merges it builds.
  cargo run -q -p verifyctl -- test -- -p loreclient "a_real_loreserver${2:+_$2}" -- --ignored --test-threads=1
  exit
fi

# The revisions a merge is asked about, as the test's own comment describes them.
heads="$work/heads"
(
  cd "$work/repo"
  save() {
    lore stage --scan --case rename . >/dev/null
    lore commit "$1" >/dev/null
    lore push >/dev/null
  }
  branch() {
    lore branch switch "$1" >/dev/null
    lore branch create "$2" >/dev/null
    lore push >/dev/null
  }
  mark() {
    local head
    head=$(lore --json revision info | sed -n 's/.*"revision":"\([0-9a-f]\{64\}\)".*/\1/p' | head -n 1)
    [ -n "$head" ] || { echo "lore-live-test: no head for $1" >&2; return 1; }
    echo "export LORE_TEST_$1=$head" >>"$heads"
  }
  mkdir -p Content/Maps Docs Texts
  for f in Content/Maps/a.umap Content/Maps/b.umap Docs/read.md Texts/one.txt Texts/two.txt; do echo base >"$f"; done
  branch main fork
  save files
  mark FORK
  branch fork source
  echo edited >Content/Maps/a.umap
  save source
  mark SOURCE
  branch source merge-source
  branch source update-source
  branch fork target
  echo edited >Texts/one.txt
  save target
  mark TARGET
  branch target merge-target
  branch target update-target
  lore branch switch source >/dev/null
  lore branch merge target --message "merge target" >/dev/null
  lore push >/dev/null
  mark MERGED
  lore branch switch target >/dev/null
  echo edited >Texts/two.txt
  save later
  mark TARGET_LATER
  branch fork moved
  mv Content between && mv between content
  rm -r Docs
  save moved
  mark MOVED
  if [ "$suite" = lorehub ]; then
    # Files the CLI cuts and stores, which the test stores again as an uploader does: around the size of one fragment,
    # one of many, and one whose parts are alike.
    branch fork cli-uploads
    mkdir Uploads
    for size in 1 262143 262144 262145 31457280; do head -c "$size" /dev/urandom >"Uploads/$size.bin"; done
    head -c 3000000 /dev/zero >Uploads/zeros.bin
    save uploads
    for f in Uploads/*.bin; do
      echo "$(basename "$f") $(lore --json file info "$f" | sed -n 's/.*"hash":"\([0-9a-f]*\)".*/\1/p' | head -n 1)"
    done >"$work/uploads"
    mkdir "$work/uploaded" && cp Uploads/*.bin "$work/uploaded"
  fi
  [ "$suite" = portal-merges ] || exit 0
  lore branch switch source >/dev/null
  echo edited >Content/Maps/b.umap
  save more
  lore branch merge target --message "merge target again" >/dev/null
  lore push >/dev/null
  mark MERGED_TWICE
  lore branch switch target >/dev/null
  lore branch merge source --message "merge source" >/dev/null
  lore push >/dev/null
  mark LANDED
  branch fork gone
  echo gone >Texts/two.txt
  save gone
  mark GONE
  lore branch switch fork >/dev/null
  lore branch archive gone >/dev/null
)
# shellcheck disable=SC1090
. "$heads"

if [ "$suite" = portal-merges ]; then
  repository=$(cd "$work/repo" && lore repository info | sed -n '1s/.*(\([0-9a-f]*\)).*/\1/p')
  cd "$here/../.."
  LORE_TEST_URL="http://127.0.0.1:$port" LORE_TEST_READ_TOKEN=$(cat "$work/reader") \
    LORE_TEST_REPOSITORY_ID=$repository \
    cargo run -q -p verifyctl -- test -- -p portal a_real_loreserver_names -- --ignored
  exit
fi

mint() { node -e 'fetch(process.argv[1]).then((r) => r.text()).then((t) => console.log(t.trim()))' "http://127.0.0.1:$issuer_port/mint?$1"; }
LORE_TEST_WRITE_TOKEN=$(mint "sub=writer&permission=read,write&resource=*")
LORE_TEST_FOREIGN_TOKEN=$(mint "sub=writer&permission=read,write&resource=$(printf '0%.0s' $(seq 32))")
export LORE_TEST_WRITE_TOKEN LORE_TEST_FOREIGN_TOKEN

cd "$here/../.."
# One at a time: tests register the one repository's row.
LORE_TEST_URL="http://127.0.0.1:$port" LORE_TEST_REPOSITORY=live LORE_TEST_WORK="$work" \
  LORE_TEST_ADMIN_TOKEN=$LORE_ACCESS_TOKEN LORE_TEST_READ_TOKEN=$(cat "$work/reader") \
  cargo run -q -p verifyctl -- test -- -p lorehub --lib a_real_loreserver -- --ignored --test-threads=1
