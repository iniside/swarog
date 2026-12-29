use serde_json::json;
use testdb::test_pool;

use super::{load_setting, save_setting, Setting};
use crate::test_support::{migrated, unique};

#[tokio::test]
async fn a_setting_is_changed_only_by_a_writer_that_saw_it() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let name = unique(&pool).await;
    let (first, second) = (json!("fake"), json!(["https://shop.example"]));
    assert_eq!(load_setting(&pool, &name).await.unwrap(), None);
    assert!(!save_setting(&pool, &name, &first, Some(1), "ann").await.unwrap());
    assert!(save_setting(&pool, &name, &first, None, "ann").await.unwrap());
    assert!(!save_setting(&pool, &name, &second, None, "bob").await.unwrap());
    let stored = load_setting(&pool, &name).await.unwrap();
    assert_eq!(
        stored,
        Some(Setting {
            value: first,
            version: 1,
            updated_by: "ann".into(),
        })
    );

    assert!(save_setting(&pool, &name, &second, Some(1), "bob").await.unwrap());
    assert!(!save_setting(&pool, &name, &json!(null), Some(1), "ann").await.unwrap());
    let stored = load_setting(&pool, &name).await.unwrap();
    assert_eq!(
        stored,
        Some(Setting {
            value: second,
            version: 2,
            updated_by: "bob".into(),
        })
    );
}
