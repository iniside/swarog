//! `[RV18]` (tag `m` in the monolith), run inside the review pass: a push to the default branch of a
//! watched repository reaches the watcher's inbox and nobody else's.
//!
//! In the split four processes carry it: `lorehub.setWatch` goes through gateway-svc to
//! lorehub-svc, whose bridge sees the fake's main move and queues the notice with the push;
//! lorehub-svc's worker asks authz-svc whether the watcher reads the repository and emits
//! `lorehub.watch_notified`, which notifications-svc writes to the inbox the front door reads.
//!
//! B watches before [RV5]'s move and A, who reads the repository too, does not: A's empty list shows
//! the recipients are the watchers, not the readers. The push has no hint, so the row names no
//! actor. The merge requests were opened before B watched, so the push is B's only watch row.

use anyhow::{Context as _, Result};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::poll_events;
use crate::review_checks::{inbox, inbox_delivered, Row};
use crate::{friends_call, Ctx, FriendUser, Proof};

/// `user` watches `repo`.
pub(super) async fn watch(ctx: &Ctx, front: &str, user: &FriendUser, repo: &str) -> Result<u16> {
    let path = format!("/lorehub/repositories/{repo}/watch");
    let body = Some(json!({ "watching": true }));
    let (code, _) = friends_call(ctx, front, &user.token, Method::POST, &path, body)
        .await
        .context("watch the pass's repository")?;
    Ok(code)
}

/// `[RV18]`: `watched` is what [`watch`] answered for `b`, `head` is main's new head.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    tag: &str,
    (a, b): (&FriendUser, &FriendUser),
    (repo, head, watched): (&str, &str, u16),
) -> Result<()> {
    let sent: Vec<(String, Value)> = poll_events(pool, "lorehub.watch_notified", repo, 1).await?;
    let delivered = match sent.first() {
        Some((event_id, _)) => inbox_delivered(pool, "notifications.lorehub-watch-notified.v1", event_id).await,
        None => 0,
    };
    let (a_code, a_rows) = inbox(ctx, front, a).await?;
    let (b_code, b_rows) = inbox(ctx, front, b).await?;
    let of_watch =
        |rows: Vec<Row>| -> Vec<Row> { rows.into_iter().filter(|r| r.0.starts_with("repository.")).collect() };
    let (a_rows, b_rows) = (of_watch(a_rows), of_watch(b_rows));
    let want: Row = (
        "repository.pushed".to_string(),
        head.to_string(),
        String::new(),
        repo.to_string(),
        "main".to_string(),
        String::new(),
    );
    p.check(
        &format!("[RV18{tag}] B watches the repository (204), its default branch moves -> one lorehub.watch_notified and B's /notifications/list holds exactly one watch row, repository.pushed naming main and the new head; A, a reader who does not watch, none"),
        watched == 204
            && sent.len() == 1
            && delivered == 1
            && a_code == 200
            && a_rows.is_empty()
            && b_code == 200
            && b_rows == [want],
        format!("watch={watched} sent={sent:?} delivered={delivered} a={a_code} {a_rows:?} b={b_code} {b_rows:?}"),
    );
    Ok(())
}
