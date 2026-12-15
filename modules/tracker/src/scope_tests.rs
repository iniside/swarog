use opsapi::Status;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{User, MAINTAINER_ROLE};

use crate::areas::{AREA_ARCHIVED, UNKNOWN_AREA};
use crate::service::MAY_NOT_ADMINISTER;
use crate::test_support::{assert_refused, fixture, who, Fixture, ALICE, BOB};

impl Fixture {
    async fn set_paths(&self, by: &str, project: &str, area: &str, patterns: &[&str]) -> Result<trackerapi::AreaPaths, opsapi::Error> {
        let patterns = patterns.iter().map(|p| p.to_string()).collect();
        self.projects.set_area_paths(who(by), project.into(), area.into(), patterns).await
    }

    async fn stored_paths(&self, area: &str) -> Vec<String> {
        let rows = self
            .pipe
            .query("SELECT pattern FROM tracker.area_paths WHERE area_id = $1::uuid ORDER BY position", &[(&area, Type::TEXT)])
            .await
            .unwrap();
        rows.iter().map(|row| row.get(0)).collect()
    }

    async fn project_with_area(&self) -> (String, String) {
        let project = self.create(ALICE, "SWG", false).await.unwrap().id;
        let area = self.projects.add_area(who(ALICE), project.clone(), "portal".into()).await.unwrap().id;
        (project, area)
    }
}

#[tokio::test]
async fn a_replace_set_keeps_the_given_order_and_drops_removed_patterns() {
    let f = fixture().await;
    let (project, area) = f.project_with_area().await;
    let set = f.set_paths(ALICE, &project, &area, &["portal/**", "docs/reference/tracker-cli.md", "api/portal/*"]).await.unwrap();
    assert_eq!(set.area, area);
    assert_eq!(set.patterns, ["portal/**", "docs/reference/tracker-cli.md", "api/portal/*"]);
    assert_eq!(f.stored_paths(&area).await, ["portal/**", "docs/reference/tracker-cli.md", "api/portal/*"]);

    f.set_paths(ALICE, &project, &area, &["api/portal/*", "web/**"]).await.unwrap();
    assert_eq!(f.stored_paths(&area).await, ["api/portal/*", "web/**"]);
    f.set_paths(ALICE, &project, &area, &[]).await.unwrap();
    assert!(f.stored_paths(&area).await.is_empty());
}

#[tokio::test]
async fn an_archived_or_unknown_area_is_refused_and_keeps_its_paths() {
    let f = fixture().await;
    let (project, area) = f.project_with_area().await;
    f.set_paths(ALICE, &project, &area, &["portal/**"]).await.unwrap();
    f.projects.archive_area(who(ALICE), project.clone(), area.clone()).await.unwrap();
    assert_refused(f.set_paths(ALICE, &project, &area, &["web/**"]).await, Status::Invalid, AREA_ARCHIVED);
    assert_eq!(f.stored_paths(&area).await, ["portal/**"]);

    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    let theirs = f.projects.add_area(who(ALICE), other, "core".into()).await.unwrap().id;
    for unknown in [theirs.as_str(), "00000000-0000-4000-8000-0000000000ff", "not-a-uuid"] {
        assert_refused(f.set_paths(ALICE, &project, unknown, &["web/**"]).await, Status::NotFound, UNKNOWN_AREA);
    }
    assert!(f.stored_paths(&theirs).await.is_empty());
}

#[tokio::test]
async fn only_a_project_admin_sets_area_paths() {
    let f = fixture().await;
    let (project, area) = f.project_with_area().await;
    f.authz.grants(BOB, &project, MAINTAINER_ROLE);
    assert_refused(f.set_paths(BOB, &project, &area, &["portal/**"]).await, Status::Forbidden, MAY_NOT_ADMINISTER);
    assert!(f.stored_paths(&area).await.is_empty());
}

#[tokio::test]
async fn deleting_an_area_deletes_its_paths() {
    let f = fixture().await;
    let (project, area) = f.project_with_area().await;
    f.set_paths(ALICE, &project, &area, &["portal/**", "web/**"]).await.unwrap();
    f.pipe.execute("DELETE FROM tracker.areas WHERE id = $1::uuid", &[(&area, Type::TEXT)]).await.unwrap();
    assert!(f.stored_paths(&area).await.is_empty());
}

#[tokio::test]
async fn malformed_patterns_are_invalid_before_any_io() {
    let f = fixture().await;
    let (project, area) = f.project_with_area().await;
    let long = "a".repeat(257);
    let refused: [(&[&str], &str); 8] = [
        (&[""], "patterns[0]: 1 to 256 bytes"),
        (&["web/**", &long], "patterns[1]: 1 to 256 bytes"),
        (&["/etc/**"], "patterns[0]: a repository-relative path"),
        (&["C:/x"], "patterns[0]: a repository-relative path"),
        (&["a/../b"], "patterns[0]: a .. segment"),
        (&["..\\b"], "patterns[0]: a .. segment"),
        (&["a\nb"], "patterns[0]: a control character"),
        (&["web/**", "web/**"], "patterns[1]: a repeat"),
    ];
    for (patterns, message) in refused {
        assert_refused(f.set_paths(ALICE, "not-a-project", &area, patterns).await, Status::Invalid, message);
    }
    let many: Vec<String> = (0..65).map(|i| format!("p{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_refused(f.set_paths(ALICE, &project, &area, &many).await, Status::Invalid, "patterns: at most 64");
    f.set_paths(ALICE, &project, &area, &many[..64]).await.unwrap();
    f.set_paths(ALICE, &project, &area, &["a".repeat(256).as_str()]).await.unwrap();
    assert!(f.stored_paths(&area).await.len() == 1);
}
