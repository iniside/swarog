//! The member ops against the local Postgres and the in-memory authz and directory.

use opsapi::Status;
use trackerapi::{User, ADMIN_ROLE, CREATE_PROJECT, MAINTAINER_ROLE, READ, VIEWER_ROLE, WRITE};

use crate::members::{ALREADY_MEMBER, LAST_ADMIN, MEMBER_CHANGED, UNKNOWN_HANDLE, UNKNOWN_USER_NAME};
use crate::service::{MAY_NOT_ADMINISTER, REGISTRATION_PENDING, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE, BOB, CAROL};

const CREATOR: &str = authzapi::CREATOR_ROLE;

impl Fixture {
    /// A private project of `ALICE`, its creator.
    async fn project(&self) -> String {
        self.create(ALICE, "SWG", false).await.unwrap().id
    }

    async fn add(
        &self,
        by: &str,
        project: &str,
        handle: &str,
        role: &str,
    ) -> Result<trackerapi::Member, opsapi::Error> {
        self.projects
            .add_member(who(by), project.into(), handle.into(), role.into())
            .await
    }

    async fn change(
        &self,
        by: &str,
        project: &str,
        user: &str,
        role: &str,
        shown: &str,
    ) -> Result<trackerapi::Member, opsapi::Error> {
        self.projects
            .change_member(who(by), project.into(), user.into(), role.into(), shown.into())
            .await
    }

    async fn remove(&self, by: &str, project: &str, user: &str, shown: &str) -> Result<(), opsapi::Error> {
        self.projects
            .remove_member(who(by), project.into(), user.into(), shown.into())
            .await
    }
}

#[tokio::test]
async fn the_creator_as_last_admin_is_neither_removed_nor_demoted() {
    let f = fixture().await;
    let id = f.project().await;
    assert_refused(
        f.change(ALICE, &id, ALICE, VIEWER_ROLE, CREATOR).await,
        Status::Conflict,
        LAST_ADMIN,
    );
    assert_refused(f.remove(ALICE, &id, ALICE, CREATOR).await, Status::Conflict, LAST_ADMIN);
    assert_eq!(f.authz.role_on(ALICE, &id).as_deref(), Some(CREATOR));

    f.add(ALICE, &id, "Bob#0002", ADMIN_ROLE).await.unwrap();
    f.change(ALICE, &id, ALICE, VIEWER_ROLE, CREATOR).await.unwrap();
    assert_eq!(f.authz.role_on(ALICE, &id).as_deref(), Some(VIEWER_ROLE));
}

#[tokio::test]
async fn an_admin_role_holder_as_last_admin_is_neither_removed_nor_demoted() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Bob#0002", ADMIN_ROLE).await.unwrap();
    f.remove(ALICE, &id, ALICE, CREATOR).await.unwrap();
    assert_refused(
        f.change(BOB, &id, BOB, MAINTAINER_ROLE, ADMIN_ROLE).await,
        Status::Conflict,
        LAST_ADMIN,
    );
    assert_refused(f.remove(BOB, &id, BOB, ADMIN_ROLE).await, Status::Conflict, LAST_ADMIN);
    assert_eq!(f.authz.role_on(BOB, &id).as_deref(), Some(ADMIN_ROLE));
}

#[tokio::test]
async fn an_admin_role_holder_demotes_the_creator() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Bob#0002", ADMIN_ROLE).await.unwrap();
    let changed = f.change(BOB, &id, ALICE, MAINTAINER_ROLE, CREATOR).await.unwrap();
    assert_eq!(
        (changed.handle.as_str(), changed.role.as_str()),
        ("Alice#0001", MAINTAINER_ROLE)
    );
    assert_eq!(f.authz.role_on(ALICE, &id).as_deref(), Some(MAINTAINER_ROLE));
}

#[tokio::test]
async fn a_member_without_admin_is_forbidden_and_a_stranger_meets_not_found() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Bob#0002", MAINTAINER_ROLE).await.unwrap();
    f.authz.grants(CAROL, &id, VIEWER_ROLE);
    assert_refused(
        f.projects.members(who(BOB), id.clone()).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.add(BOB, &id, "Carol#0003", VIEWER_ROLE).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.change(BOB, &id, CAROL, MAINTAINER_ROLE, VIEWER_ROLE).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.remove(BOB, &id, CAROL, VIEWER_ROLE).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_eq!(f.authz.role_on(CAROL, &id).as_deref(), Some(VIEWER_ROLE));

    let stranger = "00000000-0000-4000-8000-00000000000d";
    assert_refused(
        f.projects.members(who(stranger), id.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.add(stranger, &id, "Carol#0003", VIEWER_ROLE).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn an_unknown_handle_is_invalid_and_grants_nothing() {
    let f = fixture().await;
    let id = f.project().await;
    assert_refused(
        f.add(ALICE, &id, "Nobody#9999", VIEWER_ROLE).await,
        Status::Invalid,
        UNKNOWN_HANDLE,
    );
    let members = f.projects.members(who(ALICE), id.clone()).await.unwrap();
    assert_eq!(members.members.len(), 1);
}

#[tokio::test]
async fn a_role_that_cannot_be_given_is_invalid_and_names_the_ones_that_can() {
    let f = fixture().await;
    let id = f.project().await;
    let allowed = "role: not one of viewer, contributor, maintainer, admin";
    for role in ["owner", CREATOR, trackerapi::PROJECT_CREATOR_ROLE] {
        assert_refused(f.add(ALICE, &id, "Bob#0002", role).await, Status::Invalid, allowed);
    }
    f.add(ALICE, &id, "Bob#0002", VIEWER_ROLE).await.unwrap();
    assert_refused(
        f.change(ALICE, &id, BOB, CREATOR, VIEWER_ROLE).await,
        Status::Invalid,
        allowed,
    );
    assert_eq!(f.authz.role_on(BOB, &id).as_deref(), Some(VIEWER_ROLE));
}

#[tokio::test]
async fn members_names_the_project_holders_by_handle_and_leaves_out_global_roles() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Carol#0003", VIEWER_ROLE).await.unwrap();
    f.add(ALICE, &id, "Bob#0002", MAINTAINER_ROLE).await.unwrap();
    f.authz.holds_globally(BOB, &[READ]);
    let gone = "00000000-0000-4000-8000-00000000000e";
    f.authz.grants(gone, &id, VIEWER_ROLE);

    let members = f.projects.members(who(ALICE), id.clone()).await.unwrap();
    let seen: Vec<(&str, &str, &str)> = members
        .members
        .iter()
        .map(|m| (m.user.as_str(), m.handle.as_str(), m.role.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (gone, UNKNOWN_USER_NAME, VIEWER_ROLE),
            (ALICE, "Alice#0001", CREATOR),
            (BOB, "Bob#0002", MAINTAINER_ROLE),
            (CAROL, "Carol#0003", VIEWER_ROLE),
        ]
    );
    assert_eq!(members.grantable, ["viewer", "contributor", "maintainer", "admin"]);
}

#[tokio::test]
async fn a_user_holding_a_role_is_not_added_again() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Bob#0002", VIEWER_ROLE).await.unwrap();
    assert_refused(
        f.add(ALICE, &id, "Bob#0002", ADMIN_ROLE).await,
        Status::Conflict,
        ALREADY_MEMBER,
    );
    assert_eq!(f.authz.role_on(BOB, &id).as_deref(), Some(VIEWER_ROLE));
}

#[tokio::test]
async fn a_role_changed_since_it_was_shown_asks_for_a_reload() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Bob#0002", VIEWER_ROLE).await.unwrap();
    assert_refused(
        f.change(ALICE, &id, BOB, ADMIN_ROLE, MAINTAINER_ROLE).await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    assert_refused(
        f.remove(ALICE, &id, BOB, MAINTAINER_ROLE).await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    assert_refused(
        f.remove(ALICE, &id, CAROL, VIEWER_ROLE).await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    f.remove(ALICE, &id, BOB, VIEWER_ROLE).await.unwrap();
    assert_eq!(f.authz.role_on(BOB, &id), None);
}

#[tokio::test]
async fn a_pending_project_has_no_members_yet() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    f.authz.grants(ALICE, &pending.id, CREATOR);
    assert_refused(
        f.projects.members(who(ALICE), pending.id.clone()).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
}

/// A role's actions outside the project catalog (the global create-project, another kind's action)
/// ask nothing of the granter: an `admin` holder grants it.
#[tokio::test]
async fn only_project_actions_of_a_role_are_asked_of_the_granter() {
    let f = fixture().await;
    let id = f.project().await;
    f.add(ALICE, &id, "Bob#0002", ADMIN_ROLE).await.unwrap();
    f.authz.roles.lock().unwrap().push(authzapi::RoleInfo {
        name: "lead".into(),
        actions: [READ, WRITE, CREATE_PROJECT, "deploy"]
            .iter()
            .map(|a| a.to_string())
            .collect(),
    });
    let added = f.add(BOB, &id, "Carol#0003", "lead").await.unwrap();
    assert_eq!(added.role, "lead");
    assert_eq!(f.authz.role_on(CAROL, &id).as_deref(), Some("lead"));
}

#[tokio::test]
async fn member_ops_accept_a_project_key() {
    let f = fixture().await;
    let id = f.project().await;
    let added = f.add(ALICE, "SWG", "Bob#0002", VIEWER_ROLE).await.unwrap();
    assert_eq!(added.role, VIEWER_ROLE);
    assert_eq!(f.authz.role_on(BOB, &id).as_deref(), Some(VIEWER_ROLE));
    let listed = f.projects.members(who(ALICE), "SWG".into()).await.unwrap();
    assert!(listed.members.iter().any(|m| m.user == BOB));
    let changed = f.change(ALICE, "SWG", BOB, MAINTAINER_ROLE, VIEWER_ROLE).await.unwrap();
    assert_eq!(changed.role, MAINTAINER_ROLE);
    f.remove(ALICE, "SWG", BOB, MAINTAINER_ROLE).await.unwrap();
    assert_eq!(f.authz.role_on(BOB, &id), None);
}
