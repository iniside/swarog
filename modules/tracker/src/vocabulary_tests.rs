//! The vocabulary read against the local Postgres.

use opsapi::{Identity, Status};
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{User, VocabularyValue};

use crate::service::MISSING_USER;
use crate::test_support::{assert_refused, fixture, who, Fixture, BOB};

/// Rows this file inserts; deleted before and after each test, so the seeded vocabulary stays as
/// `migrate` left it for the other tests.
const TEST_VALUES: [&str; 2] = ["a-tie", "zz-archived"];

impl Fixture {
    async fn clear_test_values(&self) {
        for table in ["tracker.types", "tracker.flags", "tracker.priorities"] {
            let sql = format!("DELETE FROM {table} WHERE name = ANY($1)");
            let names: Vec<String> = TEST_VALUES.iter().map(|n| n.to_string()).collect();
            self.pipe.execute(&sql, &[(&names, Type::TEXT_ARRAY)]).await.unwrap();
        }
    }

    async fn insert_value(&self, table: &str, name: &str, position: i16, archived: bool) {
        let sql = format!("INSERT INTO {table} (name, description, position, archived) VALUES ($1, 'test', $2, $3)");
        self.pipe
            .execute(&sql, &[(&name, Type::TEXT), (&position, Type::INT2), (&archived, Type::BOOL)])
            .await
            .unwrap();
    }
}

fn names(values: &[VocabularyValue]) -> Vec<(&str, bool)> {
    values.iter().map(|v| (v.name.as_str(), v.archived)).collect()
}

#[tokio::test]
async fn the_vocabulary_lists_every_value_by_position_then_name_and_marks_the_archived() {
    let f = fixture().await;
    f.clear_test_values().await;
    // "a-tie" shares position 2 with the seeded "bug" and sorts before it by name; the archived
    // value at position 0 comes first and is still listed.
    f.insert_value("tracker.types", "a-tie", 2, false).await;
    f.insert_value("tracker.types", "zz-archived", 0, true).await;
    f.insert_value("tracker.priorities", "zz-archived", 9, true).await;
    let read = f.projects.vocabulary(who(BOB)).await;
    f.clear_test_values().await;
    let vocabulary = read.unwrap();

    assert_eq!(
        names(&vocabulary.types),
        [
            ("zz-archived", true),
            ("feature", false),
            ("a-tie", false),
            ("bug", false),
            ("limit", false),
            ("perf", false),
            ("test-gap", false),
            ("debt", false),
            ("chore", false),
            ("content", false),
        ]
    );
    assert_eq!(names(&vocabulary.flags), [("security", false), ("unconfirmed", false)]);
    assert_eq!(
        names(&vocabulary.priorities),
        [("now", false), ("next", false), ("later", false), ("zz-archived", true)]
    );
    let later = &vocabulary.priorities[2];
    assert_eq!((later.description.as_str(), later.position), ("With a decision record, replaces Deferred.", 3));
}

#[tokio::test]
async fn the_vocabulary_needs_a_user_identity() {
    let f = fixture().await;
    assert_refused(f.projects.vocabulary(Identity::none()).await, Status::Invalid, MISSING_USER);
}
