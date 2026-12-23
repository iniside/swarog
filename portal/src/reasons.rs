//! The lorehub op refusals the portal tells apart: copies of `lorehubapi::reasons`, which the portal may
//! not depend on (archcheck rule 24). A
//! lorehubapi test includes this file and pins each copy to the contract, so it holds plain constants and no imports. An op's error body is compared with these
//! exactly.

/// The longest part of a 400's, a 403's or a 409's body an op error keeps; every reason below fits.
pub(crate) const REASON_TEXT: usize = 200;

/// `lorehub.create`, Conflict: loreserver already holds a repository of that name.
pub(crate) const NAME_TAKEN: &str = "lorehub: a repository of that name already exists";
/// `lorehub.create` and `lorehub.delete`, Invalid: a name lorehub or loreserver refuses.
pub(crate) const MALFORMED_NAME: &str = "lorehub: malformed repository name";
/// `lorehub.create`, Invalid: the description is too long or holds a NUL.
pub(crate) const MALFORMED_DESCRIPTION: &str = "lorehub: malformed repository description";
/// `lorehub.updateDetails`, Invalid: a topic that is not 1 to [`crate::limits::MAX_TOPIC_BYTES`] letters, digits and `-`, no `-`
/// first or last.
#[rustfmt::skip]
pub(crate) const MALFORMED_TOPIC: &str = "lorehub: a topic is 1 to 32 letters a to z, digits and '-', with no '-' first or last";
/// `lorehub.updateDetails`, Invalid: more than [`crate::limits::MAX_TOPICS`] different topics.
pub(crate) const TOO_MANY_TOPICS: &str = "lorehub: a repository has at most 10 topics";
/// `lorehub.publicSearch`, Invalid: the query is too long or holds a NUL.
pub(crate) const MALFORMED_QUERY: &str = "lorehub: malformed search query";
/// A list or search cursor the op did not give, Invalid.
pub(crate) const MALFORMED_CURSOR: &str = "lorehub: malformed cursor";
/// `lorehub.updateDetails`, Forbidden: the caller holds neither `admin` nor `owner` on the repository.
#[rustfmt::skip]
pub(crate) const MAY_NOT_EDIT_DETAILS: &str = "lorehub: editing a repository's description and topics needs admin or owner on the repository";
/// `lorehub.updateDetails`, Conflict: the stored description or topics are not the ones the form was drawn from.
#[rustfmt::skip]
pub(crate) const DETAILS_CHANGED: &str = "This repository's description or topics changed since the form was shown; \
     reload it and try again.";
/// `lorehub.create`, Forbidden: the caller's global role on lorehub lacks `create-repo`.
pub(crate) const MAY_NOT_REGISTER: &str = "lorehub: may not register a repository";
/// `lorehub.create` and `lorehub.setVisibility`, Invalid: lorehub has no anonymous client.
#[rustfmt::skip]
pub(crate) const PUBLIC_NOT_CONFIGURED: &str = "Anonymous browsing is not configured: LOREHUB_PUBLIC_CLIENT_ID is unset \
     on the lorehub module, so every repository stays private.";
/// `lorehub.delete`, Invalid: `confirm_name` is not the repository's name.
pub(crate) const NAME_MISMATCH: &str = "lorehub: confirm_name does not match the repository name";
/// `lorehub.addMember`, Invalid: no user has the handle.
pub(crate) const UNKNOWN_HANDLE: &str = "lorehub: no user has that handle";
/// `lorehub.addMember`, Conflict: the user already holds a role on the repository.
pub(crate) const ALREADY_MEMBER: &str = "lorehub: that user already holds a role on this repository; reload the \
     members to change it";
/// `lorehub.addMember` and `lorehub.changeMember`, Forbidden: the role holds an action the caller does
/// not hold on the repository.
pub(crate) const ROLE_NOT_HELD: &str = "lorehub: the role has actions you do not hold on the repository";
/// `lorehub.changeMember` and `lorehub.removeMember`, Conflict: the member's role is not the one the
/// page showed, or the user holds none.
pub(crate) const MEMBER_CHANGED: &str = "lorehub: that member's role changed since the members were shown; reload \
     the members and try again";
/// `lorehub.changeMember` and `lorehub.removeMember`, Conflict: no user would hold owner afterwards.
pub(crate) const LAST_OWNER: &str = "lorehub: that member is the repository's last owner; give another member a role \
     holding owner first, or delete the repository";
/// `lorehub.protect`, Invalid: no branch of the repository has the name.
pub(crate) const NO_SUCH_BRANCH: &str = "No branch of this repository has this name.";
/// `lorehub.protect`, Invalid: several branches of the repository have the name.
pub(crate) const SEVERAL_BRANCHES: &str = "Several branches of this repository have this name.";
/// `lorehub.protect`, Invalid: the branch name is empty, too long or holds a NUL.
pub(crate) const MALFORMED_BRANCH: &str = "lorehub: malformed branch name";
/// `lorehub.setVisibility`, Conflict: the repository's visibility is not the one the page showed.
pub(crate) const VISIBILITY_CHANGED: &str = "This repository's visibility changed since the tab was shown; \
     reload the tab and try again.";
/// `lorehub.setVisibility`, Invalid: the visibility asked for is the one the page showed.
pub(crate) const VISIBILITY_UNCHANGED: &str = "lorehub: the visibility asked for is the one shown";
/// `lorehub.setVisibility`, Invalid: making public while lorehub's `public-viewer` role is missing.
#[rustfmt::skip]
pub(crate) const PUBLIC_ROLE_MISSING: &str = "Make public is refused: lorehub's public-viewer role is missing (deleted \
     on the Access control page). Lorehub declares it again when the lorehub module next starts.";
/// `lorehub.setVisibility`, Invalid: making public while lorehub's `public-viewer` role holds more than
/// read and presign.
pub(crate) const PUBLIC_ROLE_TOO_BROAD: &str = "Make public is refused: lorehub's public-viewer role holds more than \
     read and presign. An operator removes the other actions from the role on the Access control page.";

/// `review.mergeNow` and `review.close`, Conflict: a merge of the request is under way.
pub(crate) const MERGE_RUNNING: &str = "a merge is running";
/// `review.mergeNow`, Conflict: the request was merged or closed meanwhile.
pub(crate) const MERGE_NOT_OPEN: &str = "merge request is not open";
/// `review.mergeNow`, Conflict: the source head is another than the one sent.
pub(crate) const MERGE_HEAD_MOVED: &str = "the merge request moved on; reload it before you merge";
