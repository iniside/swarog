//! [SF1]-[SF8]: the shop's public catalogue on the split fleet, read through gateway-svc with the
//! key a storefront page ships to every browser and, save for the refusals, with no bearer.
//!
//! The pass has its own fake ERP products, so its price cut moves no total of [SHOP*]: a family of
//! two variants (oak, which has a picture, and walnut) and a board on its own, all in one category.
//! erp-svc feeds them to store-svc over the edge. It runs before [SHOP*], which stops erp-svc, and
//! ends only once no sync or media pass holds its claim: a claim of a killed erp-svc blocks the next
//! pass for ten minutes.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::shop_checks::{admin_jar, call_as, poll_count, sync_now, WAIT};
use crate::{pass_nonce, Ctx, Proof};

/// The key of the storefront page (`apikeys`' dev seed); its role is the limit.
pub(super) const STOREFRONT_KEY: &str = "dev-key-storefront";

/// What the storefront key may call; [SF3] expects a 403 for every other operation.
const STOREFRONT_OPS: [&str; 44] = [
    "store.listProducts",
    "store.getProduct",
    "store.listFamilies",
    "store.getFamily",
    "store.familyCards",
    "store.listDeliveryMethods",
    "store.checkProducts",
    "store.quoteCart",
    "store.listPaymentProviders",
    "store.startCheckout",
    "store.beginPayment",
    "store.myOrders",
    "store.getMyOrder",
    "store.cancelOrder",
    "accounts.me",
    "accounts.customerProfile",
    "accounts.updateCustomerProfile",
    "accounts.listSessions",
    "accounts.revokeSession",
    "accounts.beginDelete",
    "accounts.deleteAccount",
    "shipping.myAddresses",
    "shipping.addAddress",
    "shipping.updateAddress",
    "shipping.deleteAddress",
    "shipping.setAddress",
    "shipping.searchLockers",
    "shipping.getMyShipment",
    "shipping.myReturns",
    "shipping.askReturn",
    "shipping.withdrawReturn",
    "shipping.chooseOnProblem",
    "opinions.listReviews",
    "opinions.myReview",
    "opinions.saveReview",
    "opinions.deleteReview",
    "wishes.myList",
    "wishes.addWish",
    "wishes.removeWish",
    "wishes.importWishes",
    "wishes.myAlerts",
    "wishes.askAlert",
    "wishes.stopAlert",
    "wishes.stopAlertsByLink",
];

const CURRENCY: &str = "EUR";
const OAK_PRICE: i64 = 5_000;
/// Oak's price after [SF8]'s cut.
const OAK_CUT: i64 = 4_000;
const WALNUT_PRICE: i64 = 7_000;
const BOARD_PRICE: i64 = 3_000;
const OAK_LEVEL: i64 = 5;
const WALNUT_LEVEL: i64 = 2;
const BOARD_LEVEL: i64 = 3;

/// A PNG of one pixel.
const PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// What the pass seeded in the fake ERP, with the storefront ids once synced.
struct Catalogue {
    g: String,
    admin: reqwest::Client,
    nonce: String,
    oak_ref: String,
    walnut_ref: String,
    board_ref: String,
    category: String,
    picture: Vec<u8>,
}

/// The product ids, and the family's.
struct Ids {
    oak: String,
    walnut: String,
    board: String,
    family: String,
}

/// Runs the pass; a fault is ONE failing [SFX]. Whatever happened, it waits for erp-svc to be idle.
pub(super) async fn run(ctx: &Ctx, pool: &PgPool, p: &mut Proof) {
    println!("\n[splitproof] === [SF] the public catalogue through gateway-svc with the storefront key ===");
    let outcome = checks(ctx, pool, p).await;
    let idle = erp_idle(pool).await;
    if let Err(e) = outcome.and(idle) {
        p.check(
            "[SFX] the storefront catalogue pass ran to completion",
            false,
            format!("{e:#}"),
        );
    }
}

async fn checks(ctx: &Ctx, pool: &PgPool, p: &mut Proof) -> Result<()> {
    let cat = seed(ctx, pool).await?;
    sync_now(&cat.admin, &cat.g).await?;
    let (oak, walnut, board) = public_reads(ctx, &cat, p).await?;
    key_required(ctx, &cat, &oak, p).await?;
    key_policy(ctx, &cat, p).await?;
    let family = family_of_two(ctx, &cat, &oak, &walnut, p).await?;
    let ids = Ids {
        oak,
        walnut,
        board,
        family,
    };
    picture(ctx, &cat, &ids, p).await?;
    filtered(ctx, &cat, &ids, p).await?;
    searched(ctx, &cat, &ids, p).await?;
    price_cut(ctx, pool, &cat, &ids, p).await
}

async fn erp_idle(pool: &PgPool) -> Result<()> {
    let busy = poll_count(
        pool,
        "SELECT count(*) FROM erp.sync_state WHERE source LIKE $1 AND (due OR lease_until > now())",
        "erp%",
        0,
    )
    .await?;
    if busy != 0 {
        bail!("{busy} of erp-svc's sync and media passes still due or claimed after {WAIT:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The fake ERP's rows
// ---------------------------------------------------------------------------------------------

fn words(pl: &str, en: &str) -> Value {
    json!({ "pl": pl, "en": en })
}

/// Seeds the three products in one transaction, so a scheduled sync never meets a variant without
/// its group. The picture's key is not its hash: the hash the shop serves it under is the store's own.
async fn seed(ctx: &Ctx, pool: &PgPool) -> Result<Catalogue> {
    let g = format!("http://127.0.0.1:{}", ctx.http_port("gateway-svc"));
    let admin = admin_jar(&g).await?;
    let nonce = pass_nonce("sf");
    let cat = Catalogue {
        g,
        admin,
        oak_ref: format!("sf-oak-{nonce}"),
        walnut_ref: format!("sf-walnut-{nonce}"),
        board_ref: format!("sf-board-{nonce}"),
        category: format!("sf-kitchen-{nonce}"),
        picture: STANDARD.decode(PNG_BASE64).context("decode the picture")?,
        nonce,
    };
    let category = json!({ "reference": cat.category, "name": words("Kuchnia", "Kitchen") });
    let variant = |value: &str, pl: &str, en: &str| {
        json!({
            "group": { "reference": format!("sf-family-{}", cat.nonce), "name": format!("Nóż {}", cat.nonce) },
            "axes": [{
                "axis": "wood", "value": value,
                "axis_label": words("Drewno", "Wood"), "value_label": words(pl, en),
            }],
            "category": category,
            "vat_rate_bp": 2300,
        })
    };
    let rows = [
        (
            &cat.oak_ref,
            "Nóż dąb",
            OAK_PRICE,
            OAK_LEVEL,
            variant("oak", "Dąb", "Oak"),
        ),
        (
            &cat.walnut_ref,
            "Nóż orzech",
            WALNUT_PRICE,
            WALNUT_LEVEL,
            variant("walnut", "Orzech", "Walnut"),
        ),
        (
            &cat.board_ref,
            "Deska",
            BOARD_PRICE,
            BOARD_LEVEL,
            json!({ "category": category }),
        ),
    ];
    let mut tx = pool.begin().await?;
    for (external_ref, title, price, level, details) in rows {
        sqlx::query(
            "WITH p AS ( \
               INSERT INTO erp.fake_products (external_ref, title, price, currency, active, level) \
               VALUES ($1, $2, $3, $4, true, $5) \
             ) \
             INSERT INTO erp.fake_product_details (external_ref, details) VALUES ($1, $6::jsonb)",
        )
        .bind(external_ref)
        .bind(format!("{title} {}", cat.nonce))
        .bind(price)
        .bind(CURRENCY)
        .bind(level)
        .bind(details.to_string())
        .execute(&mut *tx)
        .await
        .with_context(|| format!("seed the fake ERP's {external_ref}"))?;
    }
    sqlx::query(
        "WITH f AS (INSERT INTO erp.fake_media_files (key, data) VALUES ($1, $2)) \
         INSERT INTO erp.fake_product_media (external_ref, position, key, alt_pl, alt_en) \
         VALUES ($3, 0, $1, 'Nóż z dębu', 'Oak knife')",
    )
    .bind(format!("sf-picture-{}", cat.nonce))
    .bind(&cat.picture)
    .bind(&cat.oak_ref)
    .execute(&mut *tx)
    .await
    .context("seed the fake ERP's picture")?;
    tx.commit().await?;
    Ok(cat)
}

// ---------------------------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------------------------

fn str_at<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

fn int_at(v: &Value, pointer: &str) -> Option<i64> {
    v.pointer(pointer).and_then(Value::as_i64)
}

fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The entry of `list` whose text at `pointer` is `want`; `Null` when there is none.
fn entry<'a>(list: &'a [Value], pointer: &str, want: &str) -> &'a Value {
    list.iter().find(|v| str_at(v, pointer) == want).unwrap_or(&Value::Null)
}

/// A read as the page makes it: the storefront key, no bearer.
async fn read(ctx: &Ctx, method: Method, url: &str, body: Option<&Value>) -> Result<(u16, Value)> {
    call_as(ctx, Some(STOREFRONT_KEY), method, url, None, body).await
}

async fn family_view(ctx: &Ctx, cat: &Catalogue, id: &str) -> Result<(u16, Value)> {
    read(ctx, Method::GET, &format!("{}/store/families/{id}", cat.g), None).await
}

/// Every item of the listing at `path`, all its pages.
async fn all_pages(ctx: &Ctx, cat: &Catalogue, path: &str) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    let mut cursor = String::new();
    loop {
        let body = json!({ "cursor": cursor, "limit": 100 });
        let (code, page) = read(ctx, Method::POST, &format!("{}{path}", cat.g), Some(&body)).await?;
        if code != 200 {
            bail!("{path} answered {code}: {page}");
        }
        found.extend_from_slice(items(&page, "items"));
        cursor = str_at(&page, "/next_cursor").to_string();
        if cursor.is_empty() {
            return Ok(found);
        }
    }
}

/// One listing with the extra request fields of `ask`, which is expected to fit one page.
async fn listing(ctx: &Ctx, cat: &Catalogue, ask: Value) -> Result<(u16, Value)> {
    let mut body = json!({ "cursor": "", "limit": 100 });
    if let (Some(body), Value::Object(ask)) = (body.as_object_mut(), ask) {
        body.extend(ask);
    }
    read(
        ctx,
        Method::POST,
        &format!("{}/store/families/list", cat.g),
        Some(&body),
    )
    .await
}

fn ids_of(page: &Value) -> BTreeSet<&str> {
    items(page, "items").iter().map(|card| str_at(card, "/id")).collect()
}

// ---------------------------------------------------------------------------------------------
// [SF1]-[SF3] the public reads and the key
// ---------------------------------------------------------------------------------------------

/// [SF1] Answers the product ids of oak, walnut and the board.
async fn public_reads(ctx: &Ctx, cat: &Catalogue, p: &mut Proof) -> Result<(String, String, String)> {
    let wanted = [
        (&cat.oak_ref, OAK_LEVEL),
        (&cat.walnut_ref, WALNUT_LEVEL),
        (&cat.board_ref, BOARD_LEVEL),
    ];
    let deadline = Instant::now() + WAIT;
    let [oak, walnut, board] = loop {
        let list = all_pages(ctx, cat, "/store/products/list").await?;
        let found = wanted.map(|(external_ref, _)| entry(&list, "/product/external_ref", external_ref).clone());
        // The level follows the product in a call of its own.
        let stocked = found
            .iter()
            .zip(wanted)
            .all(|(v, (_, level))| int_at(v, "/stock/available") == Some(level));
        if stocked || Instant::now() >= deadline {
            break found;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let id = |v: &Value| str_at(v, "/product/id").to_string();
    let (code, single) = read(
        ctx,
        Method::GET,
        &format!("{}/store/products/{}", cat.g, id(&oak)),
        None,
    )
    .await?;
    p.check(
        "[SF1] the storefront key without a bearer lists an ERP product with its price and stock, and reads the same one by id",
        str_at(&oak, "/product/title") == format!("Nóż dąb {}", cat.nonce)
            && str_at(&oak, "/product/source") == "erp"
            && int_at(&oak, "/offer/price") == Some(OAK_PRICE)
            && str_at(&oak, "/offer/currency") == CURRENCY
            && int_at(&oak, "/stock/available") == Some(OAK_LEVEL)
            && code == 200
            && single == oak,
        format!("listed={oak} by id={code} {single}"),
    );
    if [&oak, &walnut, &board].iter().any(|v| id(v).is_empty()) {
        bail!("the seeded products never showed in the storefront");
    }
    Ok((id(&oak), id(&walnut), id(&board)))
}

/// [SF2] the same two reads without a key, and with one apikeys-svc does not know.
async fn key_required(ctx: &Ctx, cat: &Catalogue, oak: &str, p: &mut Proof) -> Result<()> {
    let page = json!({ "cursor": "", "limit": 1 });
    let unknown = format!("no-such-key-{}", cat.nonce);
    let mut seen = Vec::new();
    for (key, said) in [(None, "missing api key"), (Some(unknown.as_str()), "invalid api key")] {
        for (method, path, body) in [
            (Method::POST, "/store/products/list".to_string(), Some(&page)),
            (Method::GET, format!("/store/products/{oak}"), None),
        ] {
            let (code, answer) = call_as(ctx, key, method, &format!("{}{path}", cat.g), None, body).await?;
            seen.push((code == 401 && answer == said, code, answer));
        }
    }
    p.check(
        "[SF2] the public reads answer 401 without an API key and with an unknown one",
        seen.iter().all(|(ok, ..)| *ok),
        format!("{seen:?}"),
    );
    Ok(())
}

/// An operation's path with every wildcard filled in.
fn filled(path: &str) -> String {
    path.split('/')
        .map(|part| if part.starts_with('{') { "x" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

/// [SF3] every operation the gateway serves, called with the storefront key and no bearer. The key
/// is judged before the bearer and the body, so nothing runs behind a refusal; a customer's own
/// operation gets past the key and stops at the missing bearer.
async fn key_policy(ctx: &Ctx, cat: &Catalogue, p: &mut Proof) -> Result<()> {
    let mut wrong = Vec::new();
    let mut refused = 0;
    for op in opscatalog::OPERATIONS {
        let method = Method::from_bytes(op.verb.as_bytes()).with_context(|| format!("verb of {}", op.method))?;
        let (code, answer) = read(ctx, method, &format!("{}{}", cat.g, filled(op.path)), None).await?;
        let ok = if !STOREFRONT_OPS.contains(&op.method) {
            refused += 1;
            code == 403 && answer == "api key policy forbids this operation"
        } else if op.auth == "user" {
            code == 401 && answer == "unauthorized"
        } else {
            !matches!(code, 401 | 403)
        };
        if !ok {
            wrong.push(format!("{} -> {code} {answer}", op.method));
        }
    }
    let unserved: Vec<&str> = STOREFRONT_OPS
        .into_iter()
        .filter(|m| !opscatalog::OPERATIONS.iter().any(|op| op.method == *m))
        .collect();
    p.check(
        "[SF3] the storefront key is refused with 403 on every operation but the public reads and the customer's own ones",
        wrong.is_empty() && unserved.is_empty() && refused > 0,
        format!("refused={refused} wrong={wrong:?} unserved={unserved:?}"),
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// [SF4] the family
// ---------------------------------------------------------------------------------------------

/// [SF4] Answers the family's id.
async fn family_of_two(ctx: &Ctx, cat: &Catalogue, oak: &str, walnut: &str, p: &mut Proof) -> Result<String> {
    let (code, view) = family_view(ctx, cat, oak).await?;
    let id = str_at(&view, "/id").to_string();
    let (by_id_code, by_id) = family_view(ctx, cat, &id).await?;
    let variants = items(&view, "variants");
    let is = |product: &str, wood: &str, label: &str, price: i64, level: i64| {
        let v = entry(variants, "/product/product/id", product);
        items(v, "axes").len() == 1
            && str_at(v, "/axes/0/axis") == "wood"
            && str_at(v, "/axes/0/value") == wood
            && str_at(v, "/axes/0/value_label/en") == label
            && int_at(v, "/product/offer/price") == Some(price)
            && int_at(v, "/product/stock/available") == Some(level)
            && int_at(v, "/vat_rate_bp") == Some(2300)
    };
    let cards = all_pages(ctx, cat, "/store/families/list").await?;
    let card = entry(&cards, "/id", &id);
    let on_card: BTreeSet<&str> = items(card, "variants")
        .iter()
        .map(|v| str_at(v, "/product_id"))
        .collect();
    p.check(
        "[SF4] a fake ERP family of two variants reads by a variant's id, by its own and as one card, each variant with its axis, price and stock",
        code == 200
            && !id.is_empty()
            && id != oak
            && str_at(&view, "/name") == format!("Nóż {}", cat.nonce)
            && str_at(&view, "/category/name/en") == "Kitchen"
            && variants.len() == 2
            && is(oak, "oak", "Oak", OAK_PRICE, OAK_LEVEL)
            && is(walnut, "walnut", "Walnut", WALNUT_PRICE, WALNUT_LEVEL)
            && by_id_code == 200
            && items(&by_id, "variants").len() == 2
            && str_at(card, "/category/reference") == cat.category
            && on_card == BTreeSet::from([oak, walnut]),
        format!("by variant={code} {view}; by id={by_id_code}; card={card}"),
    );
    if id.is_empty() {
        bail!("the family was not read, so nothing can be asked about it");
    }
    Ok(id)
}

// ---------------------------------------------------------------------------------------------
// [SF5] the picture
// ---------------------------------------------------------------------------------------------

/// [SF5] erp-svc uploads the picture in a pass after the catalogue's, so the list is polled. The
/// page's `<img>` sends no API key, and neither does this.
async fn picture(ctx: &Ctx, cat: &Catalogue, ids: &Ids, p: &mut Proof) -> Result<()> {
    let digest = Sha256::digest(&cat.picture);
    let sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let want = format!("/store/media/{sha256}");
    let deadline = Instant::now() + WAIT;
    let media = loop {
        let (_, view) = family_view(ctx, cat, &ids.family).await?;
        let variant = entry(items(&view, "variants"), "/product/product/id", &ids.oak);
        let media = items(variant, "media").to_vec();
        if !media.is_empty() || Instant::now() >= deadline {
            break media;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let first = media.first().unwrap_or(&Value::Null);
    let cards = all_pages(ctx, cat, "/store/families/list").await?;
    let card_path = str_at(entry(&cards, "/id", &ids.family), "/image/path").to_string();
    let (code, content_type, bytes) = download(ctx, &format!("{}{want}", cat.g)).await?;
    p.check(
        "[SF5] a fake ERP picture is on the variant and the card, and gateway-svc serves its very bytes as image/png without a key",
        media.len() == 1
            && str_at(first, "/path") == want
            && str_at(first, "/kind") == "image"
            && str_at(first, "/alt/en") == "Oak knife"
            && card_path == want
            && code == 200
            && content_type == "image/png"
            && bytes == cat.picture,
        format!(
            "media={media:?} card={card_path:?} want={want:?} GET={code} type={content_type:?} bytes={} of {}",
            bytes.len(),
            cat.picture.len()
        ),
    );
    Ok(())
}

/// GETs a file, past a 429 of the gateway and a 503 of the store's own limit on files in flight.
/// Answers (status, content type, bytes).
async fn download(ctx: &Ctx, url: &str) -> Result<(u16, String, Vec<u8>)> {
    let deadline = Instant::now() + WAIT;
    loop {
        let resp = ctx.http.get(url).send().await.with_context(|| format!("GET {url}"))?;
        let code = resp.status().as_u16();
        if !(code == 429 || code >= 500) || Instant::now() >= deadline {
            let content_type = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            let bytes = resp.bytes().await.with_context(|| format!("the body of {url}"))?;
            return Ok((code, content_type, bytes.to_vec()));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// [SF6]-[SF7] the filter and the search
// ---------------------------------------------------------------------------------------------

/// [SF6] the category alone holds the family and the board, so only the wood can leave the board out.
async fn filtered(ctx: &Ctx, cat: &Catalogue, ids: &Ids, p: &mut Proof) -> Result<()> {
    let categories = json!([{ "source": "erp", "reference": cat.category }]);
    let (whole_code, whole) = listing(ctx, cat, json!({ "filter": { "categories": categories } })).await?;
    let (code, page) = listing(
        ctx,
        cat,
        json!({
            "filter": {
                "categories": categories,
                "currency": CURRENCY,
                "price_max": WALNUT_PRICE,
                "in_stock": true,
                "axes": [{ "axis": "wood", "values": ["walnut"] }],
            },
            "sort": "price_asc",
            "facets": true,
        }),
    )
    .await?;
    let card = entry(items(&page, "items"), "/id", &ids.family);
    let left_out = |product: &str| {
        entry(items(card, "variants"), "/product_id", product)
            .get("filtered_out")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let woods: BTreeSet<&str> = items(entry(items(&page["facets"], "axes"), "/axis", "wood"), "values")
        .iter()
        .filter(|v| int_at(v, "/families") == Some(1))
        .map(|v| str_at(v, "/value"))
        .collect();
    p.check(
        "[SF6] a filter by category, price, stock and wood lists the one family that fits, marks its other variant and counts the facets",
        whole_code == 200
            && ids_of(&whole) == BTreeSet::from([ids.family.as_str(), ids.board.as_str()])
            && code == 200
            && ids_of(&page) == BTreeSet::from([ids.family.as_str()])
            && items(card, "variants").len() == 2
            && left_out(&ids.oak)
            && !left_out(&ids.walnut)
            && int_at(&page, "/facets/total") == Some(1)
            && woods == BTreeSet::from(["oak", "walnut"]),
        format!("category alone={whole_code} {:?}; filtered={code} {page}", ids_of(&whole)),
    );
    Ok(())
}

/// [SF7] the nonce is a word of both names and no word of the board, its category included, starts
/// with "noz", so only that folded word can leave it out.
async fn searched(ctx: &Ctx, cat: &Catalogue, ids: &Ids, p: &mut Proof) -> Result<()> {
    let (both_code, both) = listing(ctx, cat, json!({ "query": cat.nonce })).await?;
    let (code, page) = listing(ctx, cat, json!({ "query": format!("noz {}", cat.nonce) })).await?;
    p.check(
        "[SF7] a text query without Polish letters finds the family by its name and leaves out the product that lacks the word",
        both_code == 200
            && ids_of(&both) == BTreeSet::from([ids.family.as_str(), ids.board.as_str()])
            && code == 200
            && ids_of(&page) == BTreeSet::from([ids.family.as_str()])
            && str_at(&page, "/items/0/name") == format!("Nóż {}", cat.nonce),
        format!("nonce={both_code} {:?}; noz={code} {page}", ids_of(&both)),
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// [SF8] the reduction
// ---------------------------------------------------------------------------------------------

/// [SF8] the store saw oak created, so a lower price has a proven lowest one before it.
async fn price_cut(ctx: &Ctx, pool: &PgPool, cat: &Catalogue, ids: &Ids, p: &mut Proof) -> Result<()> {
    let product_url = format!("{}/store/products/{}", cat.g, ids.oak);
    let (_, before) = read(ctx, Method::GET, &product_url, None).await?;
    let cut = sqlx::query("UPDATE erp.fake_products SET price = $2 WHERE external_ref = $1")
        .bind(&cat.oak_ref)
        .bind(OAK_CUT)
        .execute(pool)
        .await
        .context("cut oak's price in the fake ERP")?
        .rows_affected();
    sync_now(&cat.admin, &cat.g).await?;
    let deadline = Instant::now() + WAIT;
    let after = loop {
        let (_, view) = read(ctx, Method::GET, &product_url, None).await?;
        if int_at(&view, "/offer/price") == Some(OAK_CUT) || Instant::now() >= deadline {
            break view;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let (_, family) = family_view(ctx, cat, &ids.family).await?;
    let in_family = |id: &str| entry(items(&family, "variants"), "/product/product/id", id).clone();
    let (oak, walnut) = (in_family(&ids.oak), in_family(&ids.walnut));
    let cards = all_pages(ctx, cat, "/store/families/list").await?;
    let card = entry(&cards, "/id", &ids.family);
    let on_card = entry(items(card, "variants"), "/product_id", &ids.oak);
    let reduction = &after["reduction"];
    p.check(
        "[SF8] a price cut in the fake ERP reads as a reduction from the lowest earlier price on the product, its family and its card, and on no other variant",
        cut == 1
            && int_at(&before, "/offer/price") == Some(OAK_PRICE)
            && before["reduction"].is_null()
            && int_at(&after, "/offer/price") == Some(OAK_CUT)
            && int_at(reduction, "/lowest_price") == Some(OAK_PRICE)
            && !str_at(reduction, "/starts_at").is_empty()
            && oak.pointer("/product/reduction") == Some(reduction)
            && int_at(on_card, "/price") == Some(OAK_CUT)
            && on_card.get("reduction") == Some(reduction)
            && int_at(&walnut, "/product/offer/price") == Some(WALNUT_PRICE)
            && walnut.pointer("/product/reduction").is_none_or(Value::is_null),
        format!("before={before} after={after} on the card={on_card} walnut={walnut}"),
    );
    Ok(())
}
