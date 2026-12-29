//! Minimal factual probes consumed by `tools/conformance`. Each drives the store's own
//! entry point against a pool that cannot connect: an at-cap value passes the guard and
//! dies on the pool as `Internal`, an over-cap value is `Invalid` before any statement.

use std::sync::Arc;

use companiesapi::{Company, CompanyDirectory, CompanyName, CompanyRole, FoundCompany};
use opsapi::{Error, Identity, Status};
use storeapi::{
    ApprovalState, ApprovalVerdict, AxisFilter, AxisValue, CartLine, Category, CategoryKey, FamilyFilter, LocalText,
    MediaDecl, Offer, PartialRefundAnswer, PriceListDecl, PriceRowDecl, PriceSource, ProductDecl, ProductGroup,
    ProductKind, ProductTexts, RecurringCart, RefundRefusal, StockLevel,
};

use crate::admin::{StoreAdmin, REFUND};
use crate::company_approvals::ApprovalRequest;
use crate::fake::{FakeProvider, FAKE};
use crate::orders::CheckoutRequest;
use crate::providers::stripe::StripeProvider;
use crate::return_url::ReturnOrigins;
use crate::service::Service;

#[doc(hidden)]
pub use crate::fulfillment::MAX_FULFILLER_BYTES;
#[doc(hidden)]
pub use crate::recurring::MAX_PERSON_BYTES;
#[doc(hidden)]
pub use crate::recurring_charges::MAX_METHOD_ID_BYTES;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_USER: &str = "00000000-0000-4000-8000-000000000000";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";
const FEED: &str = "feed";
const RETURN_ORIGIN: &str = "http://shop.test";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime")
}

fn answer<F: std::future::Future>(call: impl FnOnce(Service) -> F) -> F::Output {
    let rt = runtime();
    let svc = {
        let _guard = rt.enter();
        dead_service()
    };
    rt.block_on(call(svc))
}

/// Made inside a runtime, over a pool that cannot connect.
fn dead_service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service::new(pool, Arc::new(bus::Bus::new()), None)
}

fn rejected<F, T>(call: impl FnOnce(Service) -> F) -> bool
where
    F: std::future::Future<Output = Result<T, opsapi::Error>>,
{
    matches!(answer(call), Err(e) if e.status == Status::Invalid)
}

fn text(len: usize) -> String {
    "a".repeat(len)
}

fn decl(external_ref: String, title: String, description: String) -> ProductDecl {
    ProductDecl {
        external_ref,
        kind: ProductKind::Physical,
        title,
        description,
        offer: Offer {
            price: 100,
            price_source: PriceSource::Fiat,
            currency: "PLN".into(),
            available_from: None,
            available_until: None,
            active: true,
        },
        group: None,
        axes: Vec::new(),
        category: None,
        vat_rate_bp: None,
        texts: ProductTexts::default(),
    }
}

fn level(external_ref: String) -> StockLevel {
    StockLevel {
        external_ref,
        level: 1,
        source_rev: 1,
    }
}

fn upsert_rejected(source: String, d: ProductDecl) -> bool {
    rejected(|svc| async move { svc.upsert_products(source, vec![d]).await })
}

fn set_stock_rejected(source: String, l: StockLevel) -> bool {
    rejected(|svc| async move { svc.set_stock(source, vec![l], Vec::new()).await })
}

fn retire_rejected(source: String, external_ref: String) -> bool {
    rejected(|svc| async move { svc.retire(source, external_ref).await })
}

fn fulfilled_rejected(fulfiller: String, idempotency_key: String) -> bool {
    rejected(|svc| async move { svc.report_fulfilled(PROBE_ID.into(), fulfiller, idempotency_key).await })
}

#[doc(hidden)]
pub fn conformance_upsert_source_rejected(len: usize) -> bool {
    upsert_rejected(text(len), decl("r".into(), "t".into(), String::new()))
}

#[doc(hidden)]
pub fn conformance_upsert_external_ref_rejected(len: usize) -> bool {
    upsert_rejected(FEED.into(), decl(text(len), "t".into(), String::new()))
}

#[doc(hidden)]
pub fn conformance_upsert_title_rejected(len: usize) -> bool {
    upsert_rejected(FEED.into(), decl("r".into(), text(len), String::new()))
}

#[doc(hidden)]
pub fn conformance_upsert_description_rejected(len: usize) -> bool {
    upsert_rejected(FEED.into(), decl("r".into(), "t".into(), text(len)))
}

/// Drives one text field of the family half of a decl, named by its path under `decls`.
#[doc(hidden)]
pub fn conformance_upsert_family_field_rejected(field: &str, len: usize) -> bool {
    let mut d = decl("r".into(), "t".into(), String::new());
    let mut group = ProductGroup {
        reference: "g".into(),
        name: "n".into(),
    };
    let mut axis = AxisValue {
        axis: "a".into(),
        value: "v".into(),
        axis_label: LocalText::default(),
        value_label: LocalText::default(),
    };
    let mut category = Category {
        reference: "c".into(),
        name: LocalText::default(),
    };
    match field {
        "group.reference" => group.reference = text(len),
        "group.name" => group.name = text(len),
        "axes.axis" => axis.axis = text(len),
        "axes.value" => axis.value = text(len),
        "axes.axis_label.pl" => axis.axis_label.pl = Some(text(len)),
        "axes.axis_label.en" => axis.axis_label.en = Some(text(len)),
        "axes.value_label.pl" => axis.value_label.pl = Some(text(len)),
        "axes.value_label.en" => axis.value_label.en = Some(text(len)),
        "category.reference" => category.reference = text(len),
        "category.name.pl" => category.name.pl = Some(text(len)),
        "category.name.en" => category.name.en = Some(text(len)),
        "texts.title.pl" => d.texts.title.pl = Some(text(len)),
        "texts.title.en" => d.texts.title.en = Some(text(len)),
        "texts.description.pl" => d.texts.description.pl = Some(text(len)),
        "texts.description.en" => d.texts.description.en = Some(text(len)),
        other => panic!("no family field {other:?}"),
    }
    d.group = Some(group);
    d.axes = vec![axis];
    d.category = Some(category);
    upsert_rejected(FEED.into(), d)
}

/// Drives one text of `list_families`, named by its path on the wire.
#[doc(hidden)]
pub fn conformance_list_families_rejected(field: &str, len: usize) -> bool {
    let mut category = CategoryKey {
        source: FEED.into(),
        reference: "c".into(),
    };
    let mut axis = AxisFilter {
        axis: "a".into(),
        values: vec!["v".into()],
    };
    let mut query = None;
    match field {
        "filter.categories.source" => category.source = text(len),
        "filter.categories.reference" => category.reference = text(len),
        "filter.axes.axis" => axis.axis = text(len),
        "filter.axes.values" => axis.values = vec![text(len)],
        "query" => query = Some(text(len)),
        other => panic!("no list_families field {other:?}"),
    }
    let filter = FamilyFilter {
        categories: vec![category],
        axes: vec![axis],
        ..FamilyFilter::default()
    };
    rejected(|svc| async move {
        svc.list_families(String::new(), 1, Some(filter), None, query, None)
            .await
    })
}

#[doc(hidden)]
pub fn conformance_set_stock_source_rejected(len: usize) -> bool {
    set_stock_rejected(text(len), level("r".into()))
}

#[doc(hidden)]
pub fn conformance_set_stock_external_ref_rejected(len: usize) -> bool {
    set_stock_rejected(FEED.into(), level(text(len)))
}

#[doc(hidden)]
pub fn conformance_retire_source_rejected(len: usize) -> bool {
    retire_rejected(text(len), "r".into())
}

#[doc(hidden)]
pub fn conformance_retire_external_ref_rejected(len: usize) -> bool {
    retire_rejected(FEED.into(), text(len))
}

/// A valid GLB of exactly `len` bytes, a multiple of four: a small JSON chunk and a binary one.
pub(crate) fn glb_of(len: usize) -> Vec<u8> {
    const JSON: &[u8] = br#"{"asset":{"version":"2.0"}} "#;
    let bin = len - 12 - 8 - JSON.len() - 8;
    let mut glb = Vec::with_capacity(len);
    let word = |n: usize| (n as u32).to_le_bytes();
    glb.extend(b"glTF");
    glb.extend(word(2));
    glb.extend(word(len));
    glb.extend(word(JSON.len()));
    glb.extend(b"JSON");
    glb.extend(JSON);
    glb.extend(word(bin));
    glb.extend(b"BIN\0");
    glb.resize(len, 0);
    glb
}

/// The base64 of a valid GLB, `len` bytes long or the next length base64 can have.
pub(crate) fn glb_base64_of(len: usize) -> String {
    use base64::Engine as _;
    let glb = glb_of(len.div_ceil(4) * 3 / 4 * 4);
    base64::engine::general_purpose::STANDARD.encode(glb)
}

#[doc(hidden)]
pub fn conformance_upload_media_rejected(len: usize) -> bool {
    rejected(|svc| async move { svc.upload_media(glb_base64_of(len)).await })
}

/// Drives one text argument of `replace_media`, named by its path on the wire.
#[doc(hidden)]
pub fn conformance_replace_media_field_rejected(field: &str, len: usize) -> bool {
    let (mut source, mut external_ref) = (FEED.to_owned(), "r".to_owned());
    let mut entry = MediaDecl {
        sha256: text(storeapi::MEDIA_SHA256_BYTES),
        alt: LocalText::default(),
    };
    match field {
        "source" => source = text(len),
        "external_ref" => external_ref = text(len),
        "media.sha256" => entry.sha256 = text(len),
        "media.alt.pl" => entry.alt.pl = Some(text(len)),
        "media.alt.en" => entry.alt.en = Some(text(len)),
        other => panic!("no replace_media field {other:?}"),
    }
    rejected(|svc| async move { svc.replace_media(source, external_ref, vec![entry]).await })
}

/// Drives one text argument of `put_price_lists`, named by its path on the wire.
#[doc(hidden)]
pub fn conformance_put_price_lists_field_rejected(field: &str, len: usize) -> bool {
    let mut source = FEED.to_owned();
    let mut row = PriceRowDecl {
        external_ref: "r".into(),
        least_quantity: 1,
        price: 100,
    };
    let mut list = PriceListDecl {
        reference: "l".into(),
        name: "n".into(),
        currency: "PLN".into(),
        rows: Vec::new(),
    };
    match field {
        "source" => source = text(len),
        "lists.reference" => list.reference = text(len),
        "lists.name" => list.name = text(len),
        "lists.rows.external_ref" => row.external_ref = text(len),
        other => panic!("no put_price_lists field {other:?}"),
    }
    list.rows.push(row);
    rejected(|svc| async move { svc.put_price_lists(source, 1, vec![list]).await })
}

#[doc(hidden)]
pub fn conformance_finish_price_run_source_rejected(len: usize) -> bool {
    rejected(|svc| async move { svc.finish_price_run(text(len), 1).await })
}

#[doc(hidden)]
pub fn conformance_checkout_idempotency_key_rejected(len: usize) -> bool {
    checkout_rejected(text(len), None)
}

#[doc(hidden)]
pub fn conformance_checkout_delivery_method_rejected(len: usize) -> bool {
    checkout_rejected("k".into(), Some(text(len)))
}

fn checkout_rejected(key: String, delivery_method: Option<String>) -> bool {
    let request = CheckoutRequest {
        lines: vec![CartLine {
            product_id: PROBE_ID.into(),
            quantity: 1,
            extras: Vec::new(),
        }],
        key,
        delivery_method,
        shown_total: None,
        code: None,
        company_id: None,
        approval_id: None,
    };
    rejected(|svc| async move { svc.checkout(Identity::user(PROBE_USER), request).await })
}

#[doc(hidden)]
pub fn conformance_quote_delivery_method_rejected(len: usize) -> bool {
    let line = CartLine {
        product_id: PROBE_ID.into(),
        quantity: 1,
        extras: Vec::new(),
    };
    rejected(|svc| async move { svc.quote_cart(vec![line], None, Some(text(len))).await })
}

#[doc(hidden)]
pub fn conformance_company_quote_delivery_method_rejected(len: usize) -> bool {
    let line = CartLine {
        product_id: PROBE_ID.into(),
        quantity: 1,
        extras: Vec::new(),
    };
    rejected(|svc| async move {
        let who = Identity::user(PROBE_USER);
        svc.quote_company_cart(who, PROBE_ID.into(), vec![line], None, Some(text(len)), None)
            .await
    })
}

/// Drives one text of `ask_company_approval`, or of `revise_company_approval` when `revises`, named by its path on the
/// wire, without a `companies`: what passes the checks is Unavailable.
#[doc(hidden)]
pub fn conformance_approval_field_rejected(revises: bool, field: &str, len: usize) -> bool {
    let mut request = approval_request();
    match field {
        "idempotency_key" => request.key = text(len),
        "delivery_method" => request.delivery_method = Some(text(len)),
        "note" => request.note = Some(text(len)),
        other => panic!("a request for approval has no field {other:?}"),
    }
    rejected(|svc| async move {
        let who = Identity::user(PROBE_USER);
        if revises {
            let seen = Some(ApprovalState::Waiting);
            svc.revise_company_approval(who, PROBE_ID.into(), PROBE_ID.into(), seen, 1, request)
                .await
        } else {
            svc.ask_company_approval(who, PROBE_ID.into(), request).await
        }
    })
}

fn approval_request() -> ApprovalRequest {
    ApprovalRequest {
        lines: vec![CartLine {
            product_id: PROBE_ID.into(),
            quantity: 1,
            extras: Vec::new(),
        }],
        key: "k".into(),
        delivery_method: None,
        shown_total: 1,
        code: None,
        note: None,
    }
}

/// The comment of a decision, driven as the texts of [`conformance_approval_field_rejected`] are.
#[doc(hidden)]
pub fn conformance_decision_comment_rejected(len: usize) -> bool {
    rejected(|svc| async move {
        let who = Identity::user(PROBE_USER);
        let verdict = Some(ApprovalVerdict::Rejected);
        svc.decide_company_approval(who, PROBE_ID.into(), PROBE_ID.into(), 1, verdict, Some(text(len)))
            .await
    })
}

struct UnavailableCompanies;

#[async_trait::async_trait]
impl CompanyDirectory for UnavailableCompanies {
    async fn company_for_buyer(&self, _: String, _: String) -> Result<Option<Company>, Error> {
        Err(Error::unavailable("companies is down"))
    }

    async fn company_by_number(&self, _: String) -> Result<Option<FoundCompany>, Error> {
        Err(Error::unavailable("companies is down"))
    }

    async fn company_names(&self, _: Vec<String>) -> Result<Vec<CompanyName>, Error> {
        Err(Error::unavailable("companies is down"))
    }

    async fn company_role(&self, _: String, _: String) -> Result<Option<CompanyRole>, Error> {
        Err(Error::unavailable("companies is down"))
    }
}

fn without_companies() -> Service {
    let svc = dead_service();
    let _ = svc
        .companies
        .set(Arc::new(UnavailableCompanies) as Arc<dyn CompanyDirectory>);
    svc
}

/// The prices of a company over a `companies` that answers Unavailable: an error, never "may not buy".
#[doc(hidden)]
pub async fn conformance_companies_outage() -> Result<(), Error> {
    let who = Identity::user(PROBE_USER);
    let asked = without_companies()
        .company_prices(who, PROBE_ID.into(), Vec::new())
        .await;
    asked.map(|_| ())
}

/// The orders of a company over the same `companies`: an error, never "may not see them".
#[doc(hidden)]
pub async fn conformance_company_orders_outage() -> Result<(), Error> {
    let who = Identity::user(PROBE_USER);
    let asked = without_companies()
        .company_orders(who, PROBE_ID.into(), String::new(), 0)
        .await;
    asked.map(|_| ())
}

/// Every call about requests for approval over the same `companies`: an error, never "may not".
#[doc(hidden)]
pub async fn conformance_company_approvals_outage() -> Result<(), Error> {
    let who = || Identity::user(PROBE_USER);
    let svc = without_companies();
    let listed = svc.my_company_approvals(who(), PROBE_ID.into(), String::new(), 0);
    let one = svc.my_company_approval(who(), PROBE_ID.into(), PROBE_ID.into());
    let asked = svc.ask_company_approval(who(), PROBE_ID.into(), approval_request());
    let (seen, id) = (Some(ApprovalState::Waiting), || PROBE_ID.to_owned());
    let revised = svc.revise_company_approval(who(), id(), id(), seen, 1, approval_request());
    let withdrawn = svc.withdraw_company_approval(who(), id(), id(), seen, 1);
    let of_all = svc.company_approvals(who(), id(), None, String::new(), 0);
    let one_of_all = svc.company_approval(who(), id(), id());
    let waiting = svc.waiting_company_approvals(who(), id());
    let decided = svc.decide_company_approval(who(), id(), id(), 1, Some(ApprovalVerdict::Approved), None);
    let others = [
        of_all.await.map(|_| ()),
        one_of_all.await.map(|_| ()),
        waiting.await.map(|_| ()),
        decided.await.map(|_| ()),
        listed.await.map(|_| ()),
        one.await.map(|_| ()),
        revised.await.map(|_| ()),
        withdrawn.await.map(|_| ()),
    ];
    for answer in others {
        match answer {
            Err(e) if e.status == Status::Unavailable => {}
            other => return other,
        }
    }
    asked.await.map(|_| ())
}

#[doc(hidden)]
pub fn conformance_begin_payment_return_url_rejected(len: usize) -> bool {
    let base = format!("{RETURN_ORIGIN}/");
    let url = format!("{base}{}", text(len.saturating_sub(base.len())));
    rejected(|svc| async move {
        svc.add_provider(Arc::new(FakeProvider::unkeyed(svc.pool.clone(), "")))?;
        svc.set_return_origins(
            ReturnOrigins::parse(Some(RETURN_ORIGIN)).map_err(|e| opsapi::Error::internal(e.to_string()))?,
        );
        svc.begin_payment(
            Identity::user(PROBE_USER),
            PROBE_ID.into(),
            FAKE.into(),
            Some(url),
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_fulfilled_fulfiller_rejected(len: usize) -> bool {
    fulfilled_rejected(text(len), "k".into())
}

#[doc(hidden)]
pub fn conformance_fulfilled_idempotency_key_rejected(len: usize) -> bool {
    fulfilled_rejected("f".into(), text(len))
}

/// A malformed request is a definite answer of this method, not an error.
#[doc(hidden)]
pub fn conformance_partial_refund_key_rejected(len: usize) -> bool {
    let said = answer(|svc| async move {
        svc.ask_partial_refund(PROBE_ID.into(), text(len), Vec::new(), 1, 0)
            .await
    });
    matches!(said, Ok(PartialRefundAnswer::Refused(RefundRefusal::Malformed)))
}

#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    use controlplane::Provider;
    rejected(|svc| async move {
        let fake = Arc::new(FakeProvider::unkeyed(svc.pool.clone(), ""));
        let admin = StoreAdmin::new(Arc::new(svc), fake, Arc::new(StripeProvider::new()), None);
        admin
            .invoke(controlplane::InvokeCall {
                module: "store".into(),
                action: REFUND.into(),
                entity: None,
                input: [("value".to_string(), text(len))].into(),
                expected_revision: None,
                reason: None,
                operator: String::new(),
                item: Some(PROBE_ID.into()),
                items: Vec::new(),
                request_id: None,
            })
            .await
    })
}

/// Drives one text of `open_recurring_order`, or the delivery method of `recurring_price` when `prices`.
#[doc(hidden)]
pub fn conformance_recurring_field_rejected(prices: bool, field: &str, len: usize) -> bool {
    let (mut user, mut key) = (PROBE_USER.to_owned(), "k".to_owned());
    let mut cart = RecurringCart {
        product_id: PROBE_ID.into(),
        quantity: 1,
        discount_percent: 0,
        delivery_method: "courier".into(),
    };
    match field {
        "user_id" => user = text(len),
        "key" => key = text(len),
        "cart.delivery_method" => cart.delivery_method = text(len),
        other => panic!("a recurring order has no field {other:?}"),
    }
    if prices {
        rejected(|svc| async move { svc.recurring_price(cart).await })
    } else {
        rejected(|svc| async move { svc.open_recurring_order(&user, &key, cart, 1).await })
    }
}

/// Drives the method of `charge_recurring_order`.
#[doc(hidden)]
pub fn conformance_charged_method_rejected(len: usize) -> bool {
    let method = text(len);
    rejected(|svc| async move { svc.charge_recurring_order(PROBE_ID, &method).await })
}
