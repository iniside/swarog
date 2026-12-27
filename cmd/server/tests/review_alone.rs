//! The merge gate of an author who works alone, through the front door of the real monolith: review asks the real
//! lorehub, which reads the real authz's grants and global roles.
#![cfg(all(feature = "lorehub", feature = "review"))]

mod support;

use serde_json::{json, Value};

const REPOSITORY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REQUEST: &str = "0b5e0000-0000-4000-8000-000000000001";

async fn role(m: &support::Monolith, resource: Option<&str>, kind: &str, id: &str, role: &str) {
    let sql = match resource {
        Some(_) => "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) VALUES ('lorehub', $1, $2, $3, $4)",
        None => "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) SELECT 'lorehub', $2, $3, $4 WHERE $1::text IS NULL",
    };
    sqlx::query(sql)
        .bind(resource)
        .bind(kind)
        .bind(id)
        .bind(role)
        .execute(&m.pool)
        .await
        .unwrap();
}

async fn revoke(m: &support::Monolith, id: &str) {
    sqlx::query("WITH g AS (DELETE FROM authz.grants WHERE principal_id = $1) DELETE FROM authz.global_roles WHERE principal_id = $1")
        .bind(id)
        .execute(&m.pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_approvals_are_waived_exactly_while_nobody_else_may_review() {
    let Some(m) = support::Monolith::boot("review_alone").await else {
        return;
    };
    let (author, other) = (m.guest().await, m.guest().await);
    let (me, them) = (author["user_id"].as_str().unwrap(), other["user_id"].as_str().unwrap());
    sqlx::query("INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES (decode($1, 'hex'), 'game', $2, true)")
        .bind(REPOSITORY)
        .bind(me)
        .execute(&m.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, base_head, title, \
         description, author_id, author_handle, state, draft, labels) \
         VALUES ($1::uuid, $2, repeat('b', 32), repeat('c', 32), repeat('d', 64), repeat('e', 64), 'Fog', '', $3, 'Ann#0001', \
         'open', false, '{}')",
    )
    .bind(REQUEST)
    .bind(REPOSITORY)
    .bind(me)
    .execute(&m.pool)
    .await
    .unwrap();
    role(&m, Some(REPOSITORY), "user", me, "creator").await;
    role(&m, Some(REPOSITORY), "client", "c_tool", "developer").await;
    role(&m, None, "client", "c_bridge", "admin").await;

    let alone = async |what: &str, want: bool| {
        let resp = m
            .http
            .post(format!("{}/review/merge-requests/{REQUEST}/get", m.origin))
            .header("X-Api-Key", "dev-key-server")
            .bearer_auth(author["token"].as_str().unwrap())
            .json(&json!({"cursor": "", "limit": 0}))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let view: Value = resp.json().await.unwrap_or_default();
        assert_eq!(status, 200, "{what}: {view}; log:\n{}", m.server.log_text());
        let seen = (
            &view["approvals_waived"],
            &view["merge_allowed"],
            &view["review_blocked"],
        );
        assert_eq!(seen, (&json!(want), &json!(want), &json!(!want)), "{what}: {view}");
        assert_eq!(view["approvals_required"], 1, "{what}");
    };
    alone("the author beside service clients", true).await;
    for (scope, name, want) in [
        (Some(REPOSITORY), "viewer", true),
        (Some(REPOSITORY), "reviewer", false),
        (Some(REPOSITORY), "developer", false),
        (None, "repo-creator", true),
        (None, "reviewer", false),
        (None, "admin", false),
    ] {
        role(&m, scope, "user", them, name).await;
        alone(&format!("{name} on {scope:?}"), want).await;
        revoke(&m, them).await;
    }
    alone("the author again", true).await;
    m.down().await;
}
