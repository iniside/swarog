#!/usr/bin/env bash
# The tracker CLI's deployment pieces of lore-install.sh: the apikeys policy of
# its role and the profile command it prints. Source from the repository root
# after scripts/lib/portal.sh (swarog_policy_same, swarog_portal_role_policy).
# The text builders print to stdout and touch nothing, so
# scripts/tests/lore_install_test.sh runs them without root.

# The apikeys policy of the tracker CLI's role: every auth = "user" op of
# trackerapi's User and Items (never the auth = "none" public reads) plus the six
# accounts agent ops its `agent` group calls (accounts refuses an agent caller
# itself). tools/apikeysctl's tests check it against the contract crates.
SWAROG_TRACKER_API_POLICY="tracker.create,tracker.delete,tracker.list,tracker.get,tracker.setVisibility,tracker.setRepository,tracker.members,tracker.addMember,tracker.changeMember,tracker.removeMember,tracker.areas,tracker.addArea,tracker.renameArea,tracker.archiveArea,tracker.vocabulary,tracker.createItem,tracker.getItem,tracker.listItems,tracker.comment,tracker.recordDecision,tracker.decisions,tracker.link,tracker.unlink,tracker.setFields,tracker.setState,tracker.ready,tracker.claim,tracker.renew,tracker.unclaim,tracker.myClaims,accounts.createAgent,accounts.listAgents,accounts.disableAgent,accounts.enableAgent,accounts.deleteAgent,accounts.issueAgentSession"

# swarog_tracker_profile_hint swarog_domain client_id key_file: the command an
# operator runs, as the user who keeps the profile and with a copy of key_file
# that user can read, to point the tracker CLI at this deployment.
swarog_tracker_profile_hint() {
  echo "tracker profile add <name> --gateway https://$1 --api-key-file <a copy of $3> --client-id $2"
}
