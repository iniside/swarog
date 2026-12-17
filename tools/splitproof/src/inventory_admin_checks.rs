use anyhow::{bail, Context, Result};
use sqlx::PgPool;

use crate::characters_admin_checks::{attr, attr_values, cut, get, table, text};
use crate::{count_of, create_character, friends_call, pass_nonce, poll_count, register_capture, Ctx, Proof};

/// The item the pass grants the user directly through the dev grant route.
const USER_ITEM: &str = "coin";
const USER_QTY: i64 = 3;

/// One drawn holding row: (item, type, qty, owner) as the operator reads them.
type Drawn = (String, String, String, String);

/// The inventory provider's Inventory tab on the user entity page, drawn by the portal that
/// `admin` holds a session on, over a user holding one item directly and its character one
/// through its `character.created` starter grant. In the split the portal is admin-svc, which
/// reaches inventory only through its `inventory` peer and labels the character owner through
/// its `characters` peer; the character row exists only once `character.created` crossed from
/// characters-svc to inventory-svc and filled `inventory.character_owners`; and the Owner select
/// narrows the rows only when the tab's params survive the internal edge to inventory-svc's
/// panel query.
///
/// Break runs (each a full splitproof run, then reverted):
/// - admin-svc without its `inventory` peer (`cmd/admin-svc/src/lib.rs`): IV1-IV4 red in the
///   split, the monolith green (2026-11-22, a2510cf3).
/// - `#[serde(skip)]` on `PanelQuery::params`: IV2 and IV3 red in the split, the monolith green
///   (2026-11-22, a2510cf3).
/// - admin-svc without its `characters` peer: IV1 and IV2 red in the split (the character
///   row's owner cell draws the character id, not its name), IV3 and IV4 green, the monolith
///   green (2026-11-22, step 16e).
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    if let Err(e) = checks(ctx, pool, p, front, admin, tag).await {
        p.check(
            &format!("[IV0{tag}] inventory admin pass completes"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    let (pid, token) = register_capture(ctx, front, &format!("iv-{nonce}@test.local"), "IvA").await?;
    let name = format!("IvChar-{nonce}");
    let cid = create_character(ctx, front, &token, &name)
        .await
        .context("create the character")?;
    let (code, body) = friends_call(
        ctx,
        front,
        &token,
        reqwest::Method::POST,
        "/inventory/me/grant",
        Some(serde_json::json!({ "item_id": USER_ITEM, "qty": USER_QTY })),
    )
    .await?;
    if !(200..300).contains(&code) {
        bail!("fixture: grant {USER_ITEM} -> {code} {body}");
    }
    // character.created is durable and consumed by inventory: wait for both of its effects (the
    // owner record the tab's query joins and the starter holding) before reading the panel.
    let owner_rec = poll_count(
        pool,
        "SELECT count(*) FROM inventory.character_owners WHERE character_id::text = $1",
        &cid,
        1,
    )
    .await;
    let starter = poll_count(
        pool,
        "SELECT count(*) FROM inventory.holdings WHERE owner_type = 'character' AND owner_id::text = $1",
        &cid,
        1,
    )
    .await;
    if !(owner_rec && starter) {
        bail!("fixture: character.created not applied by inventory for {cid}: owner_record={owner_rec} starter_holding={starter}");
    }
    let mine = count_of(
        pool,
        "SELECT count(*) FROM inventory.holdings WHERE owner_type = 'user' AND owner_id::text = $1",
        &pid,
    )
    .await;
    if mine != 1 {
        bail!("fixture: user {pid} holds {mine} items directly, expected 1");
    }
    // The rows as the DB holds them, drawn by name; the starter item is asserted by owner only,
    // since [C2] can retarget it. Each read takes every row of its owner and `only` bails unless
    // there is exactly one, so a second holding cannot pass for the one the tab must draw.
    let item_of = |sql: &'static str, id: String| async move {
        sqlx::query_as::<_, (String, String, i64)>(sql)
            .bind(id)
            .fetch_all(pool)
            .await
    };
    let user_rows = item_of(
        "SELECT i.name, i.kind, h.quantity::bigint FROM inventory.holdings h JOIN inventory.items i ON i.id = h.item_id \
          WHERE h.owner_type = 'user' AND h.owner_id::text = $1",
        pid.clone(),
    )
    .await
    .context("read the user holding")?;
    let character_rows = item_of(
        "SELECT i.name, i.kind, h.quantity::bigint FROM inventory.holdings h JOIN inventory.items i ON i.id = h.item_id \
          WHERE h.owner_type = 'character' AND h.owner_id::text = $1",
        cid.clone(),
    )
    .await
    .context("read the character holding")?;
    let (p_name, p_kind, p_qty) = only(user_rows, "user holding")?;
    let (c_name, c_kind, c_qty) = only(character_rows, "character holding")?;
    if p_qty != USER_QTY {
        bail!("fixture: user holding qty {p_qty}, expected {USER_QTY}");
    }
    // The owner cell of a character's holding draws the character's name: characters' EntityLabel
    // for the character id inventory answered.
    let user_row: Drawn = (p_name, p_kind, p_qty.to_string(), "user".to_string());
    let char_row: Drawn = (c_name, c_kind, c_qty.to_string(), name.clone());

    // [IV1] the entity page slots the Inventory tab panel and its count; the unfiltered panel
    // draws the character row (key order: owner type 'character' before 'user') and the
    // user row.
    let entity = format!("entity=user%3A{pid}");
    let want = |c: &str| format!("/admin/_panel/inventory/{c}?{entity}");
    let (page_code, page) = get(admin, &format!("{front}/admin/e/user/{pid}?tab=inventory")).await?;
    let hx = attr_values(&page, "hx-get");
    let (slot, count_slot) = (
        hx.iter().any(|u| *u == want("inventory")),
        hx.iter().any(|u| *u == want("tab.count")),
    );
    let (all_code, all, all_head, all_rows) = panel(admin, &format!("{front}{}", want("inventory"))).await?;
    p.check(&format!("[IV1{tag}] Inventory tab draws the user's own row and its character's starter row, owner cell labelled"),
        page_code == 200 && slot && count_slot && all_code == 200 && attr(&all, "data-state") == "ok"
            && all_head == ["Item", "Type", "Qty", "Owner", "Source", "Acquired", ""]
            && all_rows == [char_row.clone(), user_row.clone()]
            && text(&all).contains(&meta(2, &pid)),
        format!("page={page_code} slot={slot} count_slot={count_slot} status={all_code} state={:?} headers={all_head:?} rows={all_rows:?} want={:?} body={}",
            attr(&all, "data-state"), [&char_row, &user_row], cut(&all)));

    // [IV2] owner=character narrows to the character's row, and the meta counts the filtered set.
    let (ch_code, ch, _, ch_rows) = panel(admin, &format!("{front}{}&owner=character", want("inventory"))).await?;
    p.check(
        &format!("[IV2{tag}] owner=character narrows the tab to the character's row, meta total 1"),
        ch_code == 200
            && attr(&ch, "data-state") == "ok"
            && ch_rows == [char_row.clone()]
            && text(&ch).contains(&meta(1, &pid)),
        format!(
            "status={ch_code} state={:?} rows={ch_rows:?} body={}",
            attr(&ch, "data-state"),
            cut(&ch)
        ),
    );

    // [IV3] owner=user narrows to the user's own row.
    let (pl_code, pl, _, pl_rows) = panel(admin, &format!("{front}{}&owner=user", want("inventory"))).await?;
    p.check(
        &format!("[IV3{tag}] owner=user narrows the tab to the user's own row, meta total 1"),
        pl_code == 200
            && attr(&pl, "data-state") == "ok"
            && pl_rows == [user_row.clone()]
            && text(&pl).contains(&meta(1, &pid)),
        format!(
            "status={pl_code} state={:?} rows={pl_rows:?} body={}",
            attr(&pl, "data-state"),
            cut(&pl)
        ),
    );

    // [IV4] the unfiltered tab count counts both holdings.
    let (count_code, count) = get(admin, &format!("{front}{}", want("tab.count"))).await?;
    p.check(
        &format!("[IV4{tag}] Inventory tab count is 2 (user and character holdings)"),
        count_code == 200 && attr(&count, "data-state") == "ok" && count.contains(r#"<span class="count">2</span>"#),
        format!("status={count_code} body={:?}", cut(&count)),
    );
    Ok(())
}

/// The one row of `rows`; any other count fails the fixture.
pub(super) fn only<T>(rows: Vec<T>, what: &str) -> Result<T> {
    let n = rows.len();
    let mut rows = rows.into_iter();
    match (rows.next(), rows.next()) {
        (Some(row), None) => Ok(row),
        _ => bail!("fixture: {n} {what} rows, expected exactly 1"),
    }
}

/// The panel meta the tab draws over `n` holdings of user `pid`.
fn meta(n: u64, pid: &str) -> String {
    format!("{n} {} · owner user:{pid}", if n == 1 { "item" } else { "items" })
}

/// GET one Inventory tab panel: (status, body, header labels, rows as drawn text).
async fn panel(admin: &reqwest::Client, url: &str) -> Result<(u16, String, Vec<String>, Vec<Drawn>)> {
    let (code, body) = get(admin, url).await?;
    let (headers, rows) = table(&body);
    let rows = rows
        .iter()
        .map(|(_, c)| {
            let cell = |i: usize| c.get(i).map(|x| text(x)).unwrap_or_default();
            (cell(0), cell(1), cell(2), cell(3))
        })
        .collect();
    Ok((code, body, headers, rows))
}
