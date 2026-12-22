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
SWAROG_TRACKER_API_POLICY="tracker.create,tracker.delete,tracker.list,tracker.get,tracker.projectByRepository,tracker.setVisibility,tracker.setRepository,tracker.members,tracker.addMember,tracker.changeMember,tracker.removeMember,tracker.areas,tracker.addArea,tracker.renameArea,tracker.archiveArea,tracker.setAreaPaths,tracker.setScopeMode,tracker.stepScope,tracker.recordStepEvent,tracker.stepEvents,tracker.vocabulary,tracker.createItem,tracker.getItem,tracker.itemHistory,tracker.itemComments,tracker.itemLinks,tracker.itemsLinkedTo,tracker.listItems,tracker.comment,tracker.recordDecision,tracker.documentDecision,tracker.setDocumentStatus,tracker.decisions,tracker.link,tracker.unlink,tracker.setFields,tracker.setState,tracker.ready,tracker.claim,tracker.renew,tracker.unclaim,tracker.myClaims,tracker.commits,tracker.syncDocument,tracker.editPlan,tracker.getDocument,tracker.listDocuments,tracker.documentRevisions,accounts.createAgent,accounts.listAgents,accounts.disableAgent,accounts.enableAgent,accounts.deleteAgent,accounts.issueAgentSession,tracker.listMilestones,tracker.getMilestone,tracker.createMilestone,tracker.editMilestone,tracker.setMilestoneState,tracker.deleteMilestone,tracker.setItemMilestone,tracker.duplicatePairs,tracker.resolvePair,tracker.mergeItems,tracker.listRoadmaps,tracker.getRoadmap,tracker.createRoadmap,tracker.editRoadmap,tracker.setRoadmapState,tracker.deleteRoadmap,tracker.listViews,tracker.createView,tracker.editView,tracker.deleteView,tracker.shareView"

# The apikeys policies of the two agent roles (agent-implementer, agent-reviewer): tracker and review
# user ops only, no tracker admin op, no accounts op, no review.setRules; the reviewer neither edits a
# review nor overrides one. tools/apikeysctl's tests check both against the contract.
SWAROG_AGENT_IMPLEMENTER_API_POLICY="tracker.list,tracker.get,tracker.projectByRepository,tracker.areas,tracker.stepScope,tracker.recordStepEvent,tracker.stepEvents,tracker.vocabulary,tracker.createItem,tracker.getItem,tracker.itemHistory,tracker.itemComments,tracker.itemLinks,tracker.itemsLinkedTo,tracker.listItems,tracker.comment,tracker.recordDecision,tracker.documentDecision,tracker.setDocumentStatus,tracker.decisions,tracker.link,tracker.unlink,tracker.setFields,tracker.setState,tracker.ready,tracker.claim,tracker.renew,tracker.unclaim,tracker.myClaims,tracker.commits,tracker.syncDocument,tracker.getDocument,tracker.listDocuments,tracker.documentRevisions,tracker.listMilestones,tracker.getMilestone,tracker.setItemMilestone,tracker.listRoadmaps,tracker.getRoadmap,tracker.listViews,review.list,review.openCounts,review.get,review.create,review.edit,review.ready,review.setReviewers,review.askOwners,review.comment,review.resolve,review.viewed,review.viewedFiles,review.close,review.reopen,review.rules,review.overrideReview,review.byMergeRevisions,review.timeline,review.revisionComments,review.commentRevision"
SWAROG_AGENT_REVIEWER_API_POLICY="tracker.list,tracker.get,tracker.projectByRepository,tracker.areas,tracker.stepScope,tracker.stepEvents,tracker.vocabulary,tracker.getItem,tracker.itemHistory,tracker.itemComments,tracker.itemLinks,tracker.itemsLinkedTo,tracker.listItems,tracker.decisions,tracker.comment,tracker.commits,tracker.getDocument,tracker.listDocuments,tracker.documentRevisions,tracker.listMilestones,tracker.getMilestone,tracker.listRoadmaps,tracker.getRoadmap,tracker.listViews,review.list,review.openCounts,review.get,review.comment,review.saveDraft,review.deleteDraft,review.drafts,review.resolve,review.review,review.viewed,review.viewedFiles,review.rules,review.byMergeRevisions,review.timeline,review.revisionComments,review.commentRevision"

# swarog_tracker_profile_hint swarog_domain client_id key_file: the command an
# operator runs, as the user who keeps the profile and with a copy of key_file
# that user can read, to point the tracker CLI at this deployment.
swarog_tracker_profile_hint() {
  echo "tracker profile add <name> --gateway https://$1 --api-key-file <a copy of $3> --client-id $2"
}
