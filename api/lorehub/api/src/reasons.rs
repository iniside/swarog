//! The reasons a [`crate::User`] op answers in its error's `msg`, part of the contract: a
//! caller tells one refusal from another by comparing `msg` with these, exactly. Each op's doc in
//! [`crate::User`] names the status a reason comes with.

/// Invalid: the caller is not a user.
pub const MISSING_USER: &str = "missing user identity";
/// Invalid: the repository id is not 32 lowercase hex characters, or is one loreserver refuses.
pub const MALFORMED_ID: &str = "lorehub: malformed repository id";
/// Invalid: the name is over [`crate::MAX_NAME_BYTES`], breaks Lore's name rule (`/`-separated
/// segments, none empty or starting with `.`, of ASCII alphanumerics, `-`, `_` and `.`), or is a
/// name loreserver refuses.
pub const MALFORMED_NAME: &str = "lorehub: malformed repository name";
/// Invalid: a `limit` of 0.
pub const ZERO_LIMIT: &str = "lorehub: zero limit";
/// Invalid: a cursor that is malformed or does not match the current answer.
pub const MALFORMED_CURSOR: &str = "lorehub: malformed cursor";
/// Invalid: the description is over [`crate::MAX_DESCRIPTION_BYTES`] or holds a NUL.
pub const MALFORMED_DESCRIPTION: &str = "lorehub: malformed repository description";
/// Invalid: a topic that is not 1 to [`crate::MAX_TOPIC_BYTES`] of `a` to `z`, digits and `-`, or that
/// starts or ends with `-`.
pub const MALFORMED_TOPIC: &str =
    "lorehub: a topic is 1 to 32 letters a to z, digits and '-', with no '-' first or last";
/// Invalid: more than [`crate::MAX_TOPICS`] different topics.
pub const TOO_MANY_TOPICS: &str = "lorehub: a repository has at most 10 topics";
/// Invalid: the search query is over [`crate::MAX_QUERY_BYTES`] or holds a NUL.
pub const MALFORMED_QUERY: &str = "lorehub: malformed search query";
/// Forbidden: the caller holds neither `admin` nor `owner` on the repository.
pub const MAY_NOT_EDIT_DETAILS: &str =
    "lorehub: editing a repository's description and topics needs admin or owner on the repository";
/// Conflict: the stored description or topics are not the ones the caller was shown.
pub const DETAILS_CHANGED: &str = "This repository's description or topics changed since the form was shown; \
     reload it and try again.";
/// Forbidden: the caller's global role on lorehub lacks `create-repo`.
pub const MAY_NOT_REGISTER: &str = "lorehub: may not register a repository";
/// Forbidden: the caller lacks `owner` on the repository.
pub const MAY_NOT_UNREGISTER: &str = "lorehub: may not unregister the repository";
/// NotFound: no repository the caller can read has the id.
pub const UNKNOWN_REPOSITORY: &str = "lorehub: unknown repository";
/// Invalid: `confirm_name` is not the repository's name.
pub const NAME_MISMATCH: &str = "lorehub: confirm_name does not match the repository name";
/// Conflict: loreserver already holds a repository of that name.
pub const NAME_TAKEN: &str = "lorehub: a repository of that name already exists";
/// Invalid: making a repository public, while lorehub has no anonymous client
/// (`LOREHUB_PUBLIC_CLIENT_ID` unset).
pub const PUBLIC_NOT_CONFIGURED: &str = "Anonymous browsing is not configured: LOREHUB_PUBLIC_CLIENT_ID is unset \
     on the lorehub module, so every repository stays private.";
/// Invalid: Make public while lorehub's `public-viewer` role is missing from authz.
pub const PUBLIC_ROLE_MISSING: &str = "Make public is refused: lorehub's public-viewer role is missing (deleted \
     on the Access control page). Lorehub declares it again when the lorehub module next starts.";
/// Invalid: Make public while lorehub's `public-viewer` role holds an action beyond read and presign.
pub const PUBLIC_ROLE_TOO_BROAD: &str = "Make public is refused: lorehub's public-viewer role holds more than \
     read and presign. An operator removes the other actions from the role on the Access control page.";
/// Conflict: the anonymous client's role on the repository is not the one the caller was shown.
pub const VISIBILITY_CHANGED: &str = "This repository's visibility changed since the tab was shown; \
     reload the tab and try again.";
/// Invalid: the visibility asked for is the one the caller saw, so nothing would change.
pub const VISIBILITY_UNCHANGED: &str = "lorehub: the visibility asked for is the one shown";
/// Forbidden: the caller does not hold `owner` on the repository.
pub const MAY_NOT_SET_VISIBILITY: &str = "lorehub: setting a repository's visibility needs owner on the repository";
/// Invalid: the branch name is empty, over [`crate::MAX_BRANCH_NAME_BYTES`] or holds a NUL.
pub const MALFORMED_BRANCH: &str = "lorehub: malformed branch name";
/// Forbidden: the caller does not hold `set-protected` on the repository.
pub const MAY_NOT_PROTECT: &str = "lorehub: protecting a branch needs set-protected on the repository";
/// Invalid: no branch of the repository has the name.
pub const NO_SUCH_BRANCH: &str = "No branch of this repository has this name.";
/// Invalid: several branches of the repository have the name.
pub const SEVERAL_BRANCHES: &str = "Several branches of this repository have this name.";
/// Forbidden: the caller reads the repository but holds no `write` there.
pub const MAY_NOT_LIST_REVIEWERS: &str = "lorehub: listing who may review needs write on the repository";
/// Unavailable: a read of the repository, authz or accounts failed; the cause is only in lorehub's log.
pub const REVIEWERS_UNREADABLE: &str = "lorehub: who may review could not be read";
/// Forbidden: the caller holds neither `admin` nor `owner` on the repository.
pub const MAY_NOT_MANAGE: &str = "lorehub: managing members needs admin or owner on the repository";
/// Forbidden: the role holds an action the caller does not hold on the repository.
pub const ROLE_NOT_HELD: &str = "lorehub: the role has actions you do not hold on the repository";
/// Invalid: no role of that name can be given on a repository.
pub const NOT_A_ROLE: &str = "lorehub: not a role a member can be given";
/// Invalid: the handle is over [`crate::MAX_HANDLE_BYTES`].
pub const MALFORMED_HANDLE: &str = "lorehub: malformed handle";
/// Invalid: the role is over [`crate::MAX_ROLE_BYTES`].
pub const MALFORMED_ROLE: &str = "lorehub: malformed role";
/// Invalid: no user has the handle.
pub const UNKNOWN_HANDLE: &str = "lorehub: no user has that handle";
/// Conflict: the user already holds a role on the repository.
pub const ALREADY_MEMBER: &str =
    "lorehub: that user already holds a role on this repository; reload the members to change it";
/// Invalid: the user id is empty or over [`crate::MAX_USER_ID_BYTES`].
pub const MALFORMED_USER: &str = "lorehub: malformed user id";
/// Invalid: more than [`crate::MAX_USER_IDS`] user ids.
pub const TOO_MANY_IDS: &str = "lorehub: too many user ids";
/// Forbidden: the member's current role holds an action the caller does not hold on the repository.
pub const MEMBER_ROLE_NOT_HELD: &str = "lorehub: that member's role has actions you do not hold on the repository";
/// Conflict: the member's role is not the one the caller was shown, or the user holds none.
pub const MEMBER_CHANGED: &str =
    "lorehub: that member's role changed since the members were shown; reload the members and try again";
/// Conflict: the change or remove would leave the repository with no user holding owner.
pub const LAST_OWNER: &str = "lorehub: that member is the repository's last owner; give another member a role \
     holding owner first, or delete the repository";
/// Invalid: the caller already pins [`crate::MAX_PINS`] repositories it reads.
pub const PIN_LIMIT: &str = "lorehub: at most 20 repositories can be pinned; unpin one first";

/// Invalid: a change with no files, more than [`crate::MAX_CHANGE_FILES`], a path that is empty or over
/// [`crate::MAX_CHANGE_PATH_BYTES`], or content that does not fit the file's action or is no base64.
pub const MALFORMED_CHANGE: &str = "lorehub: malformed file change";
/// Invalid: the message is blank or over [`crate::MAX_COMMIT_MESSAGE_BYTES`].
pub const MALFORMED_MESSAGE: &str = "lorehub: malformed commit message";
/// Invalid: a file names stored content, which no client may do.
pub const STORED_CONTENT: &str = "lorehub: stored content is not taken here";
/// Forbidden: the caller reads the repository but holds no `write` there.
pub const MAY_NOT_COMMIT: &str = "lorehub: changing files needs write on the repository";
/// Forbidden: the caller is an agent.
pub const AGENT_MAY_NOT_COMMIT: &str = "lorehub: an agent may not change files in the portal";

// The portal may depend on no workspace crate (archcheck rule 24), so it keeps copies of the
// reasons it renders in a plain constants file; this test pins each copy to the contract.
#[cfg(test)]
#[path = "../../../../portal/src/reasons.rs"]
mod portal;

// The limits the portal's forms name, copied the same way.
#[cfg(test)]
#[path = "../../../../portal/src/limits.rs"]
mod portal_limits;

#[cfg(test)]
mod tests {
    use super::portal;
    use super::portal_limits;

    #[test]
    fn the_portal_limits_are_the_contract_limits() {
        assert_eq!(
            (
                portal_limits::MAX_DESCRIPTION_BYTES,
                portal_limits::MAX_TOPICS,
                portal_limits::MAX_TOPIC_BYTES,
                portal_limits::MAX_QUERY_BYTES,
                portal_limits::MAX_CHANGE_BYTES,
                portal_limits::MAX_COMMIT_MESSAGE_BYTES
            ),
            (
                crate::MAX_DESCRIPTION_BYTES,
                crate::MAX_TOPICS,
                crate::MAX_TOPIC_BYTES,
                crate::MAX_QUERY_BYTES,
                crate::MAX_CHANGE_BYTES,
                crate::MAX_COMMIT_MESSAGE_BYTES
            )
        );
    }

    /// Every reason `portal/src/reasons.rs` copies, in its file order: (name, copy, contract).
    const PINNED: &[(&str, &str, &str)] = &[
        ("NAME_TAKEN", portal::NAME_TAKEN, super::NAME_TAKEN),
        ("MALFORMED_NAME", portal::MALFORMED_NAME, super::MALFORMED_NAME),
        (
            "MALFORMED_DESCRIPTION",
            portal::MALFORMED_DESCRIPTION,
            super::MALFORMED_DESCRIPTION,
        ),
        ("MALFORMED_TOPIC", portal::MALFORMED_TOPIC, super::MALFORMED_TOPIC),
        ("TOO_MANY_TOPICS", portal::TOO_MANY_TOPICS, super::TOO_MANY_TOPICS),
        ("MALFORMED_QUERY", portal::MALFORMED_QUERY, super::MALFORMED_QUERY),
        ("MALFORMED_CURSOR", portal::MALFORMED_CURSOR, super::MALFORMED_CURSOR),
        (
            "MAY_NOT_EDIT_DETAILS",
            portal::MAY_NOT_EDIT_DETAILS,
            super::MAY_NOT_EDIT_DETAILS,
        ),
        ("DETAILS_CHANGED", portal::DETAILS_CHANGED, super::DETAILS_CHANGED),
        ("MAY_NOT_REGISTER", portal::MAY_NOT_REGISTER, super::MAY_NOT_REGISTER),
        (
            "PUBLIC_NOT_CONFIGURED",
            portal::PUBLIC_NOT_CONFIGURED,
            super::PUBLIC_NOT_CONFIGURED,
        ),
        ("NAME_MISMATCH", portal::NAME_MISMATCH, super::NAME_MISMATCH),
        ("UNKNOWN_HANDLE", portal::UNKNOWN_HANDLE, super::UNKNOWN_HANDLE),
        ("ALREADY_MEMBER", portal::ALREADY_MEMBER, super::ALREADY_MEMBER),
        ("ROLE_NOT_HELD", portal::ROLE_NOT_HELD, super::ROLE_NOT_HELD),
        ("MEMBER_CHANGED", portal::MEMBER_CHANGED, super::MEMBER_CHANGED),
        ("LAST_OWNER", portal::LAST_OWNER, super::LAST_OWNER),
        ("NO_SUCH_BRANCH", portal::NO_SUCH_BRANCH, super::NO_SUCH_BRANCH),
        ("SEVERAL_BRANCHES", portal::SEVERAL_BRANCHES, super::SEVERAL_BRANCHES),
        ("MALFORMED_BRANCH", portal::MALFORMED_BRANCH, super::MALFORMED_BRANCH),
        (
            "VISIBILITY_CHANGED",
            portal::VISIBILITY_CHANGED,
            super::VISIBILITY_CHANGED,
        ),
        (
            "VISIBILITY_UNCHANGED",
            portal::VISIBILITY_UNCHANGED,
            super::VISIBILITY_UNCHANGED,
        ),
        (
            "PUBLIC_ROLE_MISSING",
            portal::PUBLIC_ROLE_MISSING,
            super::PUBLIC_ROLE_MISSING,
        ),
        (
            "PUBLIC_ROLE_TOO_BROAD",
            portal::PUBLIC_ROLE_TOO_BROAD,
            super::PUBLIC_ROLE_TOO_BROAD,
        ),
    ];

    /// The names of the `&str` constants `source` declares, in order. Any other line declaring a
    /// const or a static, but [`portal::REASON_TEXT`], is an error naming it, so a copy in another
    /// spelling cannot go unpinned.
    fn declared(source: &str) -> Result<Vec<&str>, String> {
        let mut names = Vec::new();
        for line in source.lines() {
            let code = line.trim_start();
            let mut words = code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            if code.starts_with("//") || !words.any(|word| word == "const" || word == "static") {
                continue;
            }
            if code == "pub(crate) const REASON_TEXT: usize = 200;" {
                continue;
            }
            match code
                .strip_prefix("pub(crate) const ")
                .and_then(|rest| rest.split_once(": &str = "))
            {
                Some((name, _)) if name.chars().all(|c| c.is_ascii_uppercase() || c == '_') => names.push(name),
                _ => return Err(format!("not a reason this test can pin: {line:?}")),
            }
        }
        Ok(names)
    }

    #[test]
    fn a_reason_in_another_spelling_is_refused() {
        let pinned = "/// A reason.\npub(crate) const NAME_TAKEN: &str = \"taken\";\n";
        assert_eq!(declared(pinned), Ok(vec!["NAME_TAKEN"]));
        for other in [
            "pub const GONE: &str = \"gone\";",
            "pub(crate) const GONE: &'static str = \"gone\";",
            "pub(crate)const GONE: &str = \"gone\";",
            "pub(crate) static GONE: &str = \"gone\";",
            "const GONE: &str = \"gone\";",
            "pub(crate) const GONE:&str = \"gone\";",
            "pub(crate) const LIMIT: usize = 3;",
        ] {
            assert!(declared(&format!("{pinned}{other}\n")).is_err(), "{other}");
        }
    }

    #[test]
    fn the_portal_copies_are_the_contract_reasons() {
        let source = include_str!("../../../../portal/src/reasons.rs");
        let declared = declared(source).unwrap();
        let pinned: Vec<&str> = PINNED.iter().map(|(name, _, _)| *name).collect();
        assert_eq!(
            declared, pinned,
            "every reason in portal/src/reasons.rs is pinned here, in file order"
        );
        assert!(
            !source.lines().any(|line| line.trim_start().starts_with("use ")),
            "the portal file imports nothing"
        );
        for (name, copy, contract) in PINNED {
            assert_eq!(copy, contract, "{name}");
            assert!(
                copy.chars().count() <= portal::REASON_TEXT,
                "the portal cuts {name} before comparing it"
            );
        }
    }
}
