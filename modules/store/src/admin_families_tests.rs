use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lifecycle::{Context, Module};
use sqlx::PgPool;
use testdb::test_pool;
use tower::ServiceExt;

use super::*;
use crate::families_tests::{family_id, in_group};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

fn admin(svc: &Arc<Service>, pool: &PgPool) -> StoreAdmin {
    StoreAdmin::new(
        svc.clone(),
        Arc::new(FakeProvider::unkeyed(pool.clone(), "")),
        Arc::new(StripeProvider::new()),
        None,
    )
}

fn call(id: &str, revision: Option<u64>, input: &[(&str, &str)]) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: EDIT_TEXTS.into(),
        entity: None,
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: revision,
        reason: None,
        operator: "tester".into(),
        item: Some(id.into()),
        items: Vec::new(),
        request_id: None,
    }
}

async fn opened(a: &StoreAdmin, id: &str) -> Result<FormSpec, Error> {
    let then = a
        .prepare(PrepareCall {
            module: MODULE.into(),
            action: EDIT_TEXTS.into(),
            entity: None,
            item: Some(id.into()),
            items: Vec::new(),
            operator: "tester".into(),
        })
        .await?;
    match then {
        Then::Form(form) => {
            assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
            Ok(form)
        }
        other => panic!("expected a form, got {other:?}"),
    }
}

fn values(form: &FormSpec) -> BTreeMap<String, String> {
    let filled = form
        .fields
        .iter()
        .filter_map(|f| Some((f.key.clone(), f.default.clone()?)));
    filled.collect()
}

async fn listed(a: &StoreAdmin, search: &str) -> Vec<Row> {
    let body = a
        .panel(PanelQuery {
            module: MODULE.into(),
            contribution: FAMILIES.into(),
            entity: None,
            search: Some(search.into()),
            cursor: None,
            before: None,
            queue_state: None,
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        })
        .await
        .unwrap();
    match body.primitive {
        Primitive::DataTable(t) => t.rows,
        other => panic!("expected a data table, got {other:?}"),
    }
}

fn errors(outcome: InvokeOutcome) -> BTreeMap<String, String> {
    match outcome {
        InvokeOutcome::FieldErrors(e) => e,
        other => panic!("expected field errors, got {other:?}"),
    }
}

#[test]
fn lists_are_read_as_they_are_drawn() {
    let input = |tags: &str, specs: &str| {
        texts_of(&BTreeMap::from([
            ("tags".to_string(), tags.to_string()),
            ("specs".to_string(), specs.to_string()),
        ]))
    };
    let tags = "Do kuchni | For the kitchen\nPrezent\n| Gift";
    let specs = "Twardość: 60 HRC | Hardness: 60 HRC\nSkala: 1:2\n| Weight: 180 g";
    let texts = input(&format!("\r\n{}\r\n\r\n", tags.replace('\n', "\r\n")), specs).unwrap();
    assert_eq!((texts.tags.len(), texts.specs.len()), (3, 3));
    assert_eq!(texts.specs[1].value.pl.as_deref(), Some("1:2"));
    let drawn = values(&texts_form_spec(&texts, &FeedTexts::default()));
    assert_eq!((drawn["tags"].as_str(), drawn["specs"].as_str()), (tags, specs));

    let refused = |tags: &str, specs: &str| input(tags, specs).unwrap_err().into_keys().collect::<Vec<_>>();
    assert_eq!(refused("a | b | c", "no colon"), ["specs", "tags"]);
    assert_eq!(refused("|", ": 60 HRC"), ["specs", "tags"]);
    assert_eq!(refused("a", &"a: b\n".repeat(1000)), ["specs"]);

    // Within the cap as typed; drawn with its spaces, each line is 4 bytes longer and the field over it.
    let label = "l".repeat(20);
    let side = format!("{label}:{}", "v".repeat(62));
    let tight = vec![format!("{side}|{side}"); 24].join("\n");
    assert!(tight.len() <= controlplane::MAX_INPUT_VALUE_BYTES);
    assert_eq!(refused("a", &tight), ["specs"], "the form could not be saved again");
}

#[test]
fn an_empty_field_names_what_the_shop_shows() {
    let shown = |pl: Option<&str>, en: Option<&str>, plain: Option<&str>| {
        let text = FeedText {
            local: LocalText {
                pl: pl.map(Into::into),
                en: en.map(Into::into),
            },
            plain: plain.map(Into::into),
        };
        let p = text.placeholders();
        (p.pl.unwrap_or_default(), p.en.unwrap_or_default())
    };
    let pair = |pl: &str, en: &str| (pl.to_string(), en.to_string());
    assert_eq!(
        shown(Some("Nóż"), Some("Knife"), Some("Plain")),
        pair("From the feed: Nóż", "From the feed: Knife")
    );
    assert_eq!(
        shown(Some("Nóż"), None, Some("Plain")),
        pair(
            "From the feed: Nóż",
            "The shop shows the Polish text while this is empty"
        )
    );
    assert_eq!(
        shown(None, Some("Knife"), Some("Plain")),
        pair(
            "The shop shows the English text while this is empty",
            "From the feed: Knife"
        )
    );
    let plain = "While both languages are empty: Plain";
    assert_eq!(shown(None, None, Some("Plain")), pair(plain, plain));
    assert_eq!(shown(None, None, None), pair("", ""));
}

type Change = fn(&mut storeapi::Offer);

#[tokio::test]
async fn the_form_names_a_member_whose_texts_are_held_back() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool);
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 1)]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;
    let out = a.invoke(call(&id, Some(0), &[("name_pl", "Nowy")])).await.unwrap();
    assert_eq!(out, done("Shop texts saved"));

    let states: [(Change, Option<&str>); 3] = [
        (
            |o| o.available_from = Some("2099-01-02T10:00:00Z".into()),
            Some("Product a has texts of its own, held back until its sale starts on 2099-01-02 10:00 UTC;"),
        ),
        (
            |o| o.active = false,
            Some("Product a has texts of its own, held back while it is switched off;"),
        ),
        (|_| {}, None),
    ];
    for (change, held) in states {
        let mut product = in_group("a", "g", "s");
        change(&mut product.offer);
        svc.upsert_products(source.clone(), vec![product]).await.unwrap();
        let form = opened(&a, &family_id(&pool, &source, "g").await).await.unwrap();
        let note = form.note.clone().unwrap();
        assert_eq!(values(&form).contains_key("name_pl"), held.is_none(), "{note}");
        assert_eq!(note.contains("held back"), held.is_some(), "{note}");
        assert!(note.contains(held.unwrap_or("Written for product a ")), "{note}");
    }
    assert!(held_note("a", false, None, 3).ends_with("Texts of 2 more of its products are held back too."));
}

#[tokio::test]
async fn the_form_shows_what_the_shop_shows_and_saves_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let a = admin(&svc, &pool);
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 1)]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;

    let form = opened(&a, &id).await.unwrap();
    assert_eq!((form.revision, values(&form).len()), (Some(0), 0));
    assert_eq!(
        form.fields[0].placeholder.as_deref(),
        Some("While both languages are empty: Product a"),
        "what shows while the field is empty"
    );
    let marked = unique("Nóż ");
    let input = [
        ("name_pl", marked.as_str()),
        ("care_en", "Wash by hand.\r\nDry."),
        ("badge_en", "  "),
    ];
    let out = a.invoke(call(&id, Some(0), &input)).await.unwrap();
    assert_eq!(out, done("Shop texts saved"));
    let view = svc.get_family(id.clone()).await.unwrap();
    assert_eq!(view.names.pl.as_ref(), Some(&marked));
    assert_eq!(view.care.en.as_deref(), Some("Wash by hand.\nDry."));
    assert!(view.badge.is_empty(), "blank is empty");
    let rows = listed(&a, &marked).await;
    assert_eq!(
        (rows.len(), rows[0].item.as_ref()),
        (1, Some(&id)),
        "found by the shop's name"
    );
    assert_eq!(rows[0].cells[5].value, "written");
    assert_eq!(rows[0].actions, [EDIT_TEXTS]);

    let out = a.invoke(call(&id, Some(0), &[("name_pl", "Late")])).await.unwrap();
    assert_eq!(out, InvokeOutcome::Conflict { current_revision: 1 });
    let long = "x".repeat(5000);
    let bad = [
        ("name_pl", "a\0b"),
        ("description_en", long.as_str()),
        ("tags", long.as_str()),
    ];
    let found = errors(a.invoke(call(&id, Some(1), &bad)).await.unwrap());
    assert_eq!(found.keys().collect::<Vec<_>>(), ["description_en", "name_pl", "tags"]);
    let e = a.invoke(call(&id, None, &input)).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);

    svc.upsert_products(source.clone(), vec![in_group("a", "g", "s")])
        .await
        .unwrap();
    assert_eq!(opened(&a, &id).await.unwrap_err().status, Status::Conflict);
    let family = family_id(&pool, &source, "g").await;
    let rows = listed(&a, &marked).await;
    assert_eq!((rows.len(), rows[0].item.as_ref()), (1, Some(&family)));
    assert_eq!(rows[0].cells[5].value, "from a");
    let form = opened(&a, &family).await.unwrap();
    assert_eq!((form.revision, &values(&form)["name_pl"]), (Some(0), &marked));
    assert!(form.note.unwrap().contains("product a "));

    let out = a.invoke(call(&family, form.revision, &[])).await.unwrap();
    assert_eq!(out, done("Shop texts removed; the feed's texts show"));
    let view = svc.get_family(family).await.unwrap();
    assert!(view.names.is_empty() && view.care.is_empty());
}

/// The admin portal over the store's own provider, as a process that hosts both serves it.
struct Portal {
    router: Router,
    module: ::admin::Admin,
    ctx: Context,
    _transport: asyncevents::testing::TestTransport,
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: String,
}

impl Portal {
    async fn new(pool: &PgPool, provider: StoreAdmin) -> Portal {
        let transport = asyncevents::testing::transport(pool.clone());
        let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
        let module = ::admin::Admin::new();
        module.register(&ctx).unwrap();
        module.migrate(&ctx).await.unwrap();
        ctx.contribute(controlplane::PROVIDER_SLOT, Arc::new(provider) as Arc<dyn Provider>);
        crate::company_prices::tests::provide(&ctx);
        module.init(&ctx).unwrap();
        module.start(&ctx).await.unwrap();
        Portal {
            router: ctx.take_router(),
            module,
            ctx,
            _transport: transport,
        }
    }

    async fn send(&self, cookie: &str, uri: &str, form: Option<String>) -> Reply {
        let request = Request::builder().uri(uri).header(header::COOKIE, cookie);
        let mut request = match form {
            Some(body) => request
                .method("POST")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body)),
            None => request.body(Body::empty()),
        }
        .unwrap();
        let peer = std::net::SocketAddr::from(([127, 0, 0, 1], 1));
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = self.router.clone().oneshot(request).await.unwrap();
        let cookie = response.headers().get(header::SET_COOKIE).map(|v| {
            let v = v.to_str().unwrap();
            v.split(';').next().unwrap().to_string()
        });
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Reply {
            status,
            cookie,
            body: String::from_utf8(body.to_vec()).unwrap(),
        }
    }

    async fn sign_in(&self, pool: &PgPool, role: &str) -> (String, String) {
        let name = unique("t-");
        sqlx::query("INSERT INTO admin.users (username, pass_hash, role) VALUES ($1, $2, $3)")
            .bind(&name)
            .bind(::admin::hash_password("s3cret-pw").unwrap())
            .bind(role)
            .execute(pool)
            .await
            .unwrap();
        let form = format!("username={name}&password=s3cret-pw");
        let reply = self.send("", "/admin/login", Some(form)).await;
        let cookie = reply.cookie;
        let cookie = cookie.unwrap_or_else(|| panic!("{role} did not sign in: {}", reply.status));
        (name, cookie)
    }
}

/// The value of the hidden input `name`.
fn hidden(html: &str, name: &str) -> String {
    let at = html
        .find(&format!("name=\"{name}\""))
        .unwrap_or_else(|| panic!("no {name} in {html}"));
    let value = html[at..].split_once("value=\"").unwrap().1;
    value.split('"').next().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_operator_edits_the_texts_whatever_the_page_draws() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 1)]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;
    let portal = Portal::new(&pool, admin(&svc, &pool)).await;
    let (_, viewer) = portal.sign_in(&pool, "viewer").await;
    let (login, operator) = portal.sign_in(&pool, "operator").await;
    let action = format!("/admin/_action/store/{EDIT_TEXTS}");
    let modal = format!("{action}?item={id}");

    let table = format!("/admin/_panel/store/{FAMILIES}?q={id}");
    let seen = portal.send(&viewer, &table, None).await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.body);
    assert!(seen.body.contains(&id), "a viewer reads the page: {}", seen.body);

    assert_eq!(portal.send(&viewer, &modal, None).await.status, StatusCode::FORBIDDEN);
    let form = portal.send(&operator, &modal, None).await;
    assert_eq!(form.status, StatusCode::OK, "{}", form.body);
    let post = |html: &str, csrf: &str| {
        let form = hidden(html, "_form");
        format!("_csrf={csrf}&_form={form}&name_en=By+hand")
    };
    let page = portal.send(&viewer, "/admin/p/store/products", None).await;
    let viewers_csrf = hidden(&page.body, "_csrf");
    let stolen = portal
        .send(&viewer, &action, Some(post(&form.body, &viewers_csrf)))
        .await;
    assert!(stolen.status.is_client_error(), "{}", stolen.status);
    assert!(
        svc.get_family(id.clone()).await.unwrap().names.is_empty(),
        "nothing was written"
    );

    // The operator loses the role between opening the form and sending it.
    let role = "UPDATE admin.users SET role = $1 WHERE username = $2";
    let body = post(&form.body, &hidden(&form.body, "_csrf"));
    sqlx::query(role)
        .bind("viewer")
        .bind(&login)
        .execute(&pool)
        .await
        .unwrap();
    let demoted = portal.send(&operator, &action, Some(body.clone())).await;
    assert_eq!(demoted.status, StatusCode::FORBIDDEN, "{}", demoted.body);
    assert!(
        svc.get_family(id.clone()).await.unwrap().names.is_empty(),
        "nothing was written"
    );
    sqlx::query(role)
        .bind("operator")
        .bind(&login)
        .execute(&pool)
        .await
        .unwrap();
    let saved = portal.send(&operator, &action, Some(body)).await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER, "{}", saved.body);
    let view = svc.get_family(id).await.unwrap();
    assert_eq!(view.names.en.as_deref(), Some("By hand"));
    portal.module.stop(&portal.ctx).await.unwrap();
}
