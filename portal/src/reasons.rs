//! The lore op refusals the portal tells apart: copies of `loreapi::reasons`, which the portal may
//! not depend on (archcheck rule 24). A loreapi test includes this file and pins each copy to the
//! contract, so it holds plain constants and no imports. An op's error body is compared with these
//! exactly.

/// The longest part of a 400's or a 409's body an op error keeps; every reason below fits.
pub(crate) const REASON_TEXT: usize = 200;

/// `lore.create`, Conflict: loreserver already holds a repository of that name.
pub(crate) const NAME_TAKEN: &str = "lore: a repository of that name already exists";
/// `lore.create` and `lore.delete`, Invalid: a name lore or loreserver refuses.
pub(crate) const MALFORMED_NAME: &str = "lore: malformed repository name";
/// `lore.create`, Invalid: the description is too long or holds a NUL.
pub(crate) const MALFORMED_DESCRIPTION: &str = "lore: malformed repository description";
/// `lore.create`, Invalid: `public` asked while lore has no anonymous client.
pub(crate) const PUBLIC_NOT_CONFIGURED: &str = "Anonymous browsing is not configured: LORE_PUBLIC_CLIENT_ID is unset \
     on the lore module, so every repository stays private.";
/// `lore.delete`, Invalid: `confirm_name` is not the repository's name.
pub(crate) const NAME_MISMATCH: &str = "lore: confirm_name does not match the repository name";
