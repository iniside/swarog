use anyhow::{bail, Context, Result};
use sqlx::PgPool;

use crate::apikeys_admin_checks::{audit_mark, audit_since, fetch, open, patient, Opened};
use crate::characters_admin_checks::{attr, attr_values, cut, table, text, toast};
use crate::{pass_nonce, Ctx, Proof};

const PAGE: &str = "/admin/p/tracker/tracker-vocabulary";

struct Names {
    type_name: String,
    bad_type_name: String,
}

/// Exercises the `tracker` admin vocabulary page and actions through `gateway-svc` -> `admin-svc`
/// -> `tracker-svc` (`TRACKER_EDGE_ADDR`) in the split and in-process in `monolith_parity`.
pub(super) async fn assertions(
    _ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    let names = Names {
        type_name: format!("prooftype-{nonce}"),
        bad_type_name: format!("badtype-{nonce}"),
    };
    if let Err(e) = checks(pool, p, front, admin, tag, &names).await {
        p.check(
            &format!("[TA0{tag}] tracker admin pass completes"),
            false,
            format!("{e:#}"),
        );
    }
    cleanup(pool, &names, tag).await;
    Ok(())
}

async fn cleanup(pool: &PgPool, names: &Names, tag: &str) {
    let res = sqlx::query("DELETE FROM tracker.types WHERE name = ANY($1)")
        .bind(vec![names.type_name.clone(), names.bad_type_name.clone()])
        .execute(pool)
        .await;
    match res {
        Ok(done) => println!(
            "[splitproof] tracker admin pass{tag} cleanup: types {} removed",
            done.rows_affected()
        ),
        Err(e) => println!("[splitproof] tracker admin pass{tag} cleanup: types not removed: {e}"),
    }
}

async fn checks(
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
    names: &Names,
) -> Result<()> {
    // [TA1] page renders 200 and all three panels render seeded default rows.
    let (page_code, page) = fetch(admin, &format!("{front}{PAGE}")).await?;
    let page_hx = attr_values(&page, "hx-get");
    let slot_url = |panel: &str| {
        let prefix = format!("/admin/_panel/tracker/{panel}");
        page_hx.iter().find(|u| u.starts_with(&prefix)).cloned()
    };
    let types_url = slot_url("vocabulary-types");
    let flags_url = slot_url("vocabulary-flags");
    let priorities_url = slot_url("vocabulary-priorities");

    let (types_code, types_html) = match &types_url {
        Some(u) => fetch(admin, &format!("{front}{u}")).await?,
        None => (0, String::new()),
    };
    let (flags_code, flags_html) = match &flags_url {
        Some(u) => fetch(admin, &format!("{front}{u}")).await?,
        None => (0, String::new()),
    };
    let (priorities_code, priorities_html) = match &priorities_url {
        Some(u) => fetch(admin, &format!("{front}{u}")).await?,
        None => (0, String::new()),
    };

    let has_rows = |html: &str, expected: &[&str]| {
        let (_, rows) = table(html);
        expected.iter().all(|want| {
            rows.iter()
                .any(|(_, cells)| cells.first().is_some_and(|c| text(c) == *want))
        })
    };
    let types_ok = types_code == 200
        && attr(&types_html, "data-state") == "ok"
        && has_rows(&types_html, &["feature", "bug", "task"]);
    let flags_ok = flags_code == 200
        && attr(&flags_html, "data-state") == "ok"
        && has_rows(&flags_html, &["security", "unconfirmed"]);
    let priorities_ok = priorities_code == 200
        && attr(&priorities_html, "data-state") == "ok"
        && has_rows(&priorities_html, &["now", "next", "later"]);

    p.check(
        &format!("[TA1{tag}] {PAGE} returns 200 and all three vocabulary panels render seeded default rows"),
        page_code == 200 && types_ok && flags_ok && priorities_ok,
        format!(
            "page={page_code} types=({types_code}, {:?}, ok={types_ok}) flags=({flags_code}, {:?}, ok={flags_ok}) \
             priorities=({priorities_code}, {:?}, ok={priorities_ok}) page_body={}",
            attr(&types_html, "data-state"),
            attr(&flags_html, "data-state"),
            attr(&priorities_html, "data-state"),
            cut(&page),
        ),
    );

    // [TA2] POST /admin/_action/tracker/vocabulary.add.type with bad _csrf -> 403 and no row inserted.
    let bad_form = [
        ("_csrf", "bad-csrf-token"),
        ("_return", PAGE),
        ("name", names.bad_type_name.as_str()),
        ("description", "should not persist"),
        ("position", "999"),
    ];
    let bad_res = patient(|| {
        admin
            .post(format!("{front}/admin/_action/tracker/vocabulary.add.type"))
            .form(&bad_form)
    })
    .await?;
    let bad_code = bad_res.status().as_u16();
    let bad_body = text(&bad_res.text().await.unwrap_or_default());
    let bad_count: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.types WHERE name = $1")
        .bind(&names.bad_type_name)
        .fetch_one(pool)
        .await
        .context("count bad-csrf tracker.types row")?;
    p.check(
        &format!(
            "[TA2{tag}] POST /admin/_action/tracker/vocabulary.add.type with bad _csrf -> 403 and inserts nothing"
        ),
        bad_code == 403 && bad_body.contains("invalid csrf token") && bad_count == 0,
        format!("status={bad_code} count={bad_count} body={}", cut(&bad_body)),
    );

    // [TA3] valid add, archive, and delete of a nonce-unique type + audit_since + clean DB.
    let Some(types_url) = types_url else {
        p.check(
            &format!("[TA3{tag}] vocabulary.add.type -> archive -> delete lifecycle and admin.action audit"),
            false,
            format!("no vocabulary-types panel url on {PAGE}"),
        );
        return Ok(());
    };
    let Some(add_url) = attr_values(&types_html, "hx-get")
        .into_iter()
        .find(|u| u.starts_with("/admin/_action/tracker/vocabulary.add.type"))
    else {
        bail!(
            "no tracker/vocabulary.add.type opener on vocabulary-types panel: {}",
            cut(&types_html)
        );
    };

    let mark = audit_mark(pool).await?;
    let add_opened = open(admin, front, &add_url).await?;
    let add_fields = [
        ("name", names.type_name.as_str()),
        ("description", "splitproof temporary type"),
        ("position", "999"),
    ];
    let added = post(admin, front, "vocabulary.add.type", &add_opened, &add_fields).await?;
    let added_row: Option<(String, i16, bool, i32)> =
        sqlx::query_as("SELECT description, position, archived, version FROM tracker.types WHERE name = $1")
            .bind(&names.type_name)
            .fetch_optional(pool)
            .await
            .context("read added tracker.types row")?;

    let (_, after_add_html) = fetch(admin, &format!("{front}{types_url}")).await?;
    let archive_url = row_action_url(&after_add_html, "vocabulary.archive.type", &names.type_name)
        .with_context(|| format!("no vocabulary.archive.type action for {} in panel", names.type_name))?;
    let archive_opened = open(admin, front, &archive_url).await?;
    let archived = post(admin, front, "vocabulary.archive.type", &archive_opened, &[]).await?;
    let archived_flag: Option<bool> = sqlx::query_scalar("SELECT archived FROM tracker.types WHERE name = $1")
        .bind(&names.type_name)
        .fetch_optional(pool)
        .await
        .context("read archived tracker.types row")?;

    let (_, after_archive_html) = fetch(admin, &format!("{front}{types_url}")).await?;
    let delete_url = row_action_url(&after_archive_html, "vocabulary.delete.type", &names.type_name)
        .with_context(|| format!("no vocabulary.delete.type action for {} in panel", names.type_name))?;
    let delete_opened = open(admin, front, &delete_url).await?;
    let deleted = post(admin, front, "vocabulary.delete.type", &delete_opened, &[]).await?;
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.types WHERE name = $1")
        .bind(&names.type_name)
        .fetch_one(pool)
        .await
        .context("verify deleted tracker.types row")?;

    let recorded = audit_since(
        pool,
        mark,
        &[
            "tracker.vocabulary.add.type",
            "tracker.vocabulary.archive.type",
            "tracker.vocabulary.delete.type",
        ],
    )
    .await?;
    let outcomes: Vec<(&str, &str)> = recorded
        .iter()
        .map(|(a, d)| (a.as_str(), d.split(':').next().unwrap_or_default()))
        .collect();
    let audit_ok = outcomes
        == [
            ("tracker.vocabulary.add.type", "ok"),
            ("tracker.vocabulary.archive.type", "ok"),
            ("tracker.vocabulary.delete.type", "ok"),
        ];

    p.check(
        &format!("[TA3{tag}] vocabulary.add.type -> archive -> delete lifecycle, DB state, and admin.action audit"),
        added == (303, format!("Added type {}", names.type_name))
            && added_row == Some(("splitproof temporary type".to_string(), 999, false, 1))
            && archived == (303, format!("Archived {}", names.type_name))
            && archived_flag == Some(true)
            && deleted == (303, format!("Deleted {}", names.type_name))
            && remaining == 0
            && audit_ok,
        format!(
            "added={added:?} row={added_row:?} archived={archived:?} archived_flag={archived_flag:?} \
             deleted={deleted:?} remaining={remaining} recorded={recorded:?}"
        ),
    );
    Ok(())
}

fn row_action_url(panel_html: &str, action: &str, item_name: &str) -> Option<String> {
    let prefix = format!("/admin/_action/tracker/{action}?");
    let raw_item = format!("item={item_name}@");
    let encoded_item = format!("item={item_name}%40");
    attr_values(panel_html, "hx-get")
        .into_iter()
        .find(|u| u.starts_with(&prefix) && (u.contains(&raw_item) || u.contains(&encoded_item)))
}

async fn post(
    admin: &reqwest::Client,
    front: &str,
    action: &str,
    o: &Opened,
    fields: &[(&str, &str)],
) -> Result<(u16, String)> {
    let mut form = vec![
        ("_csrf", o.csrf.as_str()),
        ("_form", o.form_id.as_str()),
        ("_return", PAGE),
    ];
    form.extend_from_slice(fields);
    let r = patient(|| {
        admin
            .post(format!("{front}/admin/_action/tracker/{action}"))
            .form(&form)
    })
    .await?;
    let status = r.status().as_u16();
    let location = r
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let posted = r.text().await.unwrap_or_default();
    let Some(location) = location else {
        return Ok((status, text(&posted)));
    };
    let (_, landed) = fetch(admin, &format!("{front}{location}")).await?;
    Ok((status, toast(&landed)))
}
