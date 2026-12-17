//! The links of pushed revisions. `lorehub.branch_pushed` and `lorehub.branch_created` carry the revisions a
//! push put on a branch; each item key a revision's message names (`links::mentioned`) of an item in
//! the project linked to the repository gets an `implemented-by` link to that `lore-revision`, named
//! `<repository>:<signature>` ([`is_revision_ref`]), in the
//! delivery transaction (`tracker.add_ref_links`, `link_schema.rs`). A redelivery, or a rewind
//! carrying revisions already seen, adds nothing; a link a user removed comes back on a redelivery.
//!
//! A closing keyword ([`closing`]) records a closing intent (`close_schema.rs`) per item it names, in
//! the same transaction. A push to the default branch, or the unseeded creation of it, applies every
//! unapplied intent of its revisions at once (one a work branch recorded first included) when
//! `pushed_by` holds [`WRITE`] on the project, asked of `AuthzQuery` as itself before any write;
//! an authz error fails the delivery, so it is redelivered. Every other intent waits unapplied until
//! the revision reaches the default branch or a merge request of its branch merges
//! (`review_links.rs`). An applied intent is never applied again, so an item a human reopened stays
//! open under a redelivery or a rewind.
//!
//! The same transaction writes a `tracker.commits` row per revision ([`commits_tx`], `commit_schema.rs`):
//! its pusher, Lore metadata and the declared provenance its message's trailers carry.

use std::collections::HashSet;
use std::sync::Arc;

use authzapi::{AuthzQuery, Principal, PrincipalKind};
use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use lorehubevents::PushedRevision;
use sqlx::PgConnection;
use trackerapi::{AUTHZ_KIND, MAX_MENTIONS, MAX_REF_BYTES, OBJECT_LORE_REVISION, WRITE};

use crate::items::parse_key;
use crate::links::mentioned;
use crate::service::holds;
use crate::trailers::{self, cut, MAX_VALUE_BYTES};

/// The cap of a commit row's `trailers` as compact JSON; a longer block is stored as `[]`, under
/// `commits_trailers_check`'s 8192 bytes of jsonb text.
const MAX_TRAILERS_JSON_BYTES: usize = 4096;

/// The latest `committed_at` a commit row stores, in microseconds (9999-12-31T23:59:59.999999Z); a
/// value outside 0 to this is stored NULL.
const MAX_COMMITTED_AT_MICROS: i64 = 253_402_300_799_999_999;

/// The closing keywords, lowercase (plan decision 5).
const KEYWORDS: [&str; 9] = [
    "fix", "fixes", "fixed", "close", "closes", "closed", "resolve", "resolves", "resolved",
];

/// `AfterRegistration`: a push retained from before the subscription links nothing.
pub(crate) const PUSHED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.commit-links-pushed.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`PUSHED_SUB`].
pub(crate) const CREATED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.commit-links-created.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) fn on_branch_pushed<'a>(
    authz: Arc<dyn AuthzQuery>,
    mut delivery: Delivery<'a>,
    e: lorehubevents::BranchPushed,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        // Asked before the first write, so no row lock waits on authz.
        let closer = match e.on_default_branch {
            true => {
                closer(
                    conn,
                    authz.as_ref(),
                    &e.repository,
                    &e.revisions,
                    e.pushed_by.as_deref(),
                )
                .await?
            }
            false => None,
        };
        link_tx(conn, &e.repository, &e.revisions, e.pushed_by.as_deref())
            .await
            .map_err(BusError::transport)?;
        commits_tx(conn, &e.repository, &e.branch, &e.revisions, e.pushed_by.as_deref())
            .await
            .map_err(BusError::transport)?;
        intents_tx(conn, &e.repository, &e.branch, &e.revisions, closer.as_ref())
            .await
            .map(drop)
            .map_err(BusError::transport)
    })
}

/// A created branch records its intents; the default branch created by a push (not the repository's
/// first reconcile, `seeded`) also applies them, as [`on_branch_pushed`] does.
pub(crate) fn on_branch_created<'a>(
    authz: Arc<dyn AuthzQuery>,
    mut delivery: Delivery<'a>,
    e: lorehubevents::BranchCreated,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        // Asked before the first write, so no row lock waits on authz.
        let closer = match e.on_default_branch && !e.seeded {
            true => {
                closer(
                    conn,
                    authz.as_ref(),
                    &e.repository,
                    &e.revisions,
                    e.pushed_by.as_deref(),
                )
                .await?
            }
            false => None,
        };
        link_tx(conn, &e.repository, &e.revisions, e.pushed_by.as_deref())
            .await
            .map_err(BusError::transport)?;
        commits_tx(conn, &e.repository, &e.branch, &e.revisions, e.pushed_by.as_deref())
            .await
            .map_err(BusError::transport)?;
        intents_tx(conn, &e.repository, &e.branch, &e.revisions, closer.as_ref())
            .await
            .map(drop)
            .map_err(BusError::transport)
    })
}

/// Who may apply closing intents: a user holding [`WRITE`] on the project linked to the repository.
pub(crate) struct Closer {
    actor: String,
    project: String,
}

impl Closer {
    /// The project id, as text.
    pub(crate) fn project(&self) -> &str {
        &self.project
    }
}

async fn closer(
    conn: &mut PgConnection,
    authz: &dyn AuthzQuery,
    repository: &str,
    revisions: &[PushedRevision],
    pushed_by: Option<&str>,
) -> Result<Option<Closer>, BusError> {
    if !revisions
        .iter()
        .any(|r| usable(&r.signature) && !closing(&r.message).0.is_empty())
    {
        return Ok(None);
    }
    writer(conn, authz, repository, pushed_by).await
}

/// `actor` as a [`Closer`] of the project linked to `repository`: none for no such project, an actor
/// that is no user id, or one lacking [`WRITE`] there; an authz error is `Err`, never no right.
pub(crate) async fn writer(
    conn: &mut PgConnection,
    authz: &dyn AuthzQuery,
    repository: &str,
    actor: Option<&str>,
) -> Result<Option<Closer>, BusError> {
    let Some(actor) = actor.filter(|by| is_user_id(by)) else {
        return Ok(None);
    };
    let project: Option<String> = sqlx::query_scalar("SELECT id::text FROM tracker.projects WHERE repository = $1")
        .bind(repository)
        .fetch_optional(&mut *conn)
        .await
        .map_err(BusError::transport)?;
    let Some(project) = project else {
        return Ok(None);
    };
    let principal = Principal {
        kind: PrincipalKind::User,
        id: actor.to_string(),
    };
    // Any authz error, an undeclared kind included, is redelivered: never read as no right.
    let held = authz
        .actions(principal, AUTHZ_KIND.into(), Some(project.clone()))
        .await
        .map_err(BusError::transport)?;
    Ok(holds(&held, WRITE).then(|| Closer {
        actor: actor.to_string(),
        project,
    }))
}

/// A user id as accounts writes it: a uuid in text.
fn is_user_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A signature or merge request id of at most [`MAX_REF_BYTES`], as an intent's `source_ref` and a review link hold it; a
/// revision link's value is `<repository>:<signature>`, checked by [`is_revision_ref`].
pub(crate) fn usable(signature: &str) -> bool {
    !signature.is_empty() && signature.len() <= MAX_REF_BYTES
}

/// The item keys `text` closes, as project keys and numbers: a keyword of [`KEYWORDS`] in any case,
/// with no ASCII letter, digit, `-` or `_` before it, then whitespace and/or `:`, then one key or a comma list
/// of keys, each bounded as [`mentioned`] bounds it; the first [`MAX_MENTIONS`] distinct ones.
/// Negations are not read ("doesn't fix AB-1" closes AB-1).
pub(crate) fn closing(text: &str) -> (Vec<String>, Vec<i64>) {
    let bytes = text.as_bytes();
    let (mut keys, mut ns) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let mut i = 0;
    while i < bytes.len() && keys.len() < MAX_MENTIONS {
        if !bytes[i].is_ascii_alphabetic()
            || (i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'-' | b'_')))
        {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if !KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(&text[start..i])) {
            continue;
        }
        let mut at = skip(bytes, i, |c| c.is_ascii_whitespace() || c == b':');
        if at == i {
            continue;
        }
        while let Some(end) = key_at(bytes, at) {
            let Some((project, n)) = parse_key(&text[at..end]) else {
                break;
            };
            if seen.insert((project, n)) && keys.len() < MAX_MENTIONS {
                keys.push(project.to_string());
                ns.push(n);
            }
            i = end;
            let comma = skip(bytes, end, |c| c.is_ascii_whitespace());
            if comma >= bytes.len() || bytes[comma] != b',' {
                break;
            }
            at = skip(bytes, comma + 1, |c| c.is_ascii_whitespace());
        }
    }
    (keys, ns)
}

fn skip(bytes: &[u8], mut at: usize, what: impl Fn(u8) -> bool) -> usize {
    while at < bytes.len() && what(bytes[at]) {
        at += 1;
    }
    at
}

/// The end of the key shape (`[A-Z]+-[0-9]*`) starting at `at`, bounded by no ASCII letter or digit.
fn key_at(bytes: &[u8], at: usize) -> Option<usize> {
    let letters = skip(bytes, at, |c| c.is_ascii_uppercase());
    if letters == at || letters >= bytes.len() || bytes[letters] != b'-' {
        return None;
    }
    let end = skip(bytes, letters + 1, |c| c.is_ascii_digit());
    (end == bytes.len() || !bytes[end].is_ascii_alphanumeric()).then_some(end)
}

/// Records an intent per closing key of `revisions` naming an item of the project linked to
/// `repository`; with `closer`, applies every unapplied intent of those revisions' items in the closer's
/// project (one recorded earlier by another branch included) through [`apply_tx`]. Answers the intents
/// newly recorded.
pub(crate) async fn intents_tx(
    conn: &mut PgConnection,
    repository: &str,
    branch: &str,
    revisions: &[PushedRevision],
    closer: Option<&Closer>,
) -> Result<usize, sqlx::Error> {
    let (refs, keys, ns) = closing_refs(revisions);
    if refs.is_empty() {
        return Ok(0);
    }
    if !is_lore_id(branch) {
        tracing::warn!(
            repository,
            branch_len = branch.len(),
            "tracker: a push names no branch id; its closing intents are not recorded"
        );
        return Ok(0);
    }
    let recorded = record_tx(conn, repository, branch, &refs, &keys, &ns).await?;
    let Some(closer) = closer else {
        return Ok(recorded);
    };
    // Every unapplied intent of these revisions, not only the new ones: a revision a work branch
    // recorded first closes when it reaches the default branch by a push or a fast-forward.
    let apply: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.item_id::text, c.source_ref FROM tracker.close_intents c \
         WHERE c.project_id = $5::uuid AND c.applied_at IS NULL AND (c.item_id, c.source_ref) IN ( \
           SELECT i.id, m.ref FROM tracker.projects p \
           JOIN unnest($2::text[], $3::text[], $4::bigint[]) AS m(ref, key, n) ON m.key = p.key \
           JOIN tracker.items i ON i.project_id = p.id AND i.n = m.n \
           WHERE p.repository = $1 AND p.id = $5::uuid) \
         ORDER BY c.item_id, c.source_ref, c.branch FOR UPDATE OF c",
    )
    .bind(repository)
    .bind(&refs)
    .bind(&keys)
    .bind(&ns)
    .bind(&closer.project)
    .fetch_all(&mut *conn)
    .await?;
    apply_tx(conn, closer, &apply, "commit-close").await?;
    Ok(recorded)
}

/// `(refs, keys, numbers)`: each closing key of a usable revision, with its signature.
pub(crate) fn closing_refs(revisions: &[PushedRevision]) -> (Vec<String>, Vec<String>, Vec<i64>) {
    let (mut refs, mut keys, mut ns) = (Vec::new(), Vec::new(), Vec::new());
    for revision in revisions.iter().filter(|r| usable(&r.signature)) {
        let (named_keys, named_ns) = closing(&revision.message);
        refs.extend(std::iter::repeat_n(revision.signature.clone(), named_keys.len()));
        keys.extend(named_keys);
        ns.extend(named_ns);
    }
    (refs, keys, ns)
}

/// Inserts an intent on (`repository`, `branch`) per `(refs[i], keys[i], ns[i])` naming an item of the
/// project linked to `repository`; one already there is left. A new row takes the `applied_at` of
/// another branch's row of its `(item_id, source_ref)`, so an applied intent stays applied on every
/// branch. `branch` is a Lore id ([`is_lore_id`]).
/// Answers the intents newly recorded.
pub(crate) async fn record_tx(
    conn: &mut PgConnection,
    repository: &str,
    branch: &str,
    refs: &[String],
    keys: &[String],
    ns: &[i64],
) -> Result<usize, sqlx::Error> {
    if refs.is_empty() {
        return Ok(0);
    }
    let recorded = sqlx::query(
        "WITH p AS (SELECT id, key FROM tracker.projects WHERE repository = $1 FOR KEY SHARE) \
         INSERT INTO tracker.close_intents (item_id, project_id, repository, branch, source_ref, applied_at) \
         SELECT DISTINCT i.id, p.id, $1, $2, m.ref, \
           (SELECT max(x.applied_at) FROM tracker.close_intents x WHERE x.item_id = i.id AND x.source_ref = m.ref) \
         FROM p JOIN unnest($3::text[], $4::text[], $5::bigint[]) AS m(ref, key, n) ON m.key = p.key \
         JOIN tracker.items i ON i.project_id = p.id AND i.n = m.n \
         ON CONFLICT DO NOTHING",
    )
    .bind(repository)
    .bind(branch)
    .bind(refs)
    .bind(keys)
    .bind(ns)
    .execute(&mut *conn)
    .await?
    .rows_affected() as usize;
    Ok(recorded)
}

/// Applies `intents` (`(item_id, source_ref)` of rows the caller locked in `(item_id, source_ref, branch)`
/// order, every unapplied branch's row of each pair) once per pair as `closer` through
/// `tracker.close_item` with `reason`, and sets `applied_at` on every branch's row of the pair whatever
/// it answered.
pub(crate) async fn apply_tx(
    conn: &mut PgConnection,
    closer: &Closer,
    intents: &[(String, String)],
    reason: &str,
) -> Result<(), sqlx::Error> {
    let mut previous: Option<&(String, String)> = None;
    for intent in intents {
        if previous == Some(intent) {
            continue;
        }
        previous = Some(intent);
        let (item, source_ref) = intent;
        let status: String =
            sqlx::query_scalar("SELECT out_status FROM tracker.close_item($1::uuid, $2::uuid, $3::uuid, $4, $5)")
                .bind(item)
                .bind(&closer.project)
                .bind(&closer.actor)
                .bind(source_ref)
                .bind(reason)
                .fetch_one(&mut *conn)
                .await?;
        tracing::debug!(item = %item, status = %status, reason, "tracker: a closing intent applied");
        sqlx::query("UPDATE tracker.close_intents SET applied_at = now() WHERE item_id = $1::uuid AND source_ref = $2 AND applied_at IS NULL")
            .bind(item)
            .bind(source_ref)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// A Lore id as `close_intents` holds it: 32 lowercase hex.
pub(crate) fn is_lore_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A `lore-revision` link value: a Lore repository id, `:`, a revision signature in 64 lowercase hex
/// (97 bytes), as `links_lore_revision_check` admits it.
pub(crate) fn is_revision_ref(value: &str) -> bool {
    value.split_once(':').is_some_and(|(repository, signature)| {
        is_lore_id(repository)
            && signature.len() == 64
            && signature
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Links what `revisions` name in the project linked to `repository` as `<repository>:<signature>`;
/// answers the links it added. A revision whose value is not [`is_revision_ref`] is skipped.
pub(crate) async fn link_tx(
    conn: &mut PgConnection,
    repository: &str,
    revisions: &[PushedRevision],
    pushed_by: Option<&str>,
) -> Result<i32, sqlx::Error> {
    let (mut refs, mut keys, mut ns) = (Vec::new(), Vec::new(), Vec::new());
    for revision in revisions {
        if !usable(&revision.signature) {
            if !revision.signature.is_empty() {
                tracing::warn!(
                    repository,
                    signature_len = revision.signature.len(),
                    "tracker: a pushed signature over the link cap is not linked"
                );
            }
            continue;
        }
        let value = format!("{repository}:{}", revision.signature);
        if !is_revision_ref(&value) {
            tracing::warn!(
                repository,
                signature_len = revision.signature.len(),
                "tracker: a pushed revision with no 32-hex repository or 64-hex signature is not linked"
            );
            continue;
        }
        let (named_keys, named_ns) = mentioned(&revision.message, MAX_MENTIONS);
        refs.extend(std::iter::repeat_n(value, named_keys.len()));
        keys.extend(named_keys);
        ns.extend(named_ns);
    }
    ref_links_tx(
        conn,
        repository,
        OBJECT_LORE_REVISION,
        "commit",
        &refs,
        &keys,
        &ns,
        pushed_by,
    )
    .await
}

/// Writes a `tracker.commits` row (`commit_schema.rs`) per revision of `revisions` whose value is
/// [`is_revision_ref`], in the project linked to `repository` (none without one), its fields parsed by
/// [`trailers::parse`]; `task_item` is the item its `Task:` names in that project. Lock order: the
/// pusher (`tracker.lock_users`; a purged one is stored NULL), the project `FOR KEY SHARE`, the task
/// items `FOR KEY SHARE` in id order, then the rows. A row already there is left, unless it was written
/// with `metadata_read` false and this delivery read the metadata: then its declared fields are filled.
/// The revisions are inserted oldest first (the event lists them newest first), so a newer commit gets
/// a higher `seq`; a row already there keeps its own. Answers the rows written or filled.
pub(crate) async fn commits_tx(
    conn: &mut PgConnection,
    repository: &str,
    branch: &str,
    revisions: &[PushedRevision],
    pushed_by: Option<&str>,
) -> Result<u64, sqlx::Error> {
    let mut seen = HashSet::new();
    let mut revisions: Vec<&PushedRevision> = revisions
        .iter()
        .filter(|r| usable(&r.signature) && is_revision_ref(&format!("{repository}:{}", r.signature)))
        .filter(|r| seen.insert(r.signature.as_str()))
        .collect();
    revisions.reverse();
    if revisions.is_empty() {
        return Ok(0);
    }
    let mut pusher = pushed_by.filter(|by| is_user_id(by));
    if let Some(by) = pusher {
        let purged: Option<String> = sqlx::query_scalar("SELECT tracker.lock_users(ARRAY[$1::uuid])::text")
            .bind(by)
            .fetch_one(&mut *conn)
            .await?;
        if purged.is_some() {
            pusher = None;
        }
    }
    let project: Option<(String, String)> =
        sqlx::query_as("SELECT id::text, key FROM tracker.projects WHERE repository = $1 FOR KEY SHARE")
            .bind(repository)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((project, key)) = project else {
        return Ok(0);
    };
    let parsed: Vec<trailers::Provenance> = revisions.iter().map(|r| trailers::parse(&r.message)).collect();
    let in_project = |task: &str| parse_key(task).filter(|(k, _)| *k == key).map(|(_, n)| n);
    let ns: Vec<i64> = parsed
        .iter()
        .filter_map(|p| p.task.as_deref().and_then(in_project))
        .collect();
    let tasks: Vec<(String, i64)> = match ns.is_empty() {
        true => Vec::new(),
        false => {
            sqlx::query_as(
                "SELECT id::text, n FROM tracker.items WHERE project_id = $1::uuid AND n = ANY($2) ORDER BY id FOR KEY SHARE",
            )
            .bind(&project)
            .bind(&ns)
            .fetch_all(&mut *conn)
            .await?
        }
    };
    // Lore's committer and creator are client text; PostgreSQL text cannot hold a NUL.
    let declared = |value: &Option<String>| {
        value
            .as_deref()
            .map(|v| v.replace('\0', ""))
            .filter(|v| !v.is_empty())
            .map(|v| cut(&v, MAX_VALUE_BYTES))
    };
    let mut c = CommitColumns::default();
    for (revision, p) in revisions.iter().zip(&parsed) {
        let task_n = p.task.as_deref().and_then(in_project);
        let trailers = serde_json::to_string(&p.trailers).unwrap_or_else(|_| "[]".into());
        let trailers = match trailers.len() <= MAX_TRAILERS_JSON_BYTES {
            true => trailers,
            false => {
                tracing::warn!(
                    repository,
                    trailers_len = trailers.len(),
                    "tracker: a commit's trailer block over the cap is stored empty"
                );
                "[]".into()
            }
        };
        c.signature.push(revision.signature.clone());
        c.committed_by.push(declared(&revision.committed_by));
        c.created_by.push(declared(&revision.created_by));
        c.committed_at.push(
            revision
                .committed_at
                .filter(|at| (0..=MAX_COMMITTED_AT_MICROS).contains(at)),
        );
        c.subject.push(Some(p.subject.clone()).filter(|s| !s.is_empty()));
        c.model.push(p.model.clone());
        c.agent_type.push(p.agent_type.clone().filter(|v| !v.is_empty()));
        c.session.push(p.session.clone().filter(|v| !v.is_empty()));
        c.kind.push(p.kind.clone().filter(|v| !v.is_empty()));
        c.task_key.push(p.task.clone());
        c.task_item.push(
            task_n
                .and_then(|n| tasks.iter().find(|(_, m)| *m == n))
                .map(|(id, _)| id.clone()),
        );
        c.plan.push(p.plan.clone().filter(|v| !v.is_empty()));
        c.step.push(p.step.clone().filter(|v| !v.is_empty()));
        c.trailers.push(trailers);
        c.metadata_read.push(revision.metadata_read);
    }
    let branch = is_lore_id(branch).then_some(branch);
    let written = sqlx::query(
        "INSERT INTO tracker.commits (project_id, repository, signature, branch, pushed_by, committed_by, created_by, \
           committed_at, subject, model, agent_type, session, kind, task_key, task_item, plan, step, trailers, metadata_read) \
         SELECT $1::uuid, $2, m.signature, $3, $4::uuid, m.committed_by, m.created_by, \
           'epoch'::timestamptz + (m.at / 1000000) * interval '1 second' + (m.at % 1000000) * interval '1 microsecond', \
           m.subject, m.model, m.agent_type, m.session, m.kind, m.task_key, m.task_item::uuid, m.plan, m.step, \
           m.trailers::jsonb, m.metadata_read \
         FROM unnest($5::text[], $6::text[], $7::text[], $8::bigint[], $9::text[], $10::text[], $11::text[], $12::text[], \
                     $13::text[], $14::text[], $15::text[], $16::text[], $17::text[], $18::text[], $19::boolean[]) \
           WITH ORDINALITY AS m(signature, committed_by, created_by, at, subject, model, agent_type, session, kind, \
                task_key, task_item, plan, step, trailers, metadata_read, ord) \
         ORDER BY m.ord \
         ON CONFLICT (repository, signature) DO UPDATE SET committed_by = EXCLUDED.committed_by, \
           created_by = EXCLUDED.created_by, committed_at = EXCLUDED.committed_at, subject = EXCLUDED.subject, \
           model = EXCLUDED.model, agent_type = EXCLUDED.agent_type, session = EXCLUDED.session, kind = EXCLUDED.kind, \
           task_key = EXCLUDED.task_key, task_item = EXCLUDED.task_item, plan = EXCLUDED.plan, step = EXCLUDED.step, \
           trailers = EXCLUDED.trailers, metadata_read = true \
         WHERE NOT tracker.commits.metadata_read AND EXCLUDED.metadata_read AND tracker.commits.project_id = EXCLUDED.project_id",
    )
    .bind(&project)
    .bind(repository)
    .bind(branch)
    .bind(pusher)
    .bind(&c.signature)
    .bind(&c.committed_by)
    .bind(&c.created_by)
    .bind(&c.committed_at)
    .bind(&c.subject)
    .bind(&c.model)
    .bind(&c.agent_type)
    .bind(&c.session)
    .bind(&c.kind)
    .bind(&c.task_key)
    .bind(&c.task_item)
    .bind(&c.plan)
    .bind(&c.step)
    .bind(&c.trailers)
    .bind(&c.metadata_read)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(written)
}

/// The per-revision columns of a [`commits_tx`] insert, one array each.
#[derive(Default)]
struct CommitColumns {
    signature: Vec<String>,
    committed_by: Vec<Option<String>>,
    created_by: Vec<Option<String>>,
    committed_at: Vec<Option<i64>>,
    subject: Vec<Option<String>>,
    model: Vec<Option<String>>,
    agent_type: Vec<Option<String>>,
    session: Vec<Option<String>>,
    kind: Vec<Option<String>>,
    task_key: Vec<Option<String>>,
    task_item: Vec<Option<String>>,
    plan: Vec<Option<String>>,
    step: Vec<Option<String>>,
    trailers: Vec<String>,
    metadata_read: Vec<bool>,
}

/// `implemented-by` links from each item `(keys[i], ns[i])` of the project linked to `repository` to the
/// `to_kind` object `refs[i]`, with `source` (`tracker.add_ref_links`); answers the links it added.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ref_links_tx(
    conn: &mut PgConnection,
    repository: &str,
    to_kind: &str,
    source: &str,
    refs: &[String],
    keys: &[String],
    ns: &[i64],
    by: Option<&str>,
) -> Result<i32, sqlx::Error> {
    if refs.is_empty() {
        return Ok(0);
    }
    sqlx::query_scalar("SELECT tracker.add_ref_links($1, $2, $3, $4, $5, $6, $7)")
        .bind(repository)
        .bind(to_kind)
        .bind(source)
        .bind(refs)
        .bind(keys)
        .bind(ns)
        .bind(by)
        .fetch_one(conn)
        .await
}
