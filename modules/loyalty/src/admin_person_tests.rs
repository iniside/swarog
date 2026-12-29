use controlplane::{PrepareCall, Provider as _};
use loyaltyapi::MovementKind;
use opsapi::Status;
use sqlx::PgPool;
use storeevents::RefundReason;

use super::*;
use crate::admin::MODULE;
use crate::conformance::dead_service;
use crate::purge::clear_points;
use crate::reading::{my_history, my_points};
use crate::test_support::{on_own_database, pay, set, store, whole};

fn entity(kind: &str, id: &str) -> Option<EntityRef> {
    Some(EntityRef {
        kind: kind.into(),
        id: id.into(),
    })
}

struct Page {
    admin: LoyaltyAdmin,
    pool: PgPool,
}

async fn on_page(test: impl AsyncFnOnce(Page)) {
    on_own_database(async |pool| {
        let admin = LoyaltyAdmin::new(pool.clone());
        test(Page { admin, pool }).await;
    })
    .await;
}

fn press(user: &str, form_id: &str, seen: u64, points: &str, reason: &str) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: CORRECT.into(),
        entity: entity(KIND, user),
        input: BTreeMap::from([
            (FIELD_POINTS.to_owned(), points.to_owned()),
            (FIELD_REASON.to_owned(), reason.to_owned()),
        ]),
        expected_revision: Some(seen),
        reason: None,
        operator: "ann".into(),
        item: None,
        items: Vec::new(),
        request_id: Some(form_id.into()),
    }
}

impl Page {
    async fn panel(&self, contribution: &str, user: &str, cursor: Option<String>) -> PanelBody {
        let query = PanelQuery {
            module: MODULE.into(),
            contribution: contribution.into(),
            entity: entity(KIND, user),
            search: None,
            cursor,
            before: None,
            queue_state: None,
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        };
        self.admin.panel(query).await.unwrap()
    }

    /// The values of the standing in their order, and the banner over them; no values for a deleted account.
    async fn shown(&self, user: &str) -> (Vec<String>, String) {
        let body = self.panel(STANDING, user, None).await;
        let values = match body.primitive {
            Primitive::PropertyList(list) => list.items.into_iter().map(|(_, cell)| {
                let more = cell.more.into_iter().map(|c| c.value);
                std::iter::once(cell.value).chain(more).collect::<Vec<_>>().join(", ")
            }),
            Primitive::Empty { detail, .. } => {
                assert_eq!(detail, DELETED);
                return (Vec::new(), String::new());
            }
            other => panic!("expected how the person stands, got {other:?}"),
        };
        (values.collect(), body.banner.map_or(String::new(), |b| b.text))
    }

    /// The cells of one page of the movements, and the cursor of the next.
    async fn movements(&self, user: &str, cursor: Option<String>) -> (Vec<Vec<String>>, Option<String>) {
        let Primitive::DataTable(table) = self.panel(MOVEMENTS, user, cursor).await.primitive else {
            panic!("expected the movements")
        };
        let cells = |row: Row| row.cells.into_iter().skip(1).map(|c| c.value).collect();
        (table.rows.into_iter().map(cells).collect(), table.page.next_cursor)
    }

    async fn prepare(&self, user: &str) -> Result<Then, Error> {
        let call = PrepareCall {
            module: MODULE.into(),
            action: CORRECT.into(),
            entity: entity(KIND, user),
            item: None,
            items: Vec::new(),
            operator: "ann".into(),
        };
        self.admin.prepare(call).await
    }

    /// The revision of the form and what it says of the points.
    async fn form(&self, user: &str) -> (u64, String) {
        let Then::Form(form) = self.prepare(user).await.unwrap() else {
            panic!("expected a form")
        };
        assert_eq!(controlplane::form_spec_errors(&form), [""; 0]);
        (form.revision.unwrap(), form.fields[0].help.clone().unwrap())
    }

    async fn correct(&self, call: InvokeCall) -> InvokeOutcome {
        self.admin.invoke(call).await.unwrap()
    }
}

fn is_ok(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

fn is_deleted<T>(answer: Result<T, Error>) -> bool {
    answer.is_err_and(|e| e.status == Status::NotFound && e.msg == DELETED)
}

#[tokio::test]
async fn of_two_operators_the_second_learns_that_the_points_moved() {
    on_page(async |page| {
        for seen in [0, 1] {
            let (first, second) = (format!("a{seen}"), format!("b{seen}"));
            let (first, second) = tokio::join!(
                page.correct(press("cat", &first, seen, "10", "a mistake")),
                page.correct(press("cat", &second, seen, "10", "a mistake"))
            );
            let outcomes = [first, second];
            assert_eq!(outcomes.iter().filter(|o| is_ok(o)).count(), 1, "{outcomes:?}");
            let current_revision = seen + 1;
            assert!(outcomes.contains(&InvokeOutcome::Conflict { current_revision }));
        }
        assert_eq!(page.shown("cat").await.0[0], "20");
        // Another person's points are not what this one's form was opened over.
        assert!(is_ok(&page.correct(press("bob", "c", 0, "1", "a gift")).await));
    })
    .await;
}

#[tokio::test]
async fn news_committed_after_a_later_movement_still_count_as_a_change() {
    on_page(async |page| {
        let mut conn = page.pool.acquire().await.unwrap();
        set(&mut conn, |s| s.enabled = true).await;
        let (order, _) = pay(&mut conn, "cat", 100).await;
        let mut late = page.pool.begin().await.unwrap();
        whole(&mut late, &order, RefundReason::Refund).await;
        assert!(is_ok(&page.correct(press("cat", "a", 1, "5", "a gift")).await));
        let (seen, _) = page.form("cat").await;
        late.commit().await.unwrap();
        let outcome = page.correct(press("cat", "b", seen, "-5", "too much")).await;
        assert_eq!(outcome, InvokeOutcome::Conflict { current_revision: 3 });
    })
    .await;
}

#[tokio::test]
async fn a_correction_goes_below_zero_and_says_so_before() {
    on_page(async |page| {
        let mut conn = page.pool.acquire().await.unwrap();
        set(&mut conn, |s| s.enabled = true).await;
        let (order, _) = pay(&mut conn, "cat", 1_000).await;
        assert!(is_ok(&page.correct(press("cat", "a", 1, "+20", "a gift")).await));

        let (seen, said) = page.form("cat").await;
        assert!(
            said.contains("The balance is 20.") && said.contains("Taking more than 20 leaves"),
            "{said}"
        );
        let outcome = page.correct(press("cat", "b", seen, "-50", " a mistake ")).await;
        let InvokeOutcome::Ok { message, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(message, "Corrected by -50 points, the balance is -30.");
        assert!(page.form("cat").await.1.contains("Taking any leaves"));

        let (values, banner) = page.shown("cat").await;
        let expected = [
            "-30",
            "1000 until the delivery",
            "Wędrowny kowal / Journeyman",
            "1000",
            "3",
        ];
        assert_eq!((values, &*banner), (expected.map(str::to_owned).into(), ""));
        let (rows, next) = page.movements("cat", None).await;
        let expected = [
            ["correction", "-50", "—", "a mistake", "ann"],
            ["correction", "+20", "—", "a gift", "ann"],
            ["earned", "+1000", &order, "—", "—"],
        ];
        assert_eq!(
            (rows, next),
            (expected.map(|row| row.map(str::to_owned).into()).into(), None)
        );

        let standing = my_points(&mut conn, "cat").await.unwrap().standing.unwrap();
        assert_eq!(
            (standing.balance, standing.year_points, standing.level),
            (-30, 1_000, 1)
        );
        let history = my_history(&mut conn, "cat", None, 10).await.unwrap();
        assert_eq!(
            (history.items[0].kind, history.items[0].points),
            (MovementKind::Correction, -50)
        );
        let told = serde_json::to_string(&history).unwrap();
        assert!(!told.contains("mistake") && !told.contains("ann"), "{told}");
    })
    .await;
}

#[tokio::test]
async fn one_form_makes_one_correction() {
    on_page(async |page| {
        let (first, second) = tokio::join!(
            page.correct(press("cat", "a", 0, "10", "a gift")),
            page.correct(press("cat", "a", 0, "10", "a gift"))
        );
        let outcomes = [first, second];
        assert_eq!(outcomes.iter().filter(|o| is_ok(o)).count(), 1, "{outcomes:?}");
        assert!(is_ok(&page.correct(press("cat", "b", 1, "5", "a gift")).await));
        let message = "This correction by +10 points was made before, the balance is 15.".to_owned();
        let again = page.correct(press("cat", "a", 0, "10", "a gift")).await;
        assert_eq!(again, InvokeOutcome::NoOp { message });

        for other in [
            press("cat", "a", 2, "11", "a gift"),
            press("cat", "a", 2, "10", "another"),
            press("bob", "a", 0, "10", "a gift"),
        ] {
            assert_eq!(page.admin.invoke(other).await.unwrap_err().status, Status::Conflict);
        }
        assert_eq!(page.movements("cat", None).await.0.len(), 2);
        assert_eq!(page.movements("bob", None).await.0.len(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_deleted_account_is_told_apart_and_takes_no_correction() {
    on_page(async |page| {
        let (values, _) = page.shown("cat").await;
        assert_eq!((&*values[0], &*values[4]), ("0", NEVER));
        assert!(is_ok(&page.correct(press("cat", "a", 0, "10", "a gift")).await));

        // The account goes while the operator presses.
        let mut deletion = page.pool.begin().await.unwrap();
        clear_points(&mut deletion, "cat").await.unwrap();
        let (late, ()) = tokio::join!(page.admin.invoke(press("cat", "b", 1, "10", "a gift")), async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            deletion.commit().await.unwrap();
        });
        assert!(is_deleted(late));
        // Neither the form of before nor one that saw nothing.
        for (form, seen) in [("a", 0), ("c", 0)] {
            let refused = page.admin.invoke(press("cat", form, seen, "10", "a gift")).await;
            assert!(is_deleted(refused));
        }
        assert!(is_deleted(page.prepare("cat").await));
        assert_eq!(page.shown("cat").await, (Vec::new(), String::new()));
        assert_eq!(page.movements("cat", None).await.0.len(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_correction_works_while_points_are_off_or_their_settings_broken() {
    on_page(async |page| {
        assert_eq!(page.shown("cat").await.1, OFF);
        assert!(is_ok(&page.correct(press("cat", "a", 0, "10", "a gift")).await));
        let mut conn = page.pool.acquire().await.unwrap();
        store(&mut conn, &serde_json::json!("nothing like settings")).await;
        assert!(is_ok(&page.correct(press("cat", "b", 1, "10", "a gift")).await));
        let (values, _) = page.shown("cat").await;
        assert_eq!((&*values[0], &*values[2]), ("20", "the stored settings make no sense"));
    })
    .await;
}

#[tokio::test]
async fn the_movements_come_in_pages() {
    on_page(async |page| {
        sqlx::query(
            "INSERT INTO loyalty.movements (key, user_id, kind, points) \
             SELECT n::text, 'cat', 'spent', -n FROM generate_series(1, $1) n",
        )
        .bind(PAGE_SIZE as i32 + 1)
        .execute(&page.pool)
        .await
        .unwrap();
        let (first, next) = page.movements("cat", None).await;
        assert_eq!((first.len() as i64, &*first[0][1]), (PAGE_SIZE, "-51"));
        assert!(next.is_some());
        let (second, next) = page.movements("cat", next).await;
        assert_eq!((second.len(), &*second[0][1], next), (1, "-1", None));
    })
    .await;
}

#[tokio::test]
async fn a_correction_that_makes_no_sense_never_reaches_the_database() {
    let admin = LoyaltyAdmin::new(dead_service().pool);
    let long = "ł".repeat(MAX_REASON_CHARS + 1);
    for (points, reason, field) in [
        ("0", "a gift", FIELD_POINTS),
        ("", "a gift", FIELD_POINTS),
        ("1.5", "a gift", FIELD_POINTS),
        ("1000001", "a gift", FIELD_POINTS),
        ("-1000001", "a gift", FIELD_POINTS),
        ("1", " ", FIELD_REASON),
        ("1", &long, FIELD_REASON),
    ] {
        match admin.invoke(press("cat", "a", 0, points, reason)).await.unwrap() {
            InvokeOutcome::FieldErrors(errors) => assert!(errors.keys().eq([field]), "{errors:?}"),
            other => panic!("{points:?} and {reason:?} gave {other:?}"),
        }
    }
    let good = || press("cat", "a", 0, "-1000000", &long[..MAX_REASON_CHARS * 2]);
    let mut calls = [good(), good(), good()];
    calls[0].entity = entity("order", "cat");
    calls[1].expected_revision = None;
    calls[2].request_id = None;
    for call in calls {
        assert_eq!(admin.invoke(call).await.unwrap_err().status, Status::Invalid);
    }
    assert_eq!(admin.invoke(good()).await.unwrap_err().status, Status::Unavailable);
}
