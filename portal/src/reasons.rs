//! The lore op refusals the portal tells apart: copies of `loreapi::reasons`, which the portal may
//! not depend on (archcheck rule 24). A loreapi test includes this file and pins each copy to the
//! contract, so it holds plain constants and no imports. An op's error body is compared with these
//! exactly.

/// The longest part of a 400's, a 403's or a 409's body an op error keeps; every reason below fits.
pub(crate) const REASON_TEXT: usize = 200;

/// `lore.create`, Conflict: loreserver already holds a repository of that name.
pub(crate) const NAME_TAKEN: &str = "lore: a repository of that name already exists";
/// `lore.create` and `lore.delete`, Invalid: a name lore or loreserver refuses.
pub(crate) const MALFORMED_NAME: &str = "lore: malformed repository name";
/// `lore.create`, Invalid: the description is too long or holds a NUL.
pub(crate) const MALFORMED_DESCRIPTION: &str = "lore: malformed repository description";
/// `lore.create`, Forbidden: the caller's global role on lore lacks `create-repo`.
pub(crate) const MAY_NOT_REGISTER: &str = "lore: may not register a repository";
/// `lore.create` and `lore.setVisibility`, Invalid: lore has no anonymous client.
pub(crate) const PUBLIC_NOT_CONFIGURED: &str = "Anonymous browsing is not configured: LORE_PUBLIC_CLIENT_ID is unset \
     on the lore module, so every repository stays private.";
/// `lore.delete`, Invalid: `confirm_name` is not the repository's name.
pub(crate) const NAME_MISMATCH: &str = "lore: confirm_name does not match the repository name";
/// `lore.addMember`, Invalid: no player has the handle.
pub(crate) const UNKNOWN_HANDLE: &str = "lore: no player has that handle";
/// `lore.addMember`, Conflict: the player already holds a role on the repository.
pub(crate) const ALREADY_MEMBER: &str = "lore: that player already holds a role on this repository; reload the \
     members to change it";
/// `lore.addMember` and `lore.changeMember`, Forbidden: the role holds an action the caller does
/// not hold on the repository.
pub(crate) const ROLE_NOT_HELD: &str = "lore: the role has actions you do not hold on the repository";
/// `lore.changeMember` and `lore.removeMember`, Conflict: the member's role is not the one the
/// page showed, or the player holds none.
pub(crate) const MEMBER_CHANGED: &str = "lore: that member's role changed since the members were shown; reload \
     the members and try again";
/// `lore.changeMember` and `lore.removeMember`, Conflict: no player would hold owner afterwards.
pub(crate) const LAST_OWNER: &str = "lore: that member is the repository's last owner; give another member a role \
     holding owner first, or delete the repository";
/// `lore.protect`, Invalid: no branch of the repository has the name.
pub(crate) const NO_SUCH_BRANCH: &str = "No branch of this repository has this name.";
/// `lore.protect`, Invalid: several branches of the repository have the name.
pub(crate) const SEVERAL_BRANCHES: &str = "Several branches of this repository have this name.";
/// `lore.protect`, Invalid: the branch name is empty, too long or holds a NUL.
pub(crate) const MALFORMED_BRANCH: &str = "lore: malformed branch name";
/// `lore.setVisibility`, Conflict: the repository's visibility is not the one the page showed.
pub(crate) const VISIBILITY_CHANGED: &str = "This repository's visibility changed since the tab was shown; \
     reload the tab and try again.";
/// `lore.setVisibility`, Invalid: the visibility asked for is the one the page showed.
pub(crate) const VISIBILITY_UNCHANGED: &str = "lore: the visibility asked for is the one shown";
/// `lore.setVisibility`, Invalid: making public while lore's `public-viewer` role is missing.
pub(crate) const PUBLIC_ROLE_MISSING: &str = "Make public is refused: lore's public-viewer role is missing (deleted \
     on the Access control page). Lore declares it again when the lore module next starts.";
/// `lore.setVisibility`, Invalid: making public while lore's `public-viewer` role holds more than
/// read and presign.
pub(crate) const PUBLIC_ROLE_TOO_BROAD: &str = "Make public is refused: lore's public-viewer role holds more than read and \
     presign. An operator removes the other actions from the role on the Access control page.";
