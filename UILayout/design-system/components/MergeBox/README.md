# MergeBox

The merge status of a merge request: whether it is ready to merge, what stands in the way, and the Lore client commands that merge it. A person who may push the target branch merges from the box with Merge or Squash (the portal cannot read branch protection, so it offers the button to anyone with write and says after the press when the push is refused); the commands are the other way. A request is marked merged when the portal merges it or sees the push to the target branch.

## When to use

- At the bottom of a merge request's Conversation tab, and on the states page.
- Checks, in order: conflicts, approval count, changes requested, locks held by others. Merge and Squash (`.mbox-foot`, `.btn.primary` then `.btn`) show only on a ready request, to a person who may push the target.
- `.mbox-cmd` shows the commands to run with the Lore client (merge, or bring the target into the source branch on conflicts) as a plain `pre` (no Copy button: the portal runs no inline script).

## What the consumer provides

Plain markup: `<div class="mbox">` with `.mbox-head` (`.mbox-ico ok|warn|err|merged|muted`, `.mbox-title`, `.mbox-detail`), optional `.mbox-checks` of `.mbox-check ok|warn|err|muted` rows (`.mbox-files` lists files under a check), optional `.mbox-cmd` (`.mbox-cmd-head` and a `pre`; `.note` marks a step that is not a command) and an optional `.mbox-foot`.

## Do and don't

- Do show the approval count ("2 approvals", or "1 of 2 approvals" where a number is asked) and name lock owners.
- Do give a refused merge `role="alert"` on `.mbox-head` with its way out, and a running one `role="status"`.
- Don't draw a disabled Merge button: a person who cannot merge, or a request that is not ready, gets no button.
