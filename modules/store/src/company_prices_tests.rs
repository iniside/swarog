use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use companiesapi::{Company, CompanyAddress, CompanyDirectory, CompanyName, CompanyRole, FoundCompany, OrderLimit};
use lifecycle::Context;
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{PriceListDecl, PriceRowDecl, PriceRunAnswer};
use testdb::test_pool;

use super::*;
use crate::tests::{decl, drop_database, id_of, own_database, service};

pub(crate) const COMPANY: &str = "00000000-0000-4000-8000-00000000c001";
pub(crate) const OTHER: &str = "00000000-0000-4000-8000-00000000c002";
pub(crate) const BUYER: &str = "anna";

/// `COMPANY` as `companies` tells it.
fn bistro() -> Company {
    Company {
        id: COMPANY.into(),
        name: "Bistro".into(),
        tax_number: "5260250274".into(),
        address: CompanyAddress {
            line1: "ul. Prosta 1".into(),
            line2: "lok. 2".into(),
            postal_code: "00-001".into(),
            city: "Warszawa".into(),
            country: "PL".into(),
        },
        ..Company::default()
    }
}

/// `BUYER` may buy for `COMPANY`, nobody for another.
#[derive(Default)]
pub(crate) struct Companies {
    /// What every question answers instead.
    pub(crate) fails: Mutex<Option<Error>>,
    pub(crate) hangs: bool,
    /// Set once `BUYER` may not buy for `COMPANY` any more.
    pub(crate) removed: AtomicBool,
    /// What `company_role` answers for `COMPANY`, by user; somebody without a row is not in it.
    pub(crate) roles: Mutex<HashMap<&'static str, CompanyRole>>,
    /// That of `BUYER`; `None` is also what a manager has, and what an older `companies` answers.
    pub(crate) limit: Mutex<Option<OrderLimit>>,
}

impl Companies {
    pub(crate) fn limit(&self, limit: Option<(i64, &str)>) {
        *self.limit.lock().unwrap() = limit.map(|(amount, currency)| OrderLimit {
            amount,
            currency: currency.into(),
        });
    }

    async fn answers(&self) -> Result<(), Error> {
        if self.hangs {
            std::future::pending::<()>().await;
        }
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)
    }
}

#[async_trait::async_trait]
impl CompanyDirectory for Companies {
    async fn company_for_buyer(&self, user_id: String, company_id: String) -> Result<Option<Company>, Error> {
        self.answers().await?;
        let buys = user_id == BUYER && !self.removed.load(Ordering::SeqCst);
        let order_limit = self.limit.lock().unwrap().clone();
        Ok((buys && company_id.eq_ignore_ascii_case(COMPANY)).then(|| Company {
            order_limit,
            ..bistro()
        }))
    }

    async fn company_by_number(&self, _: String) -> Result<Option<FoundCompany>, Error> {
        unreachable!("no buyer asks this")
    }

    async fn company_names(&self, _: Vec<String>) -> Result<Vec<CompanyName>, Error> {
        unreachable!("no buyer asks this")
    }

    async fn company_role(&self, user_id: String, company_id: String) -> Result<Option<CompanyRole>, Error> {
        self.answers().await?;
        let role = self.roles.lock().unwrap().get(user_id.as_str()).copied();
        Ok(role.filter(|_| company_id.eq_ignore_ascii_case(COMPANY)))
    }
}

/// What the module resolves at its `init`.
pub(crate) fn provide(ctx: &Context) {
    let companies: Arc<dyn CompanyDirectory> = Arc::new(Companies::default());
    ctx.registry()
        .provide(companiesapi::company_directory_rpc::REGISTRY_KEY, companies);
    let charges: Arc<dyn paymentsapi::Charges> = Arc::new(crate::recurring_charges::tests::Bank::default());
    ctx.registry().provide(paymentsapi::charges_rpc::REGISTRY_KEY, charges);
    let payouts: Arc<dyn paymentsapi::Payouts> = Arc::new(crate::payouts::tests::Till::default());
    ctx.registry().provide(paymentsapi::payouts_rpc::REGISTRY_KEY, payouts);
    let cards: Arc<dyn giftcardsapi::Cards> = Arc::new(NoCards);
    ctx.registry().provide(giftcardsapi::cards_rpc::REGISTRY_KEY, cards);
}

/// A `giftcards` that no order asks.
struct NoCards;

#[async_trait::async_trait]
impl giftcardsapi::Cards for NoCards {
    async fn my_cards(&self, _: Identity) -> Result<giftcardsapi::MyCards, Error> {
        unreachable!("the store asks for no cards")
    }

    async fn add_card(&self, _: Identity, _: String) -> Result<giftcardsapi::AddedCard, Error> {
        unreachable!("the store adds no card")
    }

    async fn card_history(
        &self,
        _: Identity,
        _: String,
        _: String,
        _: i64,
    ) -> Result<giftcardsapi::HistoryPage, Error> {
        unreachable!("the store reads no history")
    }
}

/// Feeds the run with the one list `reference` of product, least quantity and price.
pub(crate) async fn feed(svc: &Service, run: i64, reference: &str, currency: &str, rows: &[(&str, i64, i64)]) {
    let rows = rows.iter().map(|&(external_ref, least_quantity, price)| PriceRowDecl {
        external_ref: external_ref.into(),
        least_quantity,
        price,
    });
    let list = PriceListDecl {
        reference: reference.into(),
        name: "Restaurants".into(),
        currency: currency.into(),
        rows: rows.collect(),
    };
    let put = svc.put_price_lists("feed".into(), run, vec![list]).await;
    assert_eq!(put.unwrap(), PriceRunAnswer::Accepted);
    let finished = svc.finish_price_run("feed".into(), run).await;
    assert_eq!(finished.unwrap(), PriceRunAnswer::Accepted);
}

/// Gives `COMPANY` the list, or takes its list away.
pub(crate) async fn assign(pool: &PgPool, reference: Option<&str>) {
    sqlx::query(
        "INSERT INTO store.company_price_lists (company_id, source, list_reference, updated_by) \
         VALUES ($1, CASE WHEN $2::text IS NOT NULL THEN 'feed' END, $2, 'tester') \
         ON CONFLICT (company_id) DO UPDATE \
            SET source = EXCLUDED.source, list_reference = EXCLUDED.list_reference",
    )
    .bind(COMPANY)
    .bind(reference)
    .execute(pool)
    .await
    .unwrap();
}

/// A store in a database of its own, its prices in PLN.
pub(crate) struct Kit {
    shared: PgPool,
    database: String,
    pub(crate) pool: PgPool,
    pub(crate) svc: Arc<Service>,
    pub(crate) companies: Arc<Companies>,
}

impl Kit {
    pub(crate) async fn new() -> Option<Kit> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        let svc = service(&pool).await;
        let companies = Arc::new(Companies::default());
        let _ = svc.companies.set(companies.clone());
        Some(Kit {
            shared,
            database,
            pool,
            svc,
            companies,
        })
    }

    pub(crate) async fn close(self) {
        drop(self.svc);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    pub(crate) async fn product(&self, external_ref: &str, price: i64, vat_rate_bp: Option<u32>) -> String {
        let mut d = decl(external_ref, price);
        d.vat_rate_bp = vat_rate_bp;
        self.svc.upsert_products("feed".into(), vec![d]).await.unwrap();
        id_of(&self.pool, "feed", external_ref).await
    }

    /// Feeds the run with the one list `reference` of product, least quantity and price.
    pub(crate) async fn feed(&self, run: i64, reference: &str, currency: &str, rows: &[(&str, i64, i64)]) {
        feed(&self.svc, run, reference, currency, rows).await;
    }

    /// Gives `COMPANY` the list, or takes its list away.
    pub(crate) async fn assign(&self, reference: Option<&str>) {
        assign(&self.pool, reference).await;
    }

    async fn prices(&self, product_ids: &[&str]) -> Vec<CompanyPrice> {
        let ids = product_ids.iter().map(|id| id.to_string()).collect();
        let asked = self.svc.company_prices(Identity::user(BUYER), COMPANY.into(), ids);
        asked.await.unwrap()
    }

    /// The breaks of one product as least quantity, price and net price.
    async fn breaks_of(&self, product_id: &str) -> Vec<(i64, i64, Option<i64>)> {
        let [price] = &self.prices(&[product_id]).await[..] else {
            panic!("one product, one answer")
        };
        price
            .breaks
            .iter()
            .map(|b| (b.least_quantity, b.price, b.net_price))
            .collect()
    }
}

/// The status and the word of a refusal.
pub(crate) fn told<T: std::fmt::Debug>(result: Result<T, Error>) -> (Status, String) {
    let e = result.unwrap_err();
    let word = e.msg.split_once(": ").map_or("", |(word, _)| word);
    (e.status, word.to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_prices_of_a_company_are_the_steps_below_the_public_price() {
    let Some(k) = Kit::new().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let lid = k.product("lid", 500, None).await;
    let rows = [
        ("pan", 1, 1_300),
        ("pan", 5, 1_107),
        ("pan", 10, 1_200),
        ("pan", 20, 984),
    ];
    k.feed(1, "7", "PLN", &rows).await;
    let public = vec![(1, 1_230, Some(1_000))];
    assert_eq!(k.breaks_of(&pan).await, public, "no list is assigned");

    k.assign(Some("7")).await;
    let steps = vec![(1, 1_230, Some(1_000)), (5, 1_107, Some(900)), (20, 984, Some(800))];
    assert_eq!(
        k.breaks_of(&pan).await,
        steps,
        "neither above the public price nor above fewer pieces"
    );

    let mut both = k.prices(&[&pan, &lid, &pan, OTHER, "not-an-id"]).await;
    assert!(both.is_sorted_by_key(|p| p.product_id.clone()));
    both.retain(|p| p.product_id == lid);
    let want = CompanyPrice {
        product_id: lid,
        currency: "PLN".into(),
        public_price: 500,
        breaks: vec![PriceBreak {
            least_quantity: 1,
            price: 500,
            net_price: None,
        }],
    };
    assert_eq!(both, [want], "its rate is not known");

    k.feed(2, "7", "EUR", &rows).await;
    assert_eq!(k.breaks_of(&pan).await, public, "the list is in another currency");
    k.feed(3, "8", "PLN", &rows).await;
    assert_eq!(k.breaks_of(&pan).await, public, "the run does not name the list");
    k.feed(4, "7", "PLN", &rows).await;
    assert_eq!(k.breaks_of(&pan).await, steps, "it names the list again");
    k.assign(None).await;
    assert_eq!(k.breaks_of(&pan).await, public, "the list was taken away");

    let too_many = vec![pan; MAX_PRICED_PRODUCTS + 1];
    let refused = k
        .svc
        .company_prices(Identity::user(BUYER), COMPANY.into(), too_many)
        .await;
    assert_eq!(refused.unwrap_err().status, Status::Invalid);
    k.close().await;
}

/// A service whose database cannot be reached, so an answer shows that nothing was read.
pub(crate) fn dead(companies: Option<Companies>) -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend")
        .unwrap();
    let svc = Service::new(pool, Arc::new(bus::Bus::new()), None);
    if let Some(companies) = companies {
        let _ = svc.companies.set(Arc::new(companies));
    }
    svc
}

#[tokio::test]
async fn a_stranger_and_an_unknown_company_get_one_answer_and_an_outage_another() {
    let ask = |svc: Service, user: &'static str, company: &'static str| async move {
        let refused = svc.company_of_buyer(&Identity::user(user), company).await.unwrap_err();
        (refused.status, refused.msg)
    };
    let stranger = ask(dead(Some(Companies::default())), "bob", COMPANY).await;
    assert_eq!(stranger.0, Status::Forbidden);
    assert!(stranger.1.starts_with(COMPANY_NOT_ALLOWED), "{}", stranger.1);
    for company in [OTHER, "not-an-id", ""] {
        let unknown = ask(dead(Some(Companies::default())), BUYER, company).await;
        assert_eq!(unknown, stranger, "{company:?}");
    }

    // An older `companies` answers `NotFound` for a call it does not know: that is no "no".
    for e in [
        Error::unavailable("down"),
        Error::not_found("unknown method"),
        Error::internal("db"),
    ] {
        let fails = Companies {
            fails: Mutex::new(Some(e)),
            ..Companies::default()
        };
        let asked = dead(Some(fails))
            .company_of_buyer(&Identity::user(BUYER), COMPANY)
            .await;
        assert_eq!(told(asked), (Status::Unavailable, COMPANY_NO_ANSWER.into()));
    }
    let asked = dead(None).company_of_buyer(&Identity::user(BUYER), COMPANY).await;
    assert_eq!(told(asked), (Status::Unavailable, COMPANY_NO_ANSWER.into()));
}

#[tokio::test(start_paused = true)]
async fn a_companies_that_never_answers_is_given_up() {
    let hangs = Companies {
        hangs: true,
        ..Companies::default()
    };
    let asked = dead(Some(hangs))
        .company_of_buyer(&Identity::user(BUYER), COMPANY)
        .await;
    assert_eq!(told(asked), (Status::Unavailable, COMPANY_NO_ANSWER.into()));
}
