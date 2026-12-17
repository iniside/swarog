//! `[AZA1]`-`[AZA8]` (tag `m` in the monolith): the authz admin page (`modules/authz/src/admin.rs`)
//! drawn and posted through the portal that `admin` holds a session on.
//!
//! In the split the portal is admin-svc: the kinds page, the kind's header and its four tabs,
//! every prepared modal and every invoke are served by authz-svc and reach admin-svc only through
//! its `authz` peer, and each user cell carries only the user's id, which admin-svc's label
//! pass resolves to the handle through its `accounts` peer (accounts-svc). Every write is read
//! back from the `authz` tables, which only authz-svc writes, and from the `admin.action` rows the
//! portal appends per invoke attempt. The kind is declared over authz-svc's internal edge
//! (`authz.declareKind`, as `[AZ1e]`); the monolith hosts no internal edge, so its pass seeds the
//! same declaration by SQL (`authz_checks::seed_purge`'s shape) and proves the page with no
//! transport in between.
//!
//! Break runs (2026-11-28, a full splitproof run each, then reverted; observed):
//! - admin-svc without its `authz` peer (`cmd/admin-svc/src/lib.rs`): AZA1-AZA8 red (the page,
//!   the kinds panel and the entity page 404, no tab offers its tool, no `admin.action` row), every
//!   AZA*m green; 8 new reds, nothing else changed.
//! - `AuthzAdmin::edit_role` answering a stale revision as the plain error instead of
//!   `stale(..)`'s `Conflict{current_revision}`: AZA3 and AZA3m red (still a 409, but the modal no
//!   longer names "now revision 2"), the rest green; 2 new reds. AZA8 stays green there: it reads
//!   only the `conflict` outcome, which the plain error also records.

use std::net::SocketAddr;

use anyhow::{anyhow, bail, Context as _, Result};
use authzapi::{CREATOR_ROLE, MAX_NAME_BYTES, MAX_RESOURCE_BYTES};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::apikeys_admin_checks::{fetch, patient};
use crate::characters_admin_checks::{attr, attr_values, cut, table, text};
use crate::wallet_ledger_checks::user_cell_ok;
use crate::{envelope_status, extract_form_fields, friends_user, pass_nonce, Ctx, FriendUser, Proof};

/// The owner the pass declares its kind under.
const OWNER: &str = "splitproof";

/// The authz page (`MODULE` and `PAGE` in `modules/authz/src/admin.rs`) and its kinds panel.
const PAGE: &str = "/admin/p/authz/authz";
const KINDS_PANEL: &str = "/admin/_panel/authz/kinds";

/// The kind's tab contributions.
const HEADER: &str = "authzkind.header";
const ROLES: &str = "authzkind.roles";
const GLOBAL: &str = "authzkind.global";
const GRANTS: &str = "authzkind.grants";
const EFFECTIVE: &str = "authzkind.effective";

/// The pass's kind, its one role and its long resource. The role is `MAX_NAME_BYTES` long and
/// the resource `MAX_RESOURCE_BYTES`, so the grant row's item (`<role> <user id> <resource>`)
/// is the longest one authz draws, well over the 256 bytes the portal forwarded before
/// `controlplane::MAX_ITEM_BYTES`.
struct Pass<'a> {
    front: &'a str,
    admin: &'a reqwest::Client,
    kind: String,
    role: String,
    resource: String,
    tag: &'a str,
}

impl Pass<'_> {
    fn entity_url(&self) -> String {
        format!("/admin/e/authzkind/{}", self.kind)
    }

    /// A tab panel's URL as the entity page slots it, with `extra` query pairs appended.
    fn panel(&self, contribution: &str, extra: &[(&str, &str)]) -> String {
        let mut url = format!("/admin/_panel/authz/{contribution}?entity=authzkind%3A{}", self.kind);
        for (k, v) in extra {
            url.push_str(&format!("&{}={}", encode(k), encode(v)));
        }
        url
    }

    async fn get(&self, url: &str) -> Result<(u16, String)> {
        fetch(self.admin, &format!("{}{url}", self.front)).await
    }
}

/// Runs the pass, then deletes every row of its kind whether or not it completed.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    edge: Option<SocketAddr>,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    let pass = Pass {
        front,
        admin,
        kind: format!("splitproof-azp-{nonce}"),
        role: padded(&format!("azp-{nonce}-"), 'r', MAX_NAME_BYTES),
        resource: padded(&format!("res-{nonce}-"), 'z', MAX_RESOURCE_BYTES),
        tag,
    };
    if let Err(e) = checks(ctx, pool, p, &pass, edge, &nonce).await {
        p.check(
            &format!("[AZA0{tag}] authz admin pass completes"),
            false,
            format!("{e:#}"),
        );
    }
    drop_kind(pool, &pass.kind).await;
    Ok(())
}

async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    s: &Pass<'_>,
    edge: Option<SocketAddr>,
    nonce: &str,
) -> Result<()> {
    let tag = s.tag;
    let a = friends_user(
        ctx,
        s.front,
        &format!("azp-a-{nonce}@test.local"),
        &format!("AzpA{nonce}"),
    )
    .await?;
    let b = friends_user(
        ctx,
        s.front,
        &format!("azp-b-{nonce}@test.local"),
        &format!("AzpB{nonce}"),
    )
    .await?;
    let declared_by = declare(ctx, pool, edge, &s.kind).await?;

    // [AZA1] the nav page slots the kinds panel, whose row for the pass's kind links to its
    // entity page and shows its owner, catalog size and creator role; the entity page draws the
    // four tabs and slots the header and the Roles tab, and the header names the kind and owner.
    let (page_code, page) = s.get(PAGE).await?;
    let kinds_slot = attr_values(&page, "hx-get").iter().any(|u| u == KINDS_PANEL);
    let (kinds_code, kinds) = s.get(KINDS_PANEL).await?;
    let entity_url = s.entity_url();
    let kind_cells: Option<Vec<String>> = table(&kinds)
        .1
        .into_iter()
        .find(|(href, _)| *href == entity_url)
        .map(|(_, cells)| cells.iter().map(|c| text(c)).collect());
    let want_cells = [s.kind.as_str(), OWNER, "2", CREATOR_ROLE];
    let row_ok = kind_cells
        .as_ref()
        .is_some_and(|c| c.len() == 5 && c[..4] == want_cells);
    let (ent_code, ent) = s.get(&entity_url).await?;
    let hrefs = attr_values(&ent, "data-href");
    let tabs_ok = ["roles", "global", "grants", "effective"]
        .iter()
        .all(|t| hrefs.contains(&format!("{entity_url}?tab={t}")));
    let ent_hx = attr_values(&ent, "hx-get");
    let slots_ok = ent_hx.contains(&s.panel(HEADER, &[])) && ent_hx.contains(&s.panel(ROLES, &[]));
    let (head_code, head) = s.get(&s.panel(HEADER, &[])).await?;
    let head_text = text(&head);
    p.check(
        &format!("[AZA1{tag}] {PAGE} slots the kinds panel; the kind's row links to its entity page, which draws the four tabs and its header"),
        page_code == 200
            && kinds_slot
            && kinds_code == 200
            && attr(&kinds, "data-state") == "ok"
            && row_ok
            && ent_code == 200
            && tabs_ok
            && slots_ok
            && head_code == 200
            && attr(&head, "data-state") == "ok"
            && head_text.contains(&s.kind)
            && head_text.contains(OWNER),
        format!(
            "declared_by={declared_by} page={page_code} kinds_slot={kinds_slot} kinds={kinds_code} kinds_state={:?} \
             row={kind_cells:?} entity={ent_code} tabs={tabs_ok} slots={slots_ok} header={head_code} header_state={:?} \
             header_text={:?} kinds_body={}",
            attr(&kinds, "data-state"),
            attr(&head, "data-state"),
            cut(&head_text),
            cut(&kinds)
        ),
    );

    let mark = audit_mark(pool).await?;

    // [AZA2] the Roles tab's tool opens the role form over the kind's catalog; posted with one
    // action it answers the 303 PRG with "Role created" and writes the role with exactly it.
    let aza2 = async {
        let (_, roles) = s.get(&s.panel(ROLES, &[])).await?;
        let Some(url) = action_url(&roles, "role.create", None) else {
            bail!("no authz/role.create tool on the Roles tab: {}", cut(&roles));
        };
        let form = open(s, &url).await?;
        let values = attr_values(&form.html, "value");
        let offered = ["read", "write"].iter().all(|a| values.iter().any(|v| v == a));
        let created = post(
            s,
            "role.create",
            &form,
            "roles",
            &[("name", &s.role), ("actions", "read")],
        )
        .await?;
        let row = role_row(pool, &s.kind, &s.role).await?;
        let ok =
            offered && created == (303, "Role created".to_string()) && row.as_ref().is_some_and(|r| r.0 == ["read"]);
        let detail = format!("offered={offered} post={created:?} row={row:?}");
        anyhow::Ok((ok, row.map(|r| r.1), detail))
    }
    .await;
    let (aza2_ok, rev0, aza2_detail) = aza2.unwrap_or_else(|e| (false, None, format!("{e:#}")));
    p.check(
        &format!("[AZA2{tag}] role.create through the Roles tab -> 303 'Role created', authz.roles row with exactly the picked action"),
        aza2_ok,
        aza2_detail,
    );

    // [AZA3] two Edit forms opened on the role at one revision: the first one posted saves (the
    // row moves one revision), the second one posted afterwards is the 409 that names the row's
    // new revision (`STALE_REVISION` re-read as `Conflict{current_revision}`), and the row keeps
    // what the first one saved.
    let aza3 = async {
        let Some(rev0) = rev0 else { bail!("no role row from AZA2") };
        let (_, roles) = s.get(&s.panel(ROLES, &[])).await?;
        let Some(url) = action_url(&roles, "role.edit", Some(&format!("item={}", s.role))) else {
            bail!("no authz/role.edit on the role's row: {}", cut(&roles));
        };
        let stale = open(s, &url).await?;
        let fresh = open(s, &url).await?;
        let saved = post(s, "role.edit", &fresh, "roles", &[("actions", "read"), ("actions", "write")]).await?;
        let after_save = role_row(pool, &s.kind, &s.role).await?;
        let refused = post(s, "role.edit", &stale, "roles", &[("actions", "read")]).await?;
        let after_refused = role_row(pool, &s.kind, &s.role).await?;
        let want = Some((vec!["read".to_string(), "write".to_string()], rev0 + 1));
        let ok = saved == (303, "Role saved".to_string())
            && after_save == want
            && refused.0 == 409
            && refused.1.contains(&format!("now revision {}", rev0 + 1))
            && after_refused == want;
        anyhow::Ok((
            ok,
            format!(
                "rev0={rev0} saved={saved:?} after_save={after_save:?} refused=({}, {:?}) after_refused={after_refused:?}",
                refused.0,
                cut(&refused.1)
            ),
        ))
    }
    .await;
    let (aza3_ok, aza3_detail) = aza3.unwrap_or_else(|e| (false, format!("{e:#}")));
    p.check(
        &format!("[AZA3{tag}] role.edit posted from a form opened before another save -> 409 naming the new revision, the row as the other save left it"),
        aza3_ok,
        aza3_detail,
    );

    // [AZA4] the Global tab's tool sets a global role by the user's handle; the tab then draws
    // the row with the user cell labelled with that handle, and the Effective tab, filtered by
    // the same handle, names the role as the user's global role.
    let aza4 = async {
        let (_, global) = s.get(&s.panel(GLOBAL, &[])).await?;
        let Some(url) = action_url(&global, "global.set", None) else {
            bail!("no authz/global.set tool on the Global tab: {}", cut(&global));
        };
        let form = open(s, &url).await?;
        let set = post(s, "global.set", &form, "global", &[("user", &a.handle), ("role", &s.role)]).await?;
        let row: Option<String> = sqlx::query_scalar(
            "SELECT role FROM authz.global_roles \
              WHERE kind = $1 AND principal_kind = 'user' AND principal_id = $2::uuid::text",
        )
        .bind(&s.kind)
        .bind(&a.user_id)
        .fetch_optional(pool)
        .await
        .context("read the global role row")?;
        let (drawn_code, drawn) = s.get(&s.panel(GLOBAL, &[])).await?;
        let rows = table(&drawn).1;
        let labelled = rows.len() == 1 && rows[0].1.first().is_some_and(|c| user_cell_ok(c, &a.user_id, &a.handle));
        let (eff_code, eff) = s.get(&s.panel(EFFECTIVE, &[("user", &a.handle)])).await?;
        let eff_text = text(&eff);
        let ok = set == (303, "Global role set".to_string())
            && row.as_deref() == Some(s.role.as_str())
            && drawn_code == 200
            && labelled
            && eff_code == 200
            && attr(&eff, "data-state") == "ok"
            && eff_text.contains(&format!("Global role: {}", s.role));
        anyhow::Ok((
            ok,
            format!(
                "post={set:?} row={row:?} global={drawn_code} labelled={labelled} cells={:?} want={} {} effective={eff_code} \
                 effective_state={:?} effective_text={:?}",
                rows.iter().map(|r| r.1.iter().map(|c| text(c)).collect::<Vec<_>>()).collect::<Vec<_>>(),
                a.handle,
                a.user_id,
                attr(&eff, "data-state"),
                cut(&eff_text)
            ),
        ))
    }
    .await;
    let (aza4_ok, aza4_detail) = aza4.unwrap_or_else(|e| (false, format!("{e:#}")));
    p.check(
        &format!("[AZA4{tag}] global.set by handle -> 303, authz.global_roles row; the Global row's user cell labelled with the handle, Effective names the role"),
        aza4_ok,
        aza4_detail,
    );

    // [AZA5] the Grants tab's tool grants the role on a MAX_RESOURCE_BYTES resource by handle;
    // the tab then draws the grant with the user cell labelled with that handle.
    let aza5 = async {
        let (_, grants) = s.get(&s.panel(GRANTS, &[])).await?;
        let Some(url) = action_url(&grants, "grant.set", None) else {
            bail!("no authz/grant.set tool on the Grants tab: {}", cut(&grants));
        };
        let form = open(s, &url).await?;
        let fields = [
            ("resource", s.resource.as_str()),
            ("user", &b.handle),
            ("role", &s.role),
        ];
        let granted = post(s, "grant.set", &form, "grants", &fields).await?;
        let rows = grant_rows(pool, &s.kind, &s.resource, &b).await?;
        let (drawn_code, drawn) = s.get(&s.panel(GRANTS, &[])).await?;
        let drawn_rows = table(&drawn).1;
        let labelled = drawn_rows.len() == 1
            && drawn_rows[0].1.first().is_some_and(|c| text(c) == s.resource)
            && drawn_rows[0]
                .1
                .get(1)
                .is_some_and(|c| user_cell_ok(c, &b.user_id, &b.handle));
        let ok =
            granted == (303, "Role granted".to_string()) && rows == [s.role.clone()] && drawn_code == 200 && labelled;
        anyhow::Ok((
            ok,
            format!(
                "post={granted:?} rows={rows:?} grants={drawn_code} labelled={labelled} cells={:?} want={} {}",
                drawn_rows
                    .iter()
                    .map(|r| r.1.iter().map(|c| cut(&text(c))).collect::<Vec<_>>())
                    .collect::<Vec<_>>(),
                b.handle,
                b.user_id
            ),
        ))
    }
    .await;
    let (aza5_ok, aza5_detail) = aza5.unwrap_or_else(|e| (false, format!("{e:#}")));
    p.check(
        &format!("[AZA5{tag}] grant.set by handle on a {MAX_RESOURCE_BYTES}-byte resource -> 303, authz.grants row; the Grants row's user cell labelled with the handle"),
        aza5_ok,
        aza5_detail,
    );

    // [AZA6] that grant's row Revoke is bound to an item over 256 bytes (the portal's item cap
    // before `controlplane::MAX_ITEM_BYTES`); its confirm opens and, posted, answers "Grant
    // revoked" and deletes the row.
    let aza6 = async {
        let (_, grants) = s.get(&s.panel(GRANTS, &[])).await?;
        let Some(url) = action_url(&grants, "grant.revoke", Some(&s.resource)) else {
            bail!("no authz/grant.revoke on the long grant's row: {}", cut(&grants));
        };
        let item = query_value(&url, "item").unwrap_or_default();
        let long = item.len() > 256
            && item.starts_with(&format!("{} ", s.role))
            && item.ends_with(&format!(" {}", s.resource));
        let form = open(s, &url).await?;
        let revoked = post(s, "grant.revoke", &form, "grants", &[]).await?;
        let rows = grant_rows(pool, &s.kind, &s.resource, &b).await?;
        let ok = long && revoked == (303, "Grant revoked".to_string()) && rows.is_empty();
        anyhow::Ok((
            ok,
            format!("item_len={} long={long} post={revoked:?} rows={rows:?}", item.len()),
        ))
    }
    .await;
    let (aza6_ok, aza6_detail) = aza6.unwrap_or_else(|e| (false, format!("{e:#}")));
    p.check(
        &format!("[AZA6{tag}] grant.revoke on the {MAX_RESOURCE_BYTES}-byte resource's row (item over 256 bytes) -> 303 'Grant revoked', row deleted"),
        aza6_ok,
        aza6_detail,
    );

    // [AZA7] the Grants and Effective tabs filtered by a handle no user has keep the user
    // filter drawn as an input holding that handle, and say so in the panel's note.
    let ghost = format!("AzpNobody{}#4242", &nonce[..8]);
    let mut seen = Vec::new();
    let mut aza7_ok = true;
    for contribution in [GRANTS, EFFECTIVE] {
        let (code, html) = s.get(&s.panel(contribution, &[("user", &ghost)])).await?;
        let input = extract_form_fields(&html)
            .iter()
            .any(|(k, v)| k == "user" && *v == ghost);
        let note = text(&html).contains(&format!("No user has the handle {ghost}."));
        aza7_ok &= code == 200 && attr(&html, "data-state") != "error" && input && note;
        seen.push(format!(
            "{contribution}: code={code} state={:?} input={input} note={note} text={:?}",
            attr(&html, "data-state"),
            cut(&text(&html))
        ));
    }
    p.check(
        &format!("[AZA7{tag}] Grants and Effective filtered by an unknown handle draw the user input with it and the 'No user has the handle' note"),
        aza7_ok,
        seen.join(" | "),
    );

    // [AZA8] the portal recorded one admin.action per invoke attempt on the kind, each with its
    // outcome (the detail up to its first ':'): the refused edit as a conflict, the rest ok.
    let recorded = audit_since(pool, mark, &format!("authzkind:{}", s.kind)).await?;
    let mut outcomes: Vec<(String, String)> = recorded
        .iter()
        .map(|(action, detail)| (action.clone(), detail.split(':').next().unwrap_or_default().to_string()))
        .collect();
    outcomes.sort();
    let want = [
        ("authz.global.set", "ok"),
        ("authz.grant.revoke", "ok"),
        ("authz.grant.set", "ok"),
        ("authz.role.create", "ok"),
        ("authz.role.edit", "conflict"),
        ("authz.role.edit", "ok"),
    ];
    p.check(
        &format!("[AZA8{tag}] admin.action records each authz invoke's outcome: the stale role.edit a conflict, the other five ok"),
        outcomes.len() == want.len() && outcomes.iter().zip(want).all(|((a, o), (wa, wo))| a == wa && o == wo),
        format!("mark={mark} recorded={recorded:?}"),
    );
    Ok(())
}

/// Declares the pass's kind with the catalog `read`, `write`: over authz-svc's internal edge
/// in the split, by SQL in the monolith (the rows a first declaration writes, as
/// `authz_checks::seed_purge` writes them). Answers which way it went.
async fn declare(ctx: &Ctx, pool: &PgPool, edge: Option<SocketAddr>, kind: &str) -> Result<&'static str> {
    let Some(addr) = edge else {
        let mut tx = pool.begin().await?;
        // The kind's creator-role key is DEFERRABLE INITIALLY DEFERRED, as in the first declaration.
        sqlx::query("INSERT INTO authz.kinds (kind, owner, actions, creator_role) VALUES ($1, $2, '{read,write}', $3)")
            .bind(kind)
            .bind(OWNER)
            .bind(CREATOR_ROLE)
            .execute(&mut *tx)
            .await
            .context("seed the kind")?;
        sqlx::query("INSERT INTO authz.roles (kind, name, actions, full_catalog) VALUES ($1, $2, '{}', true)")
            .bind(kind)
            .bind(CREATOR_ROLE)
            .execute(&mut *tx)
            .await
            .context("seed the creator role")?;
        tx.commit().await?;
        return Ok("sql");
    };
    let ca = edge::DevCA::load(
        ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
        ctx.ca_key.to_str().context("CA key path not UTF-8")?,
    )
    .map_err(|e| anyhow!("load dev CA: {e}"))?;
    let client = edge::Client::dial(addr, &ca)
        .await
        .map_err(|e| anyhow!("dial authz-svc edge: {e}"))?;
    let req = json!({"kind": kind, "owner": OWNER, "actions": ["read", "write"]});
    let raw = client.call_raw("authz.declareKind", req.to_string().as_bytes()).await;
    client.close();
    let raw = raw.map_err(|e| anyhow!("authz.declareKind over authz-svc's edge: {e}"))?;
    let v: Value = serde_json::from_slice(&raw).context("authz.declareKind: the answer is not JSON")?;
    if envelope_status(&v) != Some("Ok") {
        bail!("authz.declareKind over authz-svc's edge answered {v}");
    }
    Ok("edge")
}

/// Deletes every row of `kind`; authz itself never deletes a kind.
async fn drop_kind(pool: &PgPool, kind: &str) {
    for table in ["grants", "global_roles", "dropped_resources", "kinds", "roles"] {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM authz.{table} WHERE kind = $1"
        )))
        .bind(kind)
        .execute(pool)
        .await;
    }
}

/// `prefix` padded with `fill` to exactly `len` bytes.
fn padded(prefix: &str, fill: char, len: usize) -> String {
    let mut s = prefix.to_string();
    while s.len() < len {
        s.push(fill);
    }
    s
}

/// Percent-encodes everything outside RFC 3986's unreserved set, as the portal's URLs do.
fn encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The percent-decoded value of `key` in `url`'s query, none when absent or undecodable.
fn query_value(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    let raw = query
        .split('&')
        .find_map(|pair| pair.strip_prefix(&format!("{key}=")))?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The `hx-get` of `authz/{action}` in `html` bound to the kind (`entity=`), and containing
/// `needle` when given.
fn action_url(html: &str, action: &str, needle: Option<&str>) -> Option<String> {
    let want = format!("/admin/_action/authz/{action}?");
    attr_values(html, "hx-get")
        .into_iter()
        .find(|u| u.starts_with(&want) && u.contains("entity=authzkind%3A") && needle.is_none_or(|n| u.contains(n)))
}

/// One opened modal: its html, and the csrf and instance id it posts.
struct Opened {
    html: String,
    csrf: String,
    form_id: String,
}

/// GET a modal as the browser opens it and read its `_csrf` and `_form`.
async fn open(s: &Pass<'_>, url: &str) -> Result<Opened> {
    let (code, html) = s.get(url).await?;
    let fields = extract_form_fields(&html);
    let pick = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let (csrf, form_id) = (pick("_csrf"), pick("_form"));
    if code != 200 || csrf.is_empty() || form_id.is_empty() {
        bail!(
            "open {url}: status {code} csrf={} form={}: {}",
            !csrf.is_empty(),
            !form_id.is_empty(),
            cut(&text(&html))
        );
    }
    Ok(Opened { html, csrf, form_id })
}

/// POST the instance `o` to `authz/{action}` with `fields`, as the browser posts it from the
/// kind's `tab` (its `_return`), then follow the PRG's `Location` and read the flash toast.
/// Answers (status, toast text); without a `Location` the text is the answer's own.
async fn post(s: &Pass<'_>, action: &str, o: &Opened, tab: &str, fields: &[(&str, &str)]) -> Result<(u16, String)> {
    let back = format!("{}?tab={tab}", s.entity_url());
    let mut form = vec![
        ("_csrf", o.csrf.as_str()),
        ("_form", o.form_id.as_str()),
        ("_return", back.as_str()),
    ];
    form.extend_from_slice(fields);
    let r = patient(|| {
        s.admin
            .post(format!("{}/admin/_action/authz/{action}", s.front))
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
    let (_, landed) = s.get(&location).await?;
    Ok((status, toast(&landed)))
}

/// The flash toast's text (`<div data-toast …>`), empty when the page draws none.
fn toast(html: &str) -> String {
    let Some(at) = html.find("<div data-toast") else {
        return String::new();
    };
    let rest = &html[at..];
    let end = rest.find("</div>").unwrap_or(rest.len());
    text(&rest[..end])
}

/// The role's (actions, revision), none when absent.
async fn role_row(pool: &PgPool, kind: &str, name: &str) -> Result<Option<(Vec<String>, i64)>> {
    sqlx::query_as("SELECT actions, revision::bigint FROM authz.roles WHERE kind = $1 AND name = $2")
        .bind(kind)
        .bind(name)
        .fetch_optional(pool)
        .await
        .context("read the role row")
}

/// The roles `user` holds on `resource` of `kind`.
async fn grant_rows(pool: &PgPool, kind: &str, resource: &str, user: &FriendUser) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT role FROM authz.grants \
          WHERE kind = $1 AND resource = $2 AND principal_kind = 'user' AND principal_id = $3::uuid::text",
    )
    .bind(kind)
    .bind(resource)
    .bind(&user.user_id)
    .fetch_all(pool)
    .await
    .context("read the grant rows")
}

/// The newest event's `tie_breaker` (an identity, so every event appended later is above it).
async fn audit_mark(pool: &PgPool) -> Result<i64> {
    sqlx::query_scalar("SELECT coalesce(max(tie_breaker), 0) FROM asyncevents.events")
        .fetch_one(pool)
        .await
        .context("mark the event plane before the authz posts")
}

/// proofadmin's `admin.action` rows on `target` appended after `mark`: (action, detail).
async fn audit_since(pool: &PgPool, mark: i64, target: &str) -> Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT payload->>'action', payload->>'detail' FROM asyncevents.events \
          WHERE topic = 'admin.action' AND payload->>'actor' = 'proofadmin' AND tie_breaker > $1 \
            AND payload->>'target' = $2 \
          ORDER BY tie_breaker",
    )
    .bind(mark)
    .bind(target)
    .fetch_all(pool)
    .await
    .context("read the authz admin.action rows")
}
