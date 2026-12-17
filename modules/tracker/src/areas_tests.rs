//! The area ops against the local Postgres and the in-memory authz.

use opsapi::Status;
use trackerapi::{User, VIEWER_ROLE};

use crate::areas::{name_taken, AREA_ARCHIVED, UNKNOWN_AREA};
use crate::service::{MAY_NOT_ADMINISTER, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE, BOB, CAROL};

impl Fixture {
    async fn add_area(&self, by: &str, project: &str, name: &str) -> Result<trackerapi::Area, opsapi::Error> {
        self.projects.add_area(who(by), project.into(), name.into()).await
    }

    async fn rename_area(
        &self,
        by: &str,
        project: &str,
        area: &str,
        name: &str,
    ) -> Result<trackerapi::Area, opsapi::Error> {
        self.projects
            .rename_area(who(by), project.into(), area.into(), name.into())
            .await
    }

    async fn area_names(&self, by: &str, project: &str) -> Vec<(String, bool)> {
        let areas = self.projects.areas(who(by), project.into()).await.unwrap().areas;
        areas.into_iter().map(|a| (a.name, a.archived)).collect()
    }
}

fn names(list: &[(&str, bool)]) -> Vec<(String, bool)> {
    list.iter()
        .map(|(name, archived)| (name.to_string(), *archived))
        .collect()
}

#[tokio::test]
async fn an_admin_adds_and_renames_areas_and_a_name_stays_unique_in_its_project() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let core = f.add_area(ALICE, &id, "core").await.unwrap();
    f.add_area(ALICE, &id, "api").await.unwrap();
    f.add_area(ALICE, &other, "core").await.unwrap();
    assert_refused(
        f.add_area(ALICE, &id, "core").await,
        Status::Invalid,
        &name_taken("core").msg,
    );
    assert_refused(
        f.rename_area(ALICE, &id, &core.id, "api").await,
        Status::Invalid,
        &name_taken("api").msg,
    );

    let renamed = f.rename_area(ALICE, &id, &core.id, "engine").await.unwrap();
    assert_eq!(
        (renamed.id.as_str(), renamed.name.as_str()),
        (core.id.as_str(), "engine")
    );
    assert_eq!(
        f.area_names(ALICE, &id).await,
        names(&[("api", false), ("engine", false)])
    );
    assert_eq!(f.area_names(ALICE, &other).await, names(&[("core", false)]));
}

#[tokio::test]
async fn an_archived_area_stays_listed_and_takes_no_new_use() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    let core = f.add_area(ALICE, &id, "core").await.unwrap();
    f.projects
        .archive_area(who(ALICE), id.clone(), core.id.clone())
        .await
        .unwrap();
    assert_eq!(f.area_names(ALICE, &id).await, names(&[("core", true)]));

    assert_refused(
        f.rename_area(ALICE, &id, &core.id, "engine").await,
        Status::Invalid,
        AREA_ARCHIVED,
    );
    assert_refused(
        f.add_area(ALICE, &id, "core").await,
        Status::Invalid,
        &name_taken("core").msg,
    );
    f.projects
        .archive_area(who(ALICE), id.clone(), core.id.clone())
        .await
        .unwrap();
    assert_eq!(f.area_names(ALICE, &id).await, names(&[("core", true)]));
}

#[tokio::test]
async fn a_reader_lists_areas_and_only_an_admin_edits_them() {
    let f = fixture().await;
    let private = f.create(ALICE, "SWG", false).await.unwrap().id;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let core = f.add_area(ALICE, &private, "core").await.unwrap();
    f.add_area(ALICE, &public, "docs").await.unwrap();
    f.authz.grants(BOB, &private, VIEWER_ROLE);

    assert_eq!(f.area_names(BOB, &private).await, names(&[("core", false)]));
    assert_eq!(f.area_names(CAROL, &public).await, names(&[("docs", false)]));
    assert_refused(
        f.projects.areas(who(CAROL), private.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    assert_refused(
        f.add_area(BOB, &private, "api").await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.rename_area(BOB, &private, &core.id, "api").await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    let archived = f
        .projects
        .archive_area(who(BOB), private.clone(), core.id.clone())
        .await;
    assert_refused(archived, Status::Forbidden, MAY_NOT_ADMINISTER);
    assert_refused(
        f.add_area(CAROL, &public, "api").await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_eq!(f.area_names(ALICE, &private).await, names(&[("core", false)]));
}

#[tokio::test]
async fn an_area_of_another_project_or_no_area_is_unknown() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let theirs = f.add_area(ALICE, &other, "core").await.unwrap();
    for area in [theirs.id.as_str(), "00000000-0000-4000-8000-0000000000ff", "not-a-uuid"] {
        assert_refused(
            f.rename_area(ALICE, &id, area, "x").await,
            Status::NotFound,
            UNKNOWN_AREA,
        );
        let archived = f.projects.archive_area(who(ALICE), id.clone(), area.into()).await;
        assert_refused(archived, Status::NotFound, UNKNOWN_AREA);
    }
    assert_eq!(f.area_names(ALICE, &other).await, names(&[("core", false)]));
}

#[tokio::test]
async fn an_empty_or_long_area_name_is_invalid() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    let refusal = "name: 1 to 255 bytes";
    assert_refused(f.add_area(ALICE, &id, "").await, Status::Invalid, refusal);
    assert_refused(f.add_area(ALICE, &id, &"a".repeat(256)).await, Status::Invalid, refusal);
    f.add_area(ALICE, &id, &"a".repeat(255)).await.unwrap();
}
