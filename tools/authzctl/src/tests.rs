use super::*;
use authzapi::{AuthzCatalog, CREATOR_ROLE};
use lifecycle::{Context, Module};
use testdb::test_pool;

fn grant(kind: &str, client: &str, role: &str) -> Grant {
    Grant {
        kind: kind.into(),
        client: client.into(),
        role: role.into(),
    }
}

#[test]
fn grant_args_takes_each_flag_once() {
    let parsed = grant_args(&["--role", "creator", "--kind", "lorehub", "--client", "c_x"]);
    assert_eq!(parsed, Ok(grant("lorehub", "c_x", "creator")));
    assert!(grant_args(&["--kind", "lorehub", "--client", "c_x"])
        .unwrap_err()
        .contains("--role"));
    assert!(grant_args(&["--kind", "a", "--kind", "b"])
        .unwrap_err()
        .contains("twice"));
    assert!(grant_args(&["--kind"]).unwrap_err().contains("needs a value"));
    assert!(grant_args(&["--client", ""]).unwrap_err().contains("needs a value"));
    assert!(grant_args(&["--bogus", "x"]).unwrap_err().contains("unknown"));
}

/// The exit codes over a migrated authz schema: an undeclared kind or role is 3, a grant and
/// its repeat 0, a malformed name 1.
#[tokio::test]
async fn grant_global_exit_codes() {
    let Some(pool) = test_pool().await else { return };
    let ctx = Context::with_db(pool.clone());
    let module = authz::Authz::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    let suffix: String = sqlx::query_scalar("SELECT substr(md5(random()::text), 1, 12)")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (kind, client) = (format!("t-ctl-{suffix}"), format!("c_ctl{suffix}"));

    assert_eq!(
        grant_global(&pool, &grant(&kind, &client, CREATOR_ROLE)).await,
        NOT_DECLARED
    );
    let svc = Service::new(pool.clone());
    svc.declare_kind(kind.clone(), "owner-ctl".into(), vec!["read".into()])
        .await
        .unwrap();
    assert_eq!(grant_global(&pool, &grant(&kind, &client, "ghost")).await, NOT_DECLARED);
    assert_eq!(grant_global(&pool, &grant(&kind, &client, CREATOR_ROLE)).await, 0);
    assert_eq!(grant_global(&pool, &grant(&kind, &client, CREATOR_ROLE)).await, 0);
    assert_eq!(grant_global(&pool, &grant(&kind, &client, "")).await, REFUSED);

    for table in ["global_roles", "kinds", "roles"] {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM authz.{table} WHERE kind = $1"
        )))
        .bind(&kind)
        .execute(&pool)
        .await;
    }
}
