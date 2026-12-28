use std::sync::Arc;

use super::*;
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::company_prices::tests::{Kit, COMPANY, OTHER};

const ALFA: &str = "5260250274";
const SHUT: &str = "7740001454";

fn number_of(company: &str) -> Option<(&'static str, &'static str, bool)> {
    match company {
        COMPANY => Some((ALFA, "Alfa", true)),
        OTHER => Some((SHUT, "Shut", false)),
        _ => None,
    }
}

/// Two companies, one switched off; `silent` answers nothing.
#[derive(Default)]
struct Directory {
    silent: std::sync::atomic::AtomicBool,
}

impl Directory {
    fn answers(&self) -> Result<(), Error> {
        // What a process without the method says: still no answer, never "no company".
        match self.silent.load(std::sync::atomic::Ordering::SeqCst) {
            true => Err(Error::not_found("no such method")),
            false => Ok(()),
        }
    }
}

#[async_trait]
impl CompanyDirectory for Directory {
    async fn company_for_buyer(&self, _: String, _: String) -> Result<Option<companiesapi::Company>, Error> {
        unreachable!("the admin asks no buyer's question")
    }

    async fn company_by_number(&self, tax_number: String) -> Result<Option<FoundCompany>, Error> {
        self.answers()?;
        let found = [COMPANY, OTHER].into_iter().find_map(|id| {
            let (number, name, active) = number_of(id)?;
            (number == tax_number).then(|| FoundCompany {
                company: companiesapi::Company {
                    id: id.into(),
                    name: name.into(),
                    tax_number: number.into(),
                    ..Default::default()
                },
                active,
            })
        });
        Ok(found)
    }

    async fn company_names(&self, ids: Vec<String>) -> Result<Vec<CompanyName>, Error> {
        self.answers()?;
        let name = |id: String| {
            let (number, name, _) = number_of(&id)?;
            Some(CompanyName {
                id,
                name: name.into(),
                tax_number: number.into(),
            })
        };
        Ok(ids.into_iter().filter_map(name).collect())
    }

    async fn company_role(&self, _: String, _: String) -> Result<Option<companiesapi::CompanyRole>, Error> {
        unreachable!("the admin asks no role")
    }
}

/// A store with the lists "a" and "b", its admin and the directory behind it.
async fn setup() -> Option<(Kit, StoreAdmin, Arc<Directory>)> {
    let kit = Kit::new().await?;
    // `Kit` sets the buyers' double; the admin asks other questions, so its service gets its own.
    let svc = Arc::new(Service::new(
        kit.pool.clone(),
        kit.svc.bus.clone(),
        kit.svc.auto_refund_after,
    ));
    let directory = Arc::new(Directory::default());
    let _ = svc.companies.set(directory.clone());
    kit.product("pan", 1_000, Some(2_300)).await;
    let list = |reference: &str, name: &str| storeapi::PriceListDecl {
        reference: reference.into(),
        name: name.into(),
        currency: "PLN".into(),
        rows: vec![storeapi::PriceRowDecl {
            external_ref: "pan".into(),
            least_quantity: 1,
            price: 900,
        }],
    };
    let lists = vec![list("a", "Bistro"), list("b", "Hotel")];
    let _ = kit.svc.put_price_lists("feed".into(), 1, lists).await.unwrap();
    let _ = kit.svc.finish_price_run("feed".into(), 1).await.unwrap();
    let admin = admin(&svc, &kit.pool, None);
    Some((kit, admin, directory))
}

const BISTRO: &str = "Bistro (PLN) · feed/a";
const HOTEL: &str = "Hotel (PLN) · feed/b";

async fn give(a: &StoreAdmin, number: &str, list: &str) -> InvokeOutcome {
    let input = [(FIELD_NUMBER, number), (FIELD_LIST, list)];
    a.invoke(call(GIVE_LIST, None, &input)).await.unwrap()
}

async fn change(a: &StoreAdmin, company: &str, revision: u64, list: &str) -> InvokeOutcome {
    let mut req = call(CHANGE_LIST, Some(company), &[(FIELD_LIST, list)]);
    req.expected_revision = Some(revision);
    a.invoke(req).await.unwrap()
}

async fn opened(a: &StoreAdmin, company: &str) -> FormSpec {
    match a.prepare(prepare_call(CHANGE_LIST, company)).await.unwrap() {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    }
}

fn refusal(outcome: InvokeOutcome) -> (String, String) {
    match outcome {
        InvokeOutcome::FieldErrors(errors) => errors.into_iter().next().unwrap(),
        other => panic!("expected a refusal on a field, got {other:?}"),
    }
}

/// The name, the list and the state of every company shown, and the banner.
async fn shown(a: &StoreAdmin, search: Option<&str>) -> (Vec<[String; 3]>, Option<String>) {
    let body = a.panel(query(ASSIGNED, search, None)).await.unwrap();
    let banner = body.banner.clone().map(|b| b.text);
    let row = |r: Row| [0, 2, 3].map(|at| r.cells[at].value.clone());
    (table(body).rows.into_iter().map(row).collect(), banner)
}

fn said(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::Ok { message, .. } => message,
        other => panic!("expected a success, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_is_given_by_number_and_an_unknown_number_or_list_gives_nothing() {
    let Some((k, a, _)) = setup().await else { return };
    assert_eq!(
        refusal(give(&a, "1111111111", BISTRO).await),
        (FIELD_NUMBER.into(), "No company has this NIP".into())
    );
    assert_eq!(refusal(give(&a, " ", BISTRO).await).0, FIELD_NUMBER);
    assert_eq!(refusal(give(&a, ALFA, "Bistro").await).0, FIELD_LIST);
    assert!(shown(&a, None).await.0.is_empty(), "nothing was written");

    assert_eq!(said(give(&a, ALFA, BISTRO).await), "Alfa has the price list Bistro now");
    let row = ["Alfa".into(), "Bistro (PLN)".into(), "from the list".into()];
    assert_eq!(shown(&a, None).await, (vec![row.clone()], None));
    assert_eq!(shown(&a, Some(ALFA)).await.0, [row]);
    assert!(shown(&a, Some(SHUT)).await.0.is_empty());
    let lists = table(a.panel(query(LISTS, None, None)).await.unwrap());
    let counts = |r: Row| {
        [
            r.cells[0].value.clone(),
            r.cells[4].value.clone(),
            r.cells[5].value.clone(),
        ]
    };
    let counted: Vec<_> = lists.rows.into_iter().map(counts).collect();
    assert_eq!(counted, [["Bistro", "1", "1"], ["Hotel", "1", "0"]]);

    let off = said(give(&a, SHUT, HOTEL).await);
    assert!(
        off.starts_with("Shut has the price list Hotel now. The company is off"),
        "{off}"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assignment_is_changed_and_removed_and_the_later_operator_is_told() {
    let Some((k, a, _)) = setup().await else { return };
    said(give(&a, ALFA, BISTRO).await);
    assert!(matches!(give(&a, ALFA, BISTRO).await, InvokeOutcome::NoOp { .. }));
    let (field, message) = refusal(give(&a, ALFA, HOTEL).await);
    assert_eq!(field, FIELD_NUMBER);
    assert!(
        message.contains("already has the price list Bistro, given by tester"),
        "{message}"
    );

    let form = opened(&a, COMPANY).await;
    assert_eq!(
        (form.revision, form.fields[0].default.as_deref()),
        (Some(1), Some(BISTRO))
    );
    assert_eq!(form.title.as_deref(), Some("Price list of Alfa"));
    assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
    said(change(&a, COMPANY, 1, HOTEL).await);
    let late = change(&a, COMPANY, 1, NO_LIST).await;
    assert_eq!(late, InvokeOutcome::Conflict { current_revision: 2 });
    assert_eq!(shown(&a, None).await.0[0][1], "Hotel (PLN)");

    said(change(&a, COMPANY, 2, NO_LIST).await);
    assert!(shown(&a, None).await.0.is_empty());
    assert_eq!(opened(&a, COMPANY).await.fields[0].default.as_deref(), Some(NO_LIST));
    // The removed row keeps its revision, so a form from before the removal stays stale.
    said(give(&a, ALFA, BISTRO).await);
    let stale = change(&a, COMPANY, 2, HOTEL).await;
    assert_eq!(stale, InvokeOutcome::Conflict { current_revision: 4 });

    let _ = k.svc.finish_price_run("feed".into(), 2).await.unwrap();
    let row = &shown(&a, None).await.0[0];
    assert_eq!(row[1..], ["feed/a", "public: list not fed"]);
    let form = opened(&a, COMPANY).await;
    assert_eq!(form.fields[0].default.as_deref(), Some("Not fed now · feed/a"));
    assert!(matches!(
        change(&a, COMPANY, 4, "Not fed now · feed/a").await,
        InvokeOutcome::NoOp { .. }
    ));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn while_companies_does_not_answer_nothing_is_given_and_rows_show_their_id() {
    let Some((k, a, directory)) = setup().await else { return };
    said(give(&a, ALFA, BISTRO).await);
    directory.silent.store(true, std::sync::atomic::Ordering::SeqCst);

    assert_eq!(
        refusal(give(&a, SHUT, HOTEL).await),
        (FIELD_NUMBER.into(), NO_ANSWER.into())
    );
    let (rows, banner) = shown(&a, None).await;
    assert_eq!((rows.len(), rows[0][0].as_str()), (1, COMPANY));
    assert_eq!(banner.as_deref(), Some(NAMES_MISSING));
    let search = a.panel(query(ASSIGNED, Some(ALFA), None)).await.unwrap_err();
    assert_eq!(
        (search.status, search.msg.as_str()),
        (Status::Unavailable, SEARCH_MISSING)
    );
    // A change is kept by the company's id, so it asks nothing.
    assert_eq!(
        opened(&a, COMPANY).await.title,
        Some(format!("Price list of {COMPANY}"))
    );
    said(change(&a, COMPANY, 1, HOTEL).await);
    k.close().await;
}

/// Finishes run `run` of `source` with these lists of reference, name and currency.
async fn feed(k: &Kit, source: &str, run: i64, lists: &[(String, String, &str)]) {
    let lists = lists.iter().map(|(reference, name, currency)| storeapi::PriceListDecl {
        reference: reference.clone(),
        name: name.clone(),
        currency: (*currency).into(),
        rows: Vec::new(),
    });
    let _ = k
        .svc
        .put_price_lists(source.into(), run, lists.collect())
        .await
        .unwrap();
    let _ = k.svc.finish_price_run(source.into(), run).await.unwrap();
}

fn named(reference: &str, name: &str, currency: &'static str) -> (String, String, &'static str) {
    (reference.into(), name.into(), currency)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_in_another_currency_than_the_offers_says_public_prices_count() {
    let Some((k, a, _)) = setup().await else { return };
    feed(
        &k,
        "feed",
        2,
        &[named("a", "Bistro", "EUR"), named("b", "Hotel", "PLN")],
    )
    .await;
    let why = "Public prices count because of the currency: the list is in EUR and no offer is";

    let given = said(give(&a, ALFA, "Bistro (EUR) · feed/a").await);
    assert_eq!(given, format!("Alfa has the price list Bistro now. {why}"));
    assert_eq!(shown(&a, None).await.0[0][2], "public: list is in EUR");

    said(change(&a, COMPANY, 1, HOTEL).await);
    assert_eq!(shown(&a, None).await.0[0][2], "from the list");
    let changed = said(change(&a, COMPANY, 2, "Bistro (EUR) · feed/a").await);
    assert_eq!(changed, format!("The price list is Bistro now. {why}"));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_vanishes_after_the_form_was_opened_is_not_saved() {
    let Some((k, a, _)) = setup().await else { return };
    said(give(&a, ALFA, BISTRO).await);
    let form = opened(&a, COMPANY).await;
    assert!(matches!(&form.fields[0].kind, FieldKind::Enum(options) if options.iter().any(|o| o == HOTEL)));
    feed(&k, "feed", 2, &[named("a", "Bistro", "PLN")]).await;

    assert_eq!(
        refusal(change(&a, COMPANY, 1, HOTEL).await),
        (FIELD_LIST.into(), "Choose one of the price lists fed now".into())
    );
    assert_eq!(shown(&a, None).await.0[0][1], "Bistro (PLN)");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_beyond_those_offered_is_still_the_companys_fed_list() {
    let Some((k, a, _)) = setup().await else { return };
    said(give(&a, ALFA, BISTRO).await);
    // A source that sorts first pushes "feed" past the lists the page shows.
    let first: Vec<_> = (0..SHOWN_LISTS)
        .map(|n| named(&format!("{n:03}"), "Filler", "PLN"))
        .collect();
    feed(&k, "aaa", 1, &first).await;

    let form = opened(&a, COMPANY).await;
    assert_eq!(form.fields[0].default.as_deref(), Some(BISTRO));
    assert!(matches!(
        change(&a, COMPANY, 1, BISTRO).await,
        InvokeOutcome::NoOp { .. }
    ));
    let (_, message) = refusal(give(&a, ALFA, "Filler (PLN) · aaa/000").await);
    assert!(message.contains("already has the price list Bistro,"), "{message}");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_can_be_bought_now_decides_whether_a_currency_reaches_every_offer() {
    let Some((k, a, _)) = setup().await else { return };
    let mut ended = crate::tests::decl("ended", 1_000);
    ended.offer.currency = "EUR".into();
    ended.offer.available_until = Some("2020-01-01T00:00:00Z".into());
    let mut post = crate::tests::decl("DELIVERY-SECRET-REF", 1_000);
    post.offer.currency = "EUR".into();
    k.svc.upsert_products("feed".into(), vec![ended]).await.unwrap();
    k.svc.upsert_products("erp".into(), vec![post]).await.unwrap();
    let method = crate::delivery::tests::settings(1_900);
    let saved = k.svc.save_delivery_method("courier", None, &method, "tester").await;
    assert_eq!(saved.unwrap(), crate::delivery::MethodSaved::Saved);
    assert_eq!(said(give(&a, ALFA, BISTRO).await), "Alfa has the price list Bistro now");
    assert_eq!(shown(&a, None).await.0[0][2], "from the list");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_read_of_the_currencies_gives_no_list() {
    let Some((k, a, _)) = setup().await else { return };
    let rename = |sql: &'static str| sqlx::query(sql).execute(&k.pool);
    rename("ALTER TABLE store.delivery_methods RENAME TO away")
        .await
        .unwrap();
    let given = a
        .invoke(call(GIVE_LIST, None, &[(FIELD_NUMBER, ALFA), (FIELD_LIST, BISTRO)]))
        .await;
    assert_eq!(given.unwrap_err().status, Status::Internal);
    rename("ALTER TABLE store.away RENAME TO delivery_methods")
        .await
        .unwrap();
    assert!(shown(&a, None).await.0.is_empty());
    k.close().await;
}
