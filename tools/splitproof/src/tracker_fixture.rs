//! What the tracker passes share: the key policies of the install scripts, seeded users and keys, the gateway calls and
//! the request bodies.

use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::Ctx;

pub(super) const WAIT: Duration = Duration::from_secs(45);

const TRACKER_SCRIPT: &str = include_str!("../../../scripts/lib/tracker.sh");
const PORTAL_SCRIPT: &str = include_str!("../../../scripts/lib/portal.sh");

/// The key policy `scripts/lib/tracker.sh` gives the tracker CLI's role, as the comma-joined value the install script writes.
pub(super) fn tracker_policy() -> Result<String> {
    policy(TRACKER_SCRIPT, "SWAROG_TRACKER_API_POLICY")
}

/// The key policy `scripts/lib/portal.sh` gives the portal's role.
pub(super) fn portal_policy() -> Result<String> {
    policy(PORTAL_SCRIPT, "SWAROG_PORTAL_API_POLICY")
}

fn policy(script: &str, name: &str) -> Result<String> {
    let ops = shellassign::quoted_list(script, name).map_err(anyhow::Error::msg)?;
    Ok(ops.join(","))
}

pub(super) struct SeededUser {
    pub(super) user_id: String,
    pub(super) token: String,
    pub(super) handle: String,
}

pub(super) struct SeededKey {
    pub(super) role_name: String,
    pub(super) key_name: String,
    pub(super) secret: String,
}

/// Seeds an apikeys role holding `policy` and a key on it, named by `kind` and `nonce`; the caller
/// deletes both by [`SeededKey`]'s names.
pub(super) async fn seed_api_key(pool: &PgPool, kind: &str, nonce: &str, policy: &str) -> Result<SeededKey> {
    let role_name = format!("sp-tr-{kind}-role-{nonce}");
    let key_name = format!("sp-tr-{kind}-key-{nonce}");
    let secret = format!(
        "ak_{}",
        URL_SAFE_NO_PAD.encode(Sha256::digest(format!("sp-tr-{kind}-sec-{nonce}").as_bytes()))
    );
    let hash = URL_SAFE_NO_PAD.encode(Sha256::digest(secret.as_bytes()));
    let prefix: String = secret.chars().take(12).collect();

    sqlx::query("INSERT INTO apikeys.roles (name, policy) VALUES ($1, $2)")
        .bind(&role_name)
        .bind(policy)
        .execute(pool)
        .await
        .with_context(|| format!("seed apikeys role {role_name}"))?;
    sqlx::query(
        "INSERT INTO apikeys.keys (name, secret_hash, prefix, role, created_by) VALUES ($1, $2, $3, $4, 'splitproof')",
    )
    .bind(&key_name)
    .bind(&hash)
    .bind(&prefix)
    .bind(&role_name)
    .execute(pool)
    .await
    .with_context(|| format!("seed apikeys key {key_name}"))?;

    Ok(SeededKey {
        role_name,
        key_name,
        secret,
    })
}

/// Deletes the keys [`seed_api_key`] seeded, then their roles: a key names its role
/// (`apikeys.keys.role`, the schema's one foreign key), so the keys go first.
pub(super) async fn drop_seeded_keys(pool: &PgPool, keys: &[SeededKey]) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    let key_names: Vec<&str> = keys.iter().map(|k| k.key_name.as_str()).collect();
    let role_names: Vec<&str> = keys.iter().map(|k| k.role_name.as_str()).collect();
    sqlx::query("DELETE FROM apikeys.keys WHERE name = ANY($1)")
        .bind(&key_names)
        .execute(pool)
        .await
        .context("delete seeded apikeys keys")?;
    sqlx::query("DELETE FROM apikeys.roles WHERE name = ANY($1)")
        .bind(&role_names)
        .execute(pool)
        .await
        .context("delete seeded apikeys roles")?;
    Ok(())
}

pub(super) fn project_key(label: &str, nonce: &str) -> String {
    let digest = Sha256::digest(format!("{label}-{nonce}").as_bytes());
    digest[..8].iter().map(|b| (b'A' + (b % 26)) as char).collect()
}

pub(super) fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

pub(super) async fn poll_wait<F, Fut>(limit: Duration, mut check: F) -> Result<bool>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    let deadline = Instant::now() + limit;
    loop {
        if check().await? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

pub(super) async fn tracker_call(
    ctx: &Ctx,
    front: &str,
    api_key: &str,
    bearer: &str,
    path: &str,
    body: Value,
) -> Result<(u16, Value)> {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(format!("{front}{path}"))
            .header("X-Api-Key", api_key)
            .header("Authorization", format!("Bearer {bearer}"))
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let text = r.text().await.unwrap_or_default();
        let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
        return Ok((code, parsed));
    }
    bail!("POST {path} rate-limited out")
}

pub(super) async fn tracker_public_call(
    ctx: &Ctx,
    front: &str,
    api_key: &str,
    path: &str,
    body: Value,
) -> Result<(u16, Value)> {
    for _ in 0..15 {
        let r = ctx
            .http
            .post(format!("{front}{path}"))
            .header("X-Api-Key", api_key)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let text = r.text().await.unwrap_or_default();
        let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
        return Ok((code, parsed));
    }
    bail!("POST {path} rate-limited out")
}

pub(super) async fn accounts_call(
    ctx: &Ctx,
    front: &str,
    bearer: &str,
    path: &str,
    body: Value,
) -> Result<(u16, Value)> {
    tracker_call(ctx, front, "dev-key-client", bearer, path, body).await
}

pub(super) fn new_item_body(title: String, item_type: &str, area: &str, distinct_because: &str) -> Value {
    json!({
        "title": title, "body": "crash repro details", "item_type": item_type, "priority": "",
        "flags": [], "area": area, "owner": "", "delegate": "", "on_behalf_of": "",
        "model": "splitproof", "distinct_because": distinct_because, "claim_token": "",
    })
}

pub(super) fn state_body(
    expected_version: i64,
    state: &str,
    subject: &str,
    decided_by: &str,
    what: &str,
    quote: &str,
    on_behalf_of: &str,
) -> Value {
    json!({
        "expected_version": expected_version, "state": state, "subject": subject,
        "decided_by": decided_by, "what": what, "quote": quote,
        "on_behalf_of": on_behalf_of, "model": "splitproof",
    })
}

/// The body, step list and section list of a one-step plan sync, rendered by `planmarkdown` as the CLI's sync
/// is built; the step's offsets are the parser's, so the server's render check holds. `expected_version` is
/// the version the sync names (the render's `Version:` line).
/// The body, steps and sections of a plan as `syncDocument` takes them; `steps` are titles with their task's key,
/// numbered from 1, and `notes` is the text of a section of its own.
pub(super) fn plan_sync_parts(
    title: &str,
    expected_version: i64,
    steps: &[(&str, Option<&str>)],
    notes: &str,
) -> Result<(String, Value, Value)> {
    let plan = planmarkdown::Plan {
        title: title.to_string(),
        priority: String::new(),
        area: String::new(),
        version: expected_version,
        sections: vec![
            planmarkdown::Section {
                title: planmarkdown::STEPS_SECTION.to_string(),
                body: String::new(),
            },
            planmarkdown::Section {
                title: "Notes".to_string(),
                body: notes.to_string(),
            },
        ],
        steps: steps
            .iter()
            .zip(1..)
            .map(|((title, key), id)| planmarkdown::Step {
                id: id.to_string(),
                key: key.map(str::to_string),
                title: title.to_string(),
                tags: vec!["feature".to_string()],
                body: "Wire commit links.".to_string(),
            })
            .collect(),
    };
    let body = planmarkdown::render(&plan);
    let parsed =
        planmarkdown::parse(&body, None).map_err(|err| anyhow::anyhow!("the plan render does not parse: {err:?}"))?;
    let steps: Vec<Value> = parsed
        .steps()
        .map(|(step, span)| json!({ "id": step.id, "key": step.key.clone().unwrap_or_default(), "title": step.title, "start": span.start, "end": span.end, "tags": step.tags }))
        .collect();
    let sections: Vec<Value> = parsed
        .plan
        .sections
        .iter()
        .map(|s| json!({ "title": s.title, "body": s.body }))
        .collect();
    Ok((body, Value::Array(steps), Value::Array(sections)))
}

#[cfg(test)]
mod policy_tests {
    use super::{portal_policy, tracker_policy};

    #[test]
    fn the_portal_policy_is_read_from_the_install_script_and_holds_an_op_of_each_prefix() {
        let policy = portal_policy().expect("portal.sh assigns the policy once");
        let ops: Vec<&str> = policy.split(',').collect();
        for op in [
            "lorehub.list",
            "review.publicGet",
            "notifications.markAllRead",
            "accounts.me",
            "tracker.publicItem",
            "tracker.editPlan",
        ] {
            assert!(ops.contains(&op), "{op} is in the portal policy");
        }
    }

    #[test]
    fn the_tracker_policy_is_read_from_the_install_script_and_holds_an_op_of_each_prefix() {
        let policy = tracker_policy().expect("tracker.sh assigns the policy once");
        let ops: Vec<&str> = policy.split(',').collect();
        for op in ["tracker.createItem", "accounts.createAgent"] {
            assert!(ops.contains(&op), "{op} is in the tracker policy");
        }
    }
}
