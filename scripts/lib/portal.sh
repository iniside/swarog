#!/usr/bin/env bash
# The Lore deployment files of lore-install.sh: the answers file, the OIDC client
# records, portal.env, bridge.env, the two systemd units and the loreserver
# settings it prints. Source from the repository root after scripts/lib/modules.sh
# (_swarog_err) and scripts/lib/env.sh. The text builders print to stdout and
# touch nothing, so scripts/tests/lore_install_test.sh runs them without root.
#
# Secrets (client secrets) pass only through shell variables, files written with
# umask 077 and stdin; never through a process's argv, never to the terminal.

# swarog_write_private file [owner]: writes stdin to file with mode 600 (and the
# owner, when given) through a temp file in the same directory renamed over it,
# so a reader never sees a partial file and a failure leaves the old one.
swarog_write_private() {
  local file="$1" owner="${2:-}" tmp
  tmp="$(umask 077 && mktemp "$(dirname "$file")/.$(basename "$file").XXXXXX")" || return 1
  if ! cat >"$tmp"; then
    rm -f "$tmp"
    return 1
  fi
  chmod 600 "$tmp" || { rm -f "$tmp"; return 1; }
  if [ -n "$owner" ]; then
    chown "$owner" "$tmp" || { rm -f "$tmp"; return 1; }
  fi
  mv -f "$tmp" "$file" || { rm -f "$tmp"; return 1; }
}

# swarog_resolve_answer OUTVAR label flag_value recorded_value [secret]: the
# value given on the command line, else the one install.conf recorded, else one
# read from the terminal (silently when secret is 1). Returns 1, with a message
# naming the flag, when all are empty and stdin is not a terminal.
swarog_resolve_answer() {
  local _swarog_ra_value="$3"
  [ -n "$_swarog_ra_value" ] || _swarog_ra_value="$4"
  if [ -z "$_swarog_ra_value" ]; then
    if [ ! -t 0 ]; then
      _swarog_err "$2 is required and stdin is not a terminal to ask for it; pass it as a flag"
      return 1
    fi
    printf '%s: ' "$2" >&2
    if [ "${5:-0}" = 1 ]; then
      read -rs _swarog_ra_value || return 1
      echo >&2
    else
      read -r _swarog_ra_value || return 1
    fi
    [ -n "$_swarog_ra_value" ] || { _swarog_err "$2 is required"; return 1; }
  fi
  printf -v "$1" '%s' "$_swarog_ra_value"
}

# swarog_install_conf swarog_domain lore_domain grpc_url ca_file acme_email [lore_clone_host]:
# the answers file text. It holds no secret (the database URL lives in swarog.env).
swarog_install_conf() {
  echo "SWAROG_DOMAIN=$1"
  echo "LORE_DOMAIN=$2"
  echo "LORE_GRPC_URL=$3"
  echo "LORE_GRPC_CA=$4"
  echo "ACME_EMAIL=$5"
  if [ -n "${6:-}" ]; then
    echo "LORE_CLONE_HOST=$6"
  fi
}

# swarog_check_answers conf swarog_domain lore_domain grpc_url [lore_host]: a
# missing conf passes; otherwise the domains, the loreserver URL and (when
# given) the clone host must match the recorded ones (the clients' redirect URI
# and root domains were made from them).
swarog_check_answers() {
  local conf="$1" want_host="${5:-}" key want got differs=0 i=0 recorded_url=""
  local keys=(SWAROG_DOMAIN LORE_DOMAIN LORE_GRPC_URL)
  [ -e "$conf" ] || return 0
  shift
  for key in "${keys[@]}"; do
    i=$((i + 1))
    want="${!i}"
    swarog_env_get got "$conf" "$key" || got=""
    if [ "$got" != "$want" ]; then
      _swarog_err "$conf records $key=$got; this run gives $want"
      differs=1
    fi
  done
  if [ -n "$want_host" ]; then
    if swarog_env_get got "$conf" LORE_CLONE_HOST && [ -n "$got" ]; then
      if [ "$got" != "$want_host" ]; then
        _swarog_err "$conf records LORE_CLONE_HOST=$got; this run gives $want_host"
        differs=1
      fi
    elif swarog_env_get recorded_url "$conf" LORE_GRPC_URL && [ -n "$recorded_url" ]; then
      if ! swarog_grpc_url_host got "$recorded_url" 2>/dev/null || [ "$got" != "$want_host" ]; then
        _swarog_err "$conf records LORE_GRPC_URL=$recorded_url (host ${got:-invalid}); this run gives clone host $want_host"
        differs=1
      fi
    fi
  fi
  [ "$differs" = 0 ] && return 0
  _swarog_err "the domains, the clone host and the loreserver URL are fixed at the first install: to change them, stop swarog,"
  _swarog_err "delete swarog.env, install.conf, clients.conf and portal.env in $(dirname "$conf"), drop and recreate the database, and re-run"
  return 1
}

# swarog_record_client conf prefix output confidential: merges the client_id=
# (and, when confidential is 1, client_secret=) lines of an accountsctl
# create-client output file into conf as <prefix>_CLIENT_ID and
# <prefix>_CLIENT_SECRET, replacing that prefix's old entry and keeping the
# others. Returns 1, leaving conf unchanged, when a line is missing.
swarog_record_client() {
  local conf="$1" prefix="$2" output="$3" confidential="$4" id="" secret="" line
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      client_id=*) id="${line#client_id=}" ;;
      client_secret=*) secret="${line#client_secret=}" ;;
    esac
  done <"$output"
  [ -n "$id" ] || { _swarog_err "accountsctl printed no client_id for $prefix"; return 1; }
  if [ "$confidential" = 1 ] && [ -z "$secret" ]; then
    _swarog_err "accountsctl printed no client_secret for $prefix"
    return 1
  fi
  {
    if [ -e "$conf" ]; then
      while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
          "${prefix}_CLIENT_ID="*|"${prefix}_CLIENT_SECRET="*) ;;
          *) printf '%s\n' "$line" ;;
        esac
      done <"$conf"
    fi
    echo "${prefix}_CLIENT_ID=$id"
    if [ "$confidential" = 1 ]; then
      echo "${prefix}_CLIENT_SECRET=$secret"
    fi
  } | swarog_write_private "$conf"
}

# swarog_role_name_ok name: whether name is a role name authz accepts
# (authzapi::check_name: [a-z0-9][a-z0-9._-]*, 1 to 64 bytes).
swarog_role_name_ok() {
  [ "${#1}" -le 64 ] || return 1
  [[ "$1" =~ ^[a-z0-9][a-z0-9._-]*$ ]]
}

# The apikeys policy of the portal's role: every lorehubapi::User and
# reviewapi::User op (the pin, star, watch and activity ops and the public* reads among them) except
# reportStatus, which a CI key calls, the
# notifications list, markRead and markAllRead (not delete), accounts.me, the
# profile/session/PAT ops, the agent account list, create, disable, enable and
# delete (not issueAgentSession), and every tracker op (both user and public*)
# except the five CLI-only ops (claim, renew, ready, syncDocument, recordStepEvent) the portal
# calls through the gateway, and every webhooksapi::User op. tools/apikeysctl's tests check it against the
# contract crates; the portal's gateway policy test checks that it names every op
# the portal's gateway client calls.
SWAROG_PORTAL_API_POLICY="lorehub.list,lorehub.publicList,lorehub.create,lorehub.delete,lorehub.members,lorehub.reviewerCandidates,lorehub.addMember,lorehub.changeMember,lorehub.removeMember,lorehub.protect,lorehub.setVisibility,lorehub.locks,lorehub.myLocks,lorehub.publicLocks,lorehub.users,lorehub.publicUsers,lorehub.pin,lorehub.unpin,lorehub.pinned,lorehub.activity,lorehub.updateDetails,lorehub.commitChange,lorehub.publicSearch,lorehub.setStar,lorehub.setWatch,lorehub.marks,review.list,review.openCounts,review.get,review.create,review.edit,review.ready,review.setReviewers,review.askOwners,review.mergeNow,review.updateBranch,review.applySuggestion,review.proposeChange,review.comment,review.saveDraft,review.deleteDraft,review.drafts,review.resolve,review.review,review.viewed,review.viewedFiles,review.close,review.reopen,review.rules,review.setRules,review.setRequiredChecks,review.setBranchApprovals,review.setPathOwners,review.setBranchCleanup,review.deleteSourceBranches,review.mergedBySource,review.revisionStatuses,review.overrideReview,review.byMergeRevisions,review.timeline,review.activity,review.revisionComments,review.commentRevision,review.publicList,review.publicGet,review.publicTimeline,review.publicMergedBySource,review.publicRevisionStatuses,notifications.list,notifications.markRead,notifications.markAllRead,accounts.me,accounts.updateProfile,accounts.listSessions,accounts.revokeSession,accounts.createPat,accounts.listPats,accounts.revokePat,accounts.listAgents,accounts.createAgent,accounts.disableAgent,accounts.enableAgent,accounts.deleteAgent,tracker.create,tracker.delete,tracker.list,tracker.get,tracker.projectByRepository,tracker.publicProjects,tracker.publicProject,tracker.publicProjectByRepository,tracker.setVisibility,tracker.setRepository,tracker.members,tracker.addMember,tracker.changeMember,tracker.removeMember,tracker.areas,tracker.publicAreas,tracker.addArea,tracker.renameArea,tracker.archiveArea,tracker.setAreaPaths,tracker.setScopeMode,tracker.stepScope,tracker.stepEvents,tracker.vocabulary,tracker.publicVocabulary,tracker.createItem,tracker.getItem,tracker.publicItem,tracker.itemHistory,tracker.publicItemHistory,tracker.itemComments,tracker.publicItemComments,tracker.itemLinks,tracker.publicItemLinks,tracker.itemsLinkedTo,tracker.publicItemsLinkedTo,tracker.listItems,tracker.publicItems,tracker.comment,tracker.recordDecision,tracker.documentDecision,tracker.setDocumentStatus,tracker.editPlan,tracker.decisions,tracker.publicDecisions,tracker.link,tracker.unlink,tracker.setFields,tracker.setState,tracker.unclaim,tracker.myClaims,tracker.commits,tracker.publicCommits,tracker.getDocument,tracker.publicDocument,tracker.listDocuments,tracker.publicDocuments,tracker.documentRevisions,tracker.publicDocumentRevisions,tracker.listMilestones,tracker.getMilestone,tracker.createMilestone,tracker.editMilestone,tracker.setMilestoneState,tracker.deleteMilestone,tracker.setItemMilestone,tracker.duplicatePairs,tracker.resolvePair,tracker.mergeItems,tracker.publicMilestones,tracker.publicMilestone,tracker.listRoadmaps,tracker.getRoadmap,tracker.createRoadmap,tracker.editRoadmap,tracker.setRoadmapState,tracker.deleteRoadmap,tracker.publicRoadmaps,tracker.publicRoadmap,tracker.listViews,tracker.createView,tracker.editView,tracker.deleteView,tracker.shareView,tracker.publicViews,webhooks.sources,webhooks.list,webhooks.create,webhooks.update,webhooks.delete,webhooks.rotateSecret,webhooks.ping,webhooks.deliveries,webhooks.delivery,webhooks.redeliver"

# swarog_policy_same a b: whether two comma-separated apikeys policies name the
# same entries, in any order.
swarog_policy_same() {
  [ "$(tr ',' '\n' <<<"$1" | sort -u)" = "$(tr ',' '\n' <<<"$2" | sort -u)" ]
}

# swarog_portal_role_policy output role policy apikeysctl...: settles role (the
# portal's lore-portal, the tracker CLI's tracker) after
# the apikeysctl create-role that wrote output. A role created there, or one that
# holds policy, is left; one holding another policy is set to policy by
# `apikeysctl... set-policy`, compare-and-set on the stored policy output names (a
# role edited meanwhile is refused). Returns 1 when set-policy fails.
swarog_portal_role_policy() {
  local output="$1" role="$2" policy="$3" stored="" rc=0
  shift 3
  # apikeysctl prints stored_policy=<p> only for a role that exists.
  if ! swarog_env_get stored "$output" stored_policy; then
    echo "${SWAROG_INSTALLER:-portal}: created API key role $role"
  elif swarog_policy_same "$stored" "$policy"; then
    echo "${SWAROG_INSTALLER:-portal}: API key role $role exists with its policy, kept"
  else
    "$@" set-policy --name "$role" --from "$stored" --policy "$policy" >/dev/null || rc=$?
    if [ "$rc" != 0 ]; then
      _swarog_err "apikeysctl set-policy $role failed (exit $rc)"
      return 1
    fi
    echo "${SWAROG_INSTALLER:-portal}: API key role $role held the policy '$stored'; set to '$policy'"
  fi
}

# swarog_portal_env swarog_domain lore_domain grpc_url lore_host ca_file client_id
#   client_secret public_id public_secret api_key: portal.env, the portal behind
#   the proxy at https://<lore_domain>; public_* is the anonymous browsing client,
#   api_key the portal's key for the gateway's lore user ops on 127.0.0.1:8080.
swarog_portal_env() {
  echo "PORTAL_OIDC_ISSUER=https://$1/accounts/oidc"
  echo "PORTAL_OIDC_CLIENT_ID=$6"
  echo "PORTAL_OIDC_CLIENT_SECRET=$7"
  echo "PORTAL_OIDC_REDIRECT_URI=https://$2/callback"
  echo "PORTAL_LORE_GRPC_URL=$3"
  if [ -n "$5" ]; then
    echo "PORTAL_LORE_GRPC_CA_FILE=$5"
  fi
  echo "PORTAL_LORE_RESOURCE_TEMPLATE=https://$1/lore/repo/{id}"
  echo "PORTAL_CLONE_HOST=$4"
  echo "PORTAL_LISTEN_ADDR=127.0.0.1:8081"
  echo "PORTAL_TRUSTED_PROXIES=127.0.0.1,::1"
  echo "PORTAL_DEPLOYMENT_NAME=$2"
  echo "PORTAL_PUBLIC_CLIENT_ID=$8"
  echo "PORTAL_PUBLIC_CLIENT_SECRET=$9"
  echo "PORTAL_GATEWAY_URL=http://127.0.0.1:8080"
  echo "PORTAL_API_KEY=${10}"
}

# swarog_bridge_env grpc_url ca_file client_id client_secret public_id: bridge.env,
# the server's per-run variables (it loads it as an optional env file): the lore
# event bridge's, and the anonymous browsing client's id. swarog.env is written
# once, and a recreated client gets a new id, so the id lives here.
swarog_bridge_env() {
  echo "LORE_GRPC_URL=$1"
  if [ -n "$2" ]; then
    echo "LORE_GRPC_CA_FILE=$2"
  fi
  echo "LOREHUB_BRIDGE_CLIENT_ID=$3"
  echo "LOREHUB_BRIDGE_CLIENT_SECRET=$4"
  echo "LOREHUB_PUBLIC_CLIENT_ID=$5"
}

# swarog_service_unit description env_file optional_env_file exec after: a
# systemd unit for a swarog-user service listening on 127.0.0.1 behind the
# proxy; no capability (no privileged port), otherwise native-install.sh's
# hardening. optional_env_file may be empty.
swarog_service_unit() {
  cat <<UNIT
[Unit]
Description=$1
After=network-online.target $5
Wants=network-online.target

[Service]
Type=simple
User=swarog
Group=swarog
UNIT
  # Read by Lore's crates, which only the server links.
  case "$4" in
    */server) echo "Environment=LORE_ALLOCATOR=system" ;;
  esac
  echo "EnvironmentFile=$2"
  if [ -n "$3" ]; then
    # '-': the file is optional; it exists only once its clients exist.
    echo "EnvironmentFile=-$3"
  fi
  cat <<UNIT
ExecStart=$4
StateDirectory=swarog
StateDirectoryMode=0750
WorkingDirectory=/var/lib/swarog
CapabilityBoundingSet=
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
}

# swarog_loreserver_settings swarog_domain cli_client_id: the loreserver settings
# that make Swarog its issuer (docs/reference/lorehub.md).
swarog_loreserver_settings() {
  cat <<TOML
[environment.endpoint]
user_url = "https://$1"

[server.auth]
jwt_issuer = ["https://$1/accounts/oidc"]
jwt_audience = ["https://$1/lore", "lore-cli"]
jwt_typ = ["at+jwt"]
resource_claim = "resources"

[server.auth.oidc]
client_id = "$2"
scopes = []
resource_template = "https://$1/lore/repo/{id}"
TOML
}
