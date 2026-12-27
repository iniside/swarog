//! The lorehub limits the portal's forms name: copies of `lorehubapi`'s constants, which the portal may not depend
//! on (archcheck rule 24). A lorehubapi test includes this file and pins each copy to the contract, so it holds
//! plain constants and no imports.

/// Bytes of a repository description.
pub(crate) const MAX_DESCRIPTION_BYTES: usize = 4096;
/// The most topics a repository has.
pub(crate) const MAX_TOPICS: usize = 10;
/// Bytes of a topic.
pub(crate) const MAX_TOPIC_BYTES: usize = 32;
/// Bytes of all file contents of one change together.
pub(crate) const MAX_CHANGE_BYTES: usize = 700 * 1024;
/// Bytes of the message a person gives a change, once its line ends are LF.
pub(crate) const MAX_COMMIT_MESSAGE_BYTES: usize = 4000;
/// Bytes of a search query.
#[cfg(test)]
pub(crate) const MAX_QUERY_BYTES: usize = 256;
