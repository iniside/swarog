use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;
use sqlx::PgPool;
use storeapi::{PriceLists, MAX_PRICE};
use testdb::test_pool;

use super::*;
use crate::adapter::{DonePicking, ErpAdapter, ErpError, ErpProduct, NewSalesOrder, SalesOrder};
use crate::tests::sync::{product, SYNC_SERIAL};
use crate::tests::{kit, uuid, Kit};

type Rows = Vec<(String, i64, i64)>;
type Lists = BTreeMap<String, Rows>;

#[derive(Default)]
struct StoreState {
    newest: i64,
    finished: i64,
    coming: Lists,
    /// What companies pay by.
    counting: Lists,
    /// Lists and rows of each `put_price_lists` call.
    puts: Vec<(usize, usize)>,
    finishes: usize,
    /// What the next puts answer instead of taking the rows; `None` takes them.
    said: VecDeque<Option<Result<PriceRunAnswer, Error>>>,
    too_old: bool,
}

/// Store's rules of a price run as far as a feeder sees them.
#[derive(Default)]
struct PriceStore(Mutex<StoreState>);

impl StoreState {
    /// Whether the run is over; a run above every other begins.
    fn closed(&mut self, run: i64) -> Result<bool, Error> {
        if self.too_old {
            return Err(Error::not_found("unknown method"));
        }
        if run > self.newest {
            self.newest = run;
            self.coming.clear();
        }
        Ok(run < self.newest)
    }
}

#[async_trait]
impl PriceLists for PriceStore {
    async fn put_price_lists(
        &self,
        source: String,
        run: i64,
        lists: Vec<PriceListDecl>,
    ) -> Result<PriceRunAnswer, Error> {
        assert_eq!(source, SOURCE);
        let mut s = self.0.lock().unwrap();
        s.puts.push((lists.len(), lists.iter().map(|l| l.rows.len()).sum()));
        if let Some(Some(said)) = s.said.pop_front() {
            return said;
        }
        if s.closed(run)? || run == s.finished {
            return Ok(PriceRunAnswer::Closed);
        }
        for l in lists {
            let rows = s.coming.entry(l.reference).or_default();
            rows.extend(l.rows.into_iter().map(|r| (r.external_ref, r.least_quantity, r.price)));
        }
        Ok(PriceRunAnswer::Accepted)
    }

    async fn finish_price_run(&self, source: String, run: i64) -> Result<PriceRunAnswer, Error> {
        assert_eq!(source, SOURCE);
        let mut s = self.0.lock().unwrap();
        s.finishes += 1;
        if s.closed(run)? {
            return Ok(PriceRunAnswer::Closed);
        }
        s.finished = run;
        s.counting = std::mem::take(&mut s.coming);
        Ok(PriceRunAnswer::Accepted)
    }
}

/// An ERP with one product and these price lists.
struct PricedErp {
    product: ErpProduct,
    lists: Mutex<Result<Option<Vec<PriceListDecl>>, ErpError>>,
}

#[async_trait]
impl ErpAdapter for PricedErp {
    async fn find_sales_order(&self, _: &str) -> Result<Option<SalesOrder>, ErpError> {
        unreachable!()
    }
    async fn create_sales_order(&self, _: &NewSalesOrder) -> Result<String, ErpError> {
        unreachable!()
    }
    async fn confirm_sales_order(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
    async fn cancel_sales_order(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        Ok(vec![self.product.clone()])
    }
    async fn price_lists(&self) -> Result<Option<Vec<PriceListDecl>>, ErpError> {
        self.lists.lock().unwrap().clone()
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        Ok(Vec::new())
    }
    async fn anonymize_customer(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
}

fn list(reference: &str, rows: &[(&str, i64, i64)]) -> PriceListDecl {
    PriceListDecl {
        reference: reference.into(),
        name: format!("List {reference}"),
        currency: "PLN".into(),
        rows: rows
            .iter()
            .map(|(external_ref, least_quantity, price)| PriceRowDecl {
                external_ref: (*external_ref).into(),
                least_quantity: *least_quantity,
                price: *price,
            })
            .collect(),
    }
}

/// A list of `n` rows, no two alike.
fn long(reference: &str, n: usize) -> PriceListDecl {
    let refs: Vec<String> = (0..n).map(|i| format!("P{i}")).collect();
    let rows: Vec<_> = refs.iter().map(|r| (r.as_str(), 1, 100)).collect();
    list(reference, &rows)
}

fn as_counted(lists: &[PriceListDecl]) -> Lists {
    let rows = |l: &PriceListDecl| {
        l.rows
            .iter()
            .map(|r| (r.external_ref.clone(), r.least_quantity, r.price))
            .collect()
    };
    lists.iter().map(|l| (l.reference.clone(), rows(l))).collect()
}

struct PriceKit {
    k: Kit,
    svc: Service,
    erp: Arc<PricedErp>,
    store: Arc<PriceStore>,
}

async fn price_kit(pool: &PgPool, lists: Option<Vec<PriceListDecl>>) -> PriceKit {
    let k = kit(pool).await;
    let erp = Arc::new(PricedErp {
        product: product(&format!("PRICED-{}", uuid()), 4),
        lists: Mutex::new(Ok(lists)),
    });
    let store = Arc::new(PriceStore::default());
    let svc = crate::tests::shop::service(&k, erp.clone());
    let _ = svc.price_lists.set(store.clone());
    sqlx::query("UPDATE erp.sync_state SET lease_until = to_timestamp(0) WHERE source = $1")
        .bind(PRICES_CLAIM)
        .execute(pool)
        .await
        .unwrap();
    PriceKit { k, svc, erp, store }
}

impl PriceKit {
    async fn pass(&self) -> Result<PricesReport, Error> {
        self.svc.mark_due(&[PRICES_CLAIM]).await.unwrap();
        self.svc
            .run_prices()
            .await
            .map(|report| report.expect("the price pass is due"))
    }

    fn erp_has(&self, lists: Result<Option<Vec<PriceListDecl>>, ErpError>) {
        *self.erp.lists.lock().unwrap() = lists;
    }

    fn counting(&self) -> Lists {
        self.store.0.lock().unwrap().counting.clone()
    }

    fn finishes(&self) -> usize {
        self.store.0.lock().unwrap().finishes
    }

    fn newest(&self) -> i64 {
        self.store.0.lock().unwrap().newest
    }

    async fn last_error(&self) -> Option<String> {
        sqlx::query_scalar("SELECT last_error FROM erp.sync_state WHERE source = $1")
            .bind(PRICES_CLAIM)
            .fetch_one(&self.k.pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn more_rows_than_one_call_takes_arrive_in_one_run() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let lists = vec![
        long("A", 2 * MAX_FEED_BATCH + 200),
        list("EMPTY", &[]),
        long("B", MAX_FEED_BATCH),
    ];
    let p = price_kit(&pool, Some(lists.clone())).await;

    let report = p.pass().await.unwrap();
    assert_eq!((report.lists, report.rows), (3, 3 * MAX_FEED_BATCH + 200));
    assert_eq!(p.counting(), as_counted(&lists));
    let puts = p.store.0.lock().unwrap().puts.clone();
    assert_eq!(puts, [(1, 500), (1, 500), (3, 500), (1, 200)]);
    assert_eq!(p.finishes(), 1);

    p.erp_has(Ok(Some(Vec::new())));
    p.pass().await.unwrap();
    assert_eq!(
        p.counting(),
        Lists::new(),
        "an ERP that has no list any more takes them all away"
    );
}

#[test]
fn a_call_holds_no_more_lists_than_the_store_takes() {
    let lists: Vec<_> = (0..MAX_FEED_BATCH + 1).map(|n| list(&n.to_string(), &[])).collect();
    let sizes: Vec<usize> = batches(&lists).iter().map(Vec::len).collect();
    assert_eq!(sizes, [MAX_FEED_BATCH, 1]);
}

#[tokio::test]
async fn an_adapter_without_lists_calls_no_store() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let p = price_kit(&pool, None).await;
    assert_eq!(p.pass().await.unwrap(), PricesReport::default());
    assert!(p.store.0.lock().unwrap().puts.is_empty());
    assert_eq!(p.finishes(), 0);
}

#[tokio::test]
async fn a_run_that_breaks_off_is_never_finished() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let old = vec![list("A", &[("P1", 1, 90)])];
    let p = price_kit(&pool, Some(old.clone())).await;
    p.pass().await.unwrap();

    p.erp_has(Err(ErpError::Unavailable("page 2 of the price lists is down".into())));
    p.pass().await.unwrap_err();
    assert_eq!(p.store.0.lock().unwrap().puts.len(), 1, "half an answer sends nothing");

    let new = vec![long("A", MAX_FEED_BATCH + 1)];
    p.erp_has(Ok(Some(new.clone())));
    let failures = [
        Err(Error::unavailable("store is down")),
        Err(Error::invalid("price must be lower")),
        Ok(PriceRunAnswer::Closed),
    ];
    for second in failures {
        p.store.0.lock().unwrap().said = [None, Some(second.clone())].into();
        let e = p.pass().await.unwrap_err();
        assert_eq!(p.finishes(), 1, "{second:?}");
        assert_eq!(p.counting(), as_counted(&old), "{second:?}");
        assert_eq!(p.last_error().await, Some(e.msg));
    }

    p.pass().await.unwrap();
    assert_eq!(p.counting(), as_counted(&new));
    assert_eq!(p.last_error().await, None);
}

#[tokio::test]
async fn a_store_that_does_not_know_the_call_holds_up_no_other_pass() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let lists = vec![list("A", &[("P1", 1, 90)])];
    let p = price_kit(&pool, Some(lists.clone())).await;
    p.store.0.lock().unwrap().too_old = true;

    let e = p.pass().await.unwrap_err();
    assert!(e.msg.contains("older version"), "{}", e.msg);
    assert_eq!(p.finishes(), 0);

    p.k.make_sync_due().await;
    let ran = p.svc.run_sync().await.unwrap();
    let crate::sync::SyncRun::Ran(report) = ran else {
        panic!("the sync is due");
    };
    assert_eq!((report.upserted, report.levels), (1, 1));
    let media = p.svc.run_media().await.unwrap().expect("the media pass is due too");
    assert_eq!(media.error, None);

    p.store.0.lock().unwrap().too_old = false;
    let report = p.svc.run_prices().await.unwrap();
    assert!(report.is_some(), "the sync made the price pass due");
    assert_eq!(p.counting(), as_counted(&lists), "the store was upgraded meanwhile");
}

#[tokio::test]
async fn a_run_stays_above_the_last_one_when_the_feeders_state_is_lost() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let p = price_kit(&pool, Some(vec![list("A", &[("P1", 1, 90)])])).await;
    p.pass().await.unwrap();
    let first = p.newest();

    sqlx::query("DELETE FROM erp.sync_state WHERE source = $1")
        .bind(PRICES_CLAIM)
        .execute(&pool)
        .await
        .unwrap();
    // The next boot makes the row anew.
    let _ = kit(&pool).await;
    let new = vec![list("A", &[("P1", 1, 80)])];
    p.erp_has(Ok(Some(new.clone())));
    p.pass().await.unwrap();
    assert!(p.newest() > first);
    assert_eq!(p.counting(), as_counted(&new));
}

#[test]
fn what_the_store_would_refuse_is_left_out_and_named() {
    let mut nameless = list("NAMELESS", &[("P1", 1, 90)]);
    nameless.name = "\u{7}".into();
    let mut foreign = list("FOREIGN", &[("P1", 1, 90)]);
    foreign.currency = "zł".into();
    let rows = [
        ("P1", 1, 90),
        ("P2", 0, 90),
        ("P3", 1, -1),
        ("P4", 1, MAX_PRICE + 1),
        ("", 1, 90),
    ];
    let twice = list("TWICE", &[("P1", 1, 90)]);
    let (kept, error) = judged(vec![
        list("A", &rows),
        nameless,
        foreign,
        list("", &[]),
        twice.clone(),
        twice,
    ]);

    let taken: Vec<_> = kept
        .iter()
        .map(|l| (l.reference.as_str(), l.name.as_str(), l.rows.len()))
        .collect();
    assert_eq!(taken, [("A", "List A", 1), ("NAMELESS", "NAMELESS", 1)]);
    let error = error.unwrap();
    assert!(error.starts_with("8 left out"), "{error}");
    assert!(error.contains("\"P2\"") && error.contains("least quantity"), "{error}");
}

#[test]
fn the_demo_lists_undercut_the_demo_catalogue_with_breaks() {
    let lists = crate::demo::price_lists();
    let (kept, error) = judged(lists.clone());
    assert_eq!((kept, error), (lists.clone(), None));
    let products = crate::demo::catalogue();
    for row in lists.iter().flat_map(|l| &l.rows) {
        let sold = products.iter().find(|p| p.external_ref == row.external_ref);
        assert!(sold.unwrap().price.unwrap() > row.price, "{}", row.external_ref);
    }
    assert!(lists.iter().flat_map(|l| &l.rows).any(|r| r.least_quantity > 1));
}
