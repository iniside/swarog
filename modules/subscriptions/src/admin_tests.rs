use opsapi::Status;
use sqlx::PgPool;

use super::*;
use crate::fake_shop::FakeShop;
use crate::tests::{on_own_database, product, service};

struct Page {
    admin: SubscriptionsAdmin,
    shop: Arc<FakeShop>,
    pool: PgPool,
}

async fn on_page(open: bool, test: impl AsyncFnOnce(Page)) {
    on_own_database(async |pool| {
        let (svc, shop) = service(&pool, open).await;
        let admin = SubscriptionsAdmin::new(svc);
        test(Page { admin, shop, pool }).await;
    })
    .await;
}

impl Page {
    async fn panel(&self, contribution: &str, search: Option<&str>, cursor: Option<String>) -> PanelBody {
        let query = PanelQuery {
            module: MODULE.into(),
            contribution: contribution.into(),
            entity: None,
            search: search.map(str::to_owned),
            cursor,
            before: None,
            queue_state: None,
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        };
        self.admin.panel(query).await.unwrap()
    }

    /// The row of the one offer, and the banner over it.
    async fn listed(&self) -> (Row, String) {
        let body = self.panel(OFFERS, None, None).await;
        let banner = body.banner.clone().map_or(String::new(), |b| b.text);
        let mut rows = table_of(body).rows;
        assert_eq!(rows.len(), 1);
        (rows.remove(0), banner)
    }

    async fn form(&self, id: &str) -> FormSpec {
        let call = PrepareCall {
            module: MODULE.into(),
            action: SET_OFFER.into(),
            entity: None,
            item: Some(id.into()),
            items: Vec::new(),
            operator: "ann".into(),
        };
        let Then::Form(form) = self.admin.prepare(call).await.unwrap() else {
            panic!("expected a form");
        };
        assert_eq!(controlplane::form_spec_errors(&form), [""; 0]);
        form
    }

    async fn save(&self, id: &str, revision: u64, by: &str, input: [&str; 3]) -> Result<InvokeOutcome, Error> {
        let fields = [FIELD_ACTIVE, FIELD_DISCOUNT, FIELD_RHYTHMS];
        let call = InvokeCall {
            module: MODULE.into(),
            action: SET_OFFER.into(),
            entity: None,
            input: fields
                .map(str::to_owned)
                .into_iter()
                .zip(input.map(str::to_owned))
                .collect(),
            expected_revision: Some(revision),
            reason: None,
            operator: by.into(),
            item: Some(id.into()),
            items: Vec::new(),
            request_id: None,
        };
        self.admin.invoke(call).await
    }

    async fn stored(&self, id: &str) -> Option<StoredOffer> {
        self.admin.stored(id).await.unwrap()
    }
}

const TWO: &str = r#"["every 3 months","every month"]"#;

fn table_of(body: PanelBody) -> DataTable {
    match body.primitive {
        Primitive::DataTable(table) => table,
        other => panic!("expected a table, got {other:?}"),
    }
}

fn is_ok(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

fn refused_fields(outcome: InvokeOutcome) -> Vec<String> {
    match outcome {
        InvokeOutcome::FieldErrors(errors) => errors.into_keys().collect(),
        other => panic!("expected field errors, got {other:?}"),
    }
}

#[tokio::test]
async fn a_product_is_found_by_its_name_and_offered_before_customers_can_see_it() {
    on_page(false, async |page| {
        let oil = product(&page.pool, &page.shop, "Oil for blades").await;
        product(&page.pool, &page.shop, "Whetstone").await;
        let found = async || {
            let table = table_of(page.panel(PRODUCTS, Some(" OIL "), None).await);
            assert_eq!(table.rows.len(), 1);
            table.rows[0].clone()
        };
        let empty = page.panel(OFFERS, None, None).await.primitive;
        assert!(matches!(empty, Primitive::Empty { detail, .. } if detail.contains(NO_SHOP_ADDRESS)));
        let row = found().await;
        assert_eq!(
            (row.item.as_deref(), row.cells[0].value.as_str()),
            (Some(&*oil), "Oil for blades")
        );
        assert_eq!(row.cells[2].value, "none");

        let form = page.form(&oil).await;
        assert_eq!(form.revision, Some(0));
        assert_eq!(form.title.as_deref(), Some("Subscription offer: Oil for blades"));
        assert!(is_ok(&page.save(&oil, 0, "ann", ["true", "10", TWO]).await.unwrap()));
        let stored = page.stored(&oil).await.unwrap();
        assert_eq!((stored.active, stored.discount_percent), (true, 10));
        assert_eq!((&stored.rhythms[..], &*stored.updated_by), (&[1, 3][..], "ann"));

        assert_eq!(found().await.cells[2].value, "on");
        let (row, banner) = page.listed().await;
        assert_eq!((&*row.cells[0].value, &*row.cells[1].value), ("Oil for blades", "on"));
        assert_eq!(banner, NO_SHOP_ADDRESS);
        let form = page.form(&oil).await;
        assert_eq!(form.revision, Some(1));
        assert_eq!(
            form.fields[2].default.as_deref(),
            Some(r#"["every month","every 3 months"]"#)
        );
    })
    .await;
}

#[tokio::test]
async fn terms_outside_the_limits_are_refused_field_by_field() {
    on_page(true, async |page| {
        let oil = product(&page.pool, &page.shop, "Oil").await;
        for (input, field) in [
            (["maybe", "10", TWO], FIELD_ACTIVE),
            (["true", "51", TWO], FIELD_DISCOUNT),
            (["true", "-1", TWO], FIELD_DISCOUNT),
            (["true", "9.5", TWO], FIELD_DISCOUNT),
            (["true", "", TWO], FIELD_DISCOUNT),
            (["true", "10", ""], FIELD_RHYTHMS),
            (["true", "10", "[]"], FIELD_RHYTHMS),
            (["true", "10", r#"["every 5 months"]"#], FIELD_RHYTHMS),
        ] {
            let outcome = page.save(&oil, 0, "ann", input).await.unwrap();
            assert_eq!(refused_fields(outcome), [field], "{input:?}");
        }
        assert_eq!(page.stored(&oil).await, None);
        assert!(is_ok(&page.save(&oil, 0, "ann", ["true", "50", TWO]).await.unwrap()));
        assert!(is_ok(&page.save(&oil, 1, "ann", ["true", "0", TWO]).await.unwrap()));
    })
    .await;
}

#[tokio::test]
async fn an_offer_goes_on_only_for_a_product_on_sale_and_off_without_the_store() {
    on_page(true, async |page| {
        let oil = product(&page.pool, &page.shop, "Oil").await;
        let set_store = |status| *page.shop.store_fails.lock().unwrap() = status;
        let on = ["true", "10", TWO];

        let unknown = page
            .save("no-such-product", 0, "ann", ["false", "10", TWO])
            .await
            .unwrap();
        assert_eq!(refused_fields(unknown), [FIELD_ACTIVE]);
        set_store(Some(Status::NotFound));
        let refused = page.save(&oil, 0, "ann", on).await.unwrap_err();
        assert_eq!(refused.status, Status::Unavailable);
        assert_eq!(page.stored(&oil).await, None);
        set_store(None);
        assert!(is_ok(&page.save(&oil, 0, "ann", on).await.unwrap()));

        page.shop.products.lock().unwrap()[0].2 = false;
        let (row, banner) = page.listed().await;
        assert_eq!((&*row.cells[1].value, &*banner), ("on, not shown", ""));
        let refused = page.save(&oil, 1, "ann", on).await.unwrap();
        assert_eq!(refused_fields(refused), [FIELD_ACTIVE]);

        set_store(Some(Status::Unavailable));
        *page.shop.armed.lock().unwrap() = Err(Status::Unavailable);
        let (row, banner) = page.listed().await;
        assert_eq!((&*row.cells[0].value, &*row.cells[1].value), (&*oil, "on"));
        assert_eq!(banner, ARMED_UNKNOWN);
        let form = page.form(&oil).await;
        assert_eq!((form.revision, form.title), (Some(1), None));
        assert!(is_ok(&page.save(&oil, 1, "ann", ["false", "10", TWO]).await.unwrap()));
        assert!(!page.stored(&oil).await.unwrap().active);

        *page.shop.armed.lock().unwrap() = Ok(false);
        assert_eq!(page.listed().await.1, NOT_ARMED);
    })
    .await;
}

#[tokio::test]
async fn of_two_operators_the_second_learns_that_the_offer_changed() {
    on_page(true, async |page| {
        let oil = product(&page.pool, &page.shop, "Oil").await;
        let (first, second) = tokio::join!(
            page.save(&oil, 0, "ann", ["true", "10", TWO]),
            page.save(&oil, 0, "bob", ["true", "20", TWO])
        );
        let outcomes = [first.unwrap(), second.unwrap()];
        assert_eq!(outcomes.iter().filter(|o| is_ok(o)).count(), 1, "{outcomes:?}");
        assert!(outcomes.contains(&InvokeOutcome::Conflict { current_revision: 1 }));

        assert!(is_ok(&page.save(&oil, 1, "ann", ["true", "30", TWO]).await.unwrap()));
        let stale = page.save(&oil, 1, "bob", ["false", "10", TWO]).await.unwrap();
        assert_eq!(stale, InvokeOutcome::Conflict { current_revision: 2 });
        let stored = page.stored(&oil).await.unwrap();
        assert_eq!(
            (stored.active, stored.discount_percent, &*stored.updated_by),
            (true, 30, "ann")
        );
    })
    .await;
}

#[tokio::test]
async fn a_second_page_goes_on_where_the_first_one_ended() {
    on_page(true, async |page| {
        for _ in 0..=PAGE_SIZE {
            let id = product(&page.pool, &page.shop, "Oil").await;
            assert!(is_ok(&page.save(&id, 0, "ann", ["true", "10", TWO]).await.unwrap()));
        }
        let first = table_of(page.panel(OFFERS, None, None).await);
        assert!(first.page.next_cursor.is_some());
        let second = table_of(page.panel(OFFERS, None, first.page.next_cursor).await);
        assert_eq!((first.rows.len(), second.rows.len()), (PAGE_SIZE, 1));
        assert_eq!(second.page.next_cursor, None);
        assert!(!first.rows.iter().any(|r| r.item == second.rows[0].item));
    })
    .await;
}
