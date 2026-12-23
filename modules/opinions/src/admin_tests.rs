use opinionsapi::{MyReview, ReviewDraft, SentState};
use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::purge::plant_purged_user;
use crate::test_support::{draft, drop_database, kit, own_database, Kit};
use crate::tests::{forget, uuid};

/// One operator's portal over the kit's service.
struct Desk {
    k: Kit,
    admin: OpinionsAdmin,
}

/// What a test compares after a move: the author's view and the product's totals.
type Seen = (Option<MyReview>, Option<([i64; 5], i64)>);

async fn desk(pool: &sqlx::PgPool) -> Desk {
    let k = kit(pool).await;
    let admin = OpinionsAdmin::new(k.svc.clone());
    Desk { k, admin }
}

impl Desk {
    /// The form of a move as the portal opens it, checked as the portal checks it.
    async fn form(&self, what: ReviewMove, review: &str) -> Result<FormSpec, Error> {
        let call = PrepareCall {
            module: MODULE.into(),
            action: action_of(what).into(),
            entity: None,
            item: Some(review.into()),
            items: Vec::new(),
            operator: "ola".into(),
        };
        match self.admin.prepare(call).await? {
            Then::Form(form) => {
                assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
                Ok(form)
            }
            other => panic!("expected a form, got {other:?}"),
        }
    }

    async fn press(
        &self,
        what: ReviewMove,
        review: &str,
        form: &FormSpec,
        words: Option<&str>,
    ) -> Result<InvokeOutcome, Error> {
        self.admin.invoke(submit(what, review, form, words)).await
    }

    /// Opens the form and submits it at once.
    async fn made(&self, what: ReviewMove, review: &str, words: Option<&str>) {
        let form = self.form(what, review).await.unwrap();
        let outcome = self.press(what, review, &form, words).await.unwrap();
        assert!(is_done(&outcome), "{what:?}: {outcome:?}");
    }

    async fn seen(&self, user: &str, product: &str) -> Seen {
        (self.k.mine(user, product).await, self.k.totals(product).await)
    }

    async fn queue(&self, search: &str, tab: Option<&str>, cursor: Option<String>) -> WorkQueue {
        let query = PanelQuery {
            module: MODULE.into(),
            contribution: QUEUE.into(),
            entity: None,
            search: Some(search.into()),
            cursor,
            before: None,
            queue_state: tab.map(String::from),
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        };
        match self.admin.panel(query).await.unwrap().primitive {
            Primitive::WorkQueue(q) => q,
            other => panic!("expected a work queue, got {other:?}"),
        }
    }

    /// A review that waits, of a new user and product.
    async fn waiting(&self, stars: i64) -> (String, String, String) {
        let (user, product) = self.k.buyer().await;
        self.k.save(&user, &product, draft(stars)).await.unwrap();
        let review = self.k.review_id(&user).await;
        (user, product, review)
    }

    /// Another user's review of the product, waiting.
    async fn another(&self, product: &str, stars: i64) -> (String, String) {
        let user = uuid(&self.k.pool).await;
        let received = (user.clone(), product.to_string());
        self.k.store.received.lock().unwrap().push(received);
        self.k.save(&user, product, draft(stars)).await.unwrap();
        let review = self.k.review_id(&user).await;
        (user, review)
    }

    async fn clean(&self, users: &[&str], product: &str) {
        for user in users {
            forget(&self.k.pool, user).await;
        }
        self.k.forget_product(product).await;
    }
}

fn submit(what: ReviewMove, review: &str, form: &FormSpec, words: Option<&str>) -> InvokeCall {
    let mut input = form.hidden.clone();
    for field in form.fields.iter().filter(|f| f.readonly) {
        input.insert(field.key.clone(), field.default.clone().unwrap());
    }
    input.extend(words.map(|w| (FIELD_TEXT.to_string(), w.to_string())));
    InvokeCall {
        module: MODULE.into(),
        action: action_of(what).into(),
        entity: Some(EntityRef {
            kind: REVIEW_KIND.into(),
            id: review.into(),
        }),
        input,
        expected_revision: form.revision,
        reason: None,
        operator: "ola".into(),
        item: Some(review.into()),
        items: Vec::new(),
        request_id: Some("r1".into()),
    }
}

fn is_done(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

fn conflict(answer: Result<InvokeOutcome, Error>) {
    let e = answer.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "{e:?}");
}

fn published_stars(mine: &Option<MyReview>) -> Option<i64> {
    mine.as_ref().unwrap().published.as_ref().map(|v| v.stars)
}

fn ids(q: &WorkQueue) -> Vec<&str> {
    q.items.iter().map(|i| i.id.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_totals_follow_every_move_and_an_accepted_edit_of_a_hidden_review_stays_hidden() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(1).await;
    assert_eq!(d.seen(&user, &product).await.1, None);

    d.made(ReviewMove::Accept, &review, None).await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert_eq!((published_stars(&mine), mine.unwrap().sent), (Some(1), None));
    assert_eq!(totals, Some(([1, 0, 0, 0, 0], 1)));

    d.k.save(&user, &product, draft(2)).await.unwrap();
    assert_eq!(
        d.seen(&user, &product).await.1,
        totals,
        "an edit that waits is not counted"
    );
    d.made(ReviewMove::Reject, &review, Some(" names a courier\r\nby name "))
        .await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert_eq!(published_stars(&mine), Some(1), "the version accepted before stays");
    let sent = mine.unwrap().sent.unwrap();
    assert_eq!(sent.state, SentState::Rejected);
    assert_eq!(sent.reason.as_deref(), Some("names a courier\nby name"));
    assert_eq!(totals, Some(([1, 0, 0, 0, 0], 1)));

    d.k.save(&user, &product, draft(3)).await.unwrap();
    d.made(ReviewMove::Accept, &review, None).await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert_eq!(published_stars(&mine), Some(3));
    assert_eq!(
        totals,
        Some(([0, 0, 1, 0, 0], 2)),
        "the edit took the place of the first version"
    );

    d.made(ReviewMove::Hide, &review, Some("an insult")).await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert!(mine.unwrap().hidden);
    assert_eq!(totals, Some(([0; 5], 3)));

    d.k.save(&user, &product, draft(4)).await.unwrap();
    d.made(ReviewMove::Accept, &review, None).await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert_eq!(published_stars(&mine), Some(4));
    assert!(mine.unwrap().hidden, "accepting does not show a hidden review");
    assert_eq!(totals, Some(([0; 5], 3)));

    let form = d.form(ReviewMove::Show, &review).await.unwrap();
    assert!(form.fields.iter().any(|f| f.default.as_deref() == Some("an insult")));
    d.made(ReviewMove::Show, &review, None).await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert!(!mine.unwrap().hidden);
    assert_eq!(totals, Some(([0, 0, 0, 1, 0], 4)));

    d.made(ReviewMove::Reply, &review, Some("Thank you")).await;
    assert_eq!(
        d.seen(&user, &product).await.0.unwrap().reply.as_deref(),
        Some("Thank you")
    );
    d.made(ReviewMove::RemoveReply, &review, None).await;
    let (mine, totals) = d.seen(&user, &product).await;
    assert_eq!(mine.unwrap().reply, None);
    assert_eq!(totals, Some(([0, 0, 0, 1, 0], 4)), "a reply has no stars");
    d.clean(&[&user], &product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_replaced_while_the_operator_looks_at_it_is_neither_accepted_nor_rejected() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(5).await;
    let accept = d.form(ReviewMove::Accept, &review).await.unwrap();
    let reject = d.form(ReviewMove::Reject, &review).await.unwrap();
    d.k.save(&user, &product, draft(1)).await.unwrap();
    let before = d.seen(&user, &product).await;
    assert_eq!(before.0.as_ref().unwrap().sent.as_ref().unwrap().content.version, 2);

    conflict(d.press(ReviewMove::Accept, &review, &accept, None).await);
    conflict(d.press(ReviewMove::Reject, &review, &reject, Some("no")).await);
    assert_eq!(
        d.seen(&user, &product).await,
        before,
        "nothing became public or was decided"
    );

    // A review deleted and written again starts its versions anew under another id.
    d.k.delete(&user, &product).await;
    d.k.save(&user, &product, draft(2)).await.unwrap();
    let gone = d.press(ReviewMove::Accept, &review, &accept, None).await.unwrap_err();
    assert_eq!(gone.status, Status::NotFound);
    assert_eq!(published_stars(&d.k.mine(&user, &product).await), None);
    d.clean(&[&user], &product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_operators_at_once_one_decides() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(5).await;
    type Press = (ReviewMove, Option<&'static str>);
    let pairs: [(Press, Press); 4] = [
        ((ReviewMove::Accept, None), (ReviewMove::Reject, Some("no"))),
        ((ReviewMove::Hide, Some("one")), (ReviewMove::Reply, Some("two"))),
        ((ReviewMove::Reply, Some("one")), (ReviewMove::Reply, Some("two"))),
        ((ReviewMove::RemoveReply, None), (ReviewMove::Reply, Some("three"))),
    ];
    for (round, (one, two)) in pairs.into_iter().enumerate() {
        if round == 1 {
            // The first round may have ended either way: publish what the author sends next.
            d.k.save(&user, &product, draft(4)).await.unwrap();
            d.made(ReviewMove::Accept, &review, None).await;
        }
        if round == 3 {
            d.made(ReviewMove::Reply, &review, Some("to remove")).await;
        }
        let forms = [
            d.form(one.0, &review).await.unwrap(),
            d.form(two.0, &review).await.unwrap(),
        ];
        let mut gate = pool.begin().await.unwrap();
        sqlx::query("SELECT opinions.lock_user($1)")
            .bind(&user)
            .execute(&mut *gate)
            .await
            .unwrap();
        let (x, y, ()) = tokio::join!(
            d.press(one.0, &review, &forms[0], one.1),
            d.press(two.0, &review, &forms[1], two.1),
            async {
                d.k.wait_parked(&user, 2, || false).await;
                gate.commit().await.unwrap();
            }
        );
        let (won, lost) = if x.is_ok() { (x, y) } else { (y, x) };
        assert!(is_done(&won.unwrap()), "round {round}");
        conflict(lost);
    }
    d.clean(&[&user], &product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_from_before_a_reply_was_removed_does_not_change_the_next_reply() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(5).await;
    let early = d.form(ReviewMove::Reply, &review).await.unwrap_err();
    assert_eq!(early.status, Status::Conflict, "there is nothing public to reply to");
    d.made(ReviewMove::Accept, &review, None).await;
    let revision = async || -> i64 {
        sqlx::query_scalar("SELECT revision FROM opinions.replies WHERE review_id = $1")
            .bind(&review)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    d.made(ReviewMove::Reply, &review, Some("first")).await;
    let first = revision().await;
    let old = d.form(ReviewMove::Reply, &review).await.unwrap();
    assert_eq!(old.fields.last().unwrap().default.as_deref(), Some("first"));
    let old_remove = d.form(ReviewMove::RemoveReply, &review).await.unwrap();

    d.made(ReviewMove::RemoveReply, &review, None).await;
    d.made(ReviewMove::Reply, &review, Some("second")).await;
    assert!(revision().await > first);
    conflict(d.press(ReviewMove::Reply, &review, &old, Some("late")).await);
    conflict(d.press(ReviewMove::RemoveReply, &review, &old_remove, None).await);
    assert_eq!(
        d.k.mine(&user, &product).await.unwrap().reply.as_deref(),
        Some("second")
    );
    d.clean(&[&user], &product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_to_a_hidden_review_is_kept_and_does_not_show_it() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(5).await;
    d.made(ReviewMove::Accept, &review, None).await;
    d.made(ReviewMove::Hide, &review, Some("under dispute")).await;
    let note = d.form(ReviewMove::Reply, &review).await.unwrap().note.unwrap();
    assert!(note.contains("The review is hidden"), "{note}");
    d.made(ReviewMove::Reply, &review, Some("We wrote to you")).await;
    let (mine, totals) = d.seen(&user, &product).await;
    let mine = mine.unwrap();
    assert_eq!((mine.hidden, mine.reply.as_deref()), (true, Some("We wrote to you")));
    assert_eq!(totals, Some(([0; 5], 2)));
    d.made(ReviewMove::Show, &review, None).await;
    let mine = d.k.mine(&user, &product).await.unwrap();
    assert_eq!((mine.hidden, mine.reply.as_deref()), (false, Some("We wrote to you")));
    d.clean(&[&user], &product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_stored_for_a_user_deleted_during_a_press() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let d = desk(&pool).await;
    for what in ReviewMove::ALL {
        let (user, product, review) = d.waiting(5).await;
        if !what.on_waiting() {
            d.made(ReviewMove::Accept, &review, None).await;
        }
        match what {
            ReviewMove::Show => d.made(ReviewMove::Hide, &review, Some("x")).await,
            ReviewMove::RemoveReply => d.made(ReviewMove::Reply, &review, Some("x")).await,
            _ => {}
        }
        let rows = async || -> String {
            sqlx::query_scalar(
                "SELECT concat_ws('/', to_jsonb(r), (SELECT jsonb_agg(v) FROM opinions.review_versions v WHERE v.review_id = r.id), \
                        (SELECT jsonb_agg(a) FROM opinions.replies a WHERE a.review_id = r.id), \
                        (SELECT jsonb_agg(m) FROM opinions.review_moves m WHERE m.review_id = r.id)) \
                   FROM opinions.reviews r WHERE r.id = $1",
            )
            .bind(&review)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let form = d.form(what, &review).await.unwrap();
        let (before, totals) = (rows().await, d.k.totals(&product).await);

        let mut deletion = pool.begin().await.unwrap();
        plant_purged_user(&mut deletion, &user).await.unwrap();
        let (outcome, ()) = tokio::join!(d.press(what, &review, &form, what.text().map(|_| "words")), async {
            d.k.wait_parked(&user, 1, || false).await;
            deletion.commit().await.unwrap();
        });
        assert!(matches!(outcome.unwrap(), InvokeOutcome::NoOp { .. }), "{what:?}");
        assert_eq!((rows().await, d.k.totals(&product).await), (before, totals), "{what:?}");
        assert!(d.queue(&review, None, None).await.items.is_empty());
        assert_eq!(d.form(what, &review).await.unwrap_err().status, Status::Conflict);
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_goes_by_arrival_with_the_waiting_first_and_the_stars_change_nothing() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (first, product, a) = d.waiting(5).await;
    let (second, b) = d.another(&product, 1).await;
    let (third, c) = d.another(&product, 3).await;
    let (fourth, e) = d.another(&product, 1).await;
    let q = d.queue(&product, None, None).await;
    assert_eq!((q.selected.as_str(), ids(&q)), (ALL, vec![&*a, &*b, &*c, &*e]));
    // But for the stars themselves and what the author wrote, the rows are the same.
    let look = |i: &QueueItem| -> Vec<(CellKind, Option<controlplane::Tone>, usize)> {
        i.cells.iter().map(|c| (c.kind, c.tone, c.more.len())).collect()
    };
    for item in &q.items {
        assert_eq!(item.cells.len(), q.columns.len());
        assert_eq!(
            (look(item), &item.state, &item.actions),
            (look(&q.items[0]), &q.items[0].state, &q.items[0].actions)
        );
    }
    assert_eq!(q.items[1].cells[0].value, "1 of 5");

    d.made(ReviewMove::Accept, &a, None).await;
    d.made(ReviewMove::Reject, &b, Some("no")).await;
    d.made(ReviewMove::Accept, &c, None).await;
    d.made(ReviewMove::Hide, &c, Some("no")).await;
    let q = d.queue(&product, None, None).await;
    assert_eq!(ids(&q), [&*e, &*a, &*b, &*c]);
    let sees: Vec<&str> = q.items.iter().map(|i| i.cells[6].value.as_str()).collect();
    assert_eq!(sees, ["nothing", "this version", "nothing", "nothing, hidden"]);
    let actions: Vec<Vec<&str>> = q
        .items
        .iter()
        .map(|i| i.actions.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        actions,
        [
            vec!["accept-review", "reject-review"],
            vec!["reply-review", "hide-review"],
            vec![],
            vec!["reply-review", "show-review"],
        ]
    );
    // An edit brings the review back to the end of those that wait, and the accepted version stays public.
    d.k.save(&first, &product, draft(2)).await.unwrap();
    for (tab, want) in [
        (ALL, vec![&*e, &*a, &*b, &*c]),
        ("waiting", vec![&*e, &*a]),
        ("published", vec![&*a]),
        ("rejected", vec![&*b]),
        ("hidden", vec![&*c]),
    ] {
        assert_eq!(ids(&d.queue(&product, Some(tab), None).await), want, "{tab}");
    }
    let unknown = PanelQuery {
        module: MODULE.into(),
        contribution: QUEUE.into(),
        entity: None,
        search: None,
        cursor: Some("1.x.y".into()),
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    };
    assert_eq!(d.admin.panel(unknown).await.unwrap_err().status, Status::Invalid);
    d.clean(&[&first, &second, &third, &fourth], &product).await;
}

fn product_cells(q: &WorkQueue) -> Vec<(&str, Vec<&str>)> {
    q.items
        .iter()
        .map(|i| {
            let cell = &i.cells[3];
            assert_eq!(cell.link, None, "the admin has no page of one product");
            (
                cell.value.as_str(),
                cell.more.iter().map(|c| c.value.as_str()).collect(),
            )
        })
        .collect()
}

/// Off sale or not; a product `store` leaves out keeps its id alone. One call for the whole page.
#[tokio::test(flavor = "multi_thread")]
async fn the_queue_names_each_product_by_its_title_beside_the_id() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (first, mug, a) = d.waiting(5).await;
    let (second, b) = d.another(&mug, 1).await;
    let (third, lamp, c) = d.waiting(4).await;
    let tag = uuid(&pool).await;
    for review in [&a, &b, &c] {
        sqlx::query("UPDATE opinions.review_versions SET signature = $2 WHERE review_id = $1")
            .bind(review)
            .bind(&tag)
            .execute(&pool)
            .await
            .unwrap();
    }
    d.k.store.titles.lock().unwrap().insert(mug.clone(), "Blue mug".into());
    d.k.store.off_sale.lock().unwrap().insert(mug.clone());
    d.k.store.unlisted.lock().unwrap().insert(lamp.clone());
    d.k.store.checked.lock().unwrap().clear();

    let q = d.queue(&tag, None, None).await;
    assert_eq!(ids(&q), [&*a, &*b, &*c]);
    let named = ("Blue mug", vec![&*mug]);
    assert_eq!(product_cells(&q), [named.clone(), named, (&*lamp, vec![])]);
    let mut asked = vec![mug.clone(), lamp.clone()];
    asked.sort();
    assert_eq!(*d.k.store.checked.lock().unwrap(), [asked]);

    d.clean(&[&first, &second], &mug).await;
    d.clean(&[&third], &lamp).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_shows_the_id_when_store_is_away_too_old_or_silent() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(5).await;
    for failure in [Some(Status::Unavailable), Some(Status::NotFound), None] {
        *d.k.store.check_fails.lock().unwrap() = failure;
        *d.k.store.check_silent.lock().unwrap() = failure.is_none();
        let q = d.queue(&product, None, None).await;
        assert_eq!(ids(&q), [&*review], "{failure:?}");
        assert_eq!(product_cells(&q), [(&*product, vec![])], "{failure:?}");
    }
    d.clean(&[&user], &product).await;
}

/// The last row of the first page is decided before the second is read: no review that waits is skipped.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_goes_on_from_its_place_when_its_last_review_was_decided() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(5).await;
    let mut users = vec![user];
    let mut reviews = vec![review];
    for _ in 0..PAGE_SIZE + 1 {
        let (user, review) = d.another(&product, 4).await;
        users.push(user);
        reviews.push(review);
    }
    let first = d.queue(&product, None, None).await;
    assert_eq!(ids(&first), reviews[..PAGE_SIZE]);
    d.made(ReviewMove::Accept, &reviews[PAGE_SIZE - 1], None).await;
    let second = d.queue(&product, None, first.page.next_cursor).await;
    assert_eq!(ids(&second)[..2], reviews[PAGE_SIZE..]);
    assert_eq!(second.page.next_cursor, None);
    let users: Vec<&str> = users.iter().map(String::as_str).collect();
    d.clean(&users, &product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_shows_the_whole_version_and_says_who_reads_the_text() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product) = d.k.buyer().await;
    // The longest text there is, in bytes over the cap on one input value.
    let long = "\u{1f600}".repeat(opinionsapi::MAX_REVIEW_TEXT_CHARS);
    let review = ReviewDraft {
        text: long.clone(),
        ..draft(1)
    };
    d.k.save(&user, &product, review).await.unwrap();
    let id = d.k.review_id(&user).await;
    let form = d.form(ReviewMove::Reject, &id).await.unwrap();
    let whole: String = form
        .fields
        .iter()
        .filter(|f| f.label.starts_with("Review"))
        .map(|f| f.default.clone().unwrap())
        .collect();
    assert!(whole == long, "the operator reads all of what is decided");
    let help = |form: &FormSpec| form.fields.last().unwrap().help.clone().unwrap();
    assert!(help(&form).contains("The author reads this reason"));
    d.made(ReviewMove::Accept, &id, None).await;
    let hide = d.form(ReviewMove::Hide, &id).await.unwrap();
    assert!(help(&hide).contains("The author reads this reason"));
    let reply = d.form(ReviewMove::Reply, &id).await.unwrap();
    assert!(help(&reply).contains("Public"));

    for (what, form) in [(ReviewMove::Hide, &hide), (ReviewMove::Reply, &reply)] {
        let too_long = "a".repeat(what.text().unwrap().1 + 1);
        for bad in ["", " \r\n ", "a\u{200b}b", "a\u{202e}b", "a\u{7}b", too_long.as_str()] {
            match d.press(what, &id, form, Some(bad)).await.unwrap() {
                InvokeOutcome::FieldErrors(errors) => assert!(errors.contains_key(FIELD_TEXT)),
                other => panic!("{what:?} {bad:?}: {other:?}"),
            }
        }
        let most = &too_long[1..];
        assert!(what.checked_text(most).unwrap().as_deref() == Some(most));
    }
    assert_eq!(d.k.mine(&user, &product).await.unwrap().reply, None);
    d.clean(&[&user], &product).await;
}

/// The portal writes the entity of a row as the target of the audit row, and a form's own reason and the
/// outcome's words into its detail.
#[tokio::test(flavor = "multi_thread")]
async fn the_audit_row_names_the_review_and_holds_none_of_the_texts() {
    let Some(pool) = test_pool().await else { return };
    let d = desk(&pool).await;
    let (user, product, review) = d.waiting(1).await;
    let target = d.queue(&review, None, None).await.items.remove(0).entity.unwrap();
    assert_eq!(
        (target.kind.as_str(), target.id.as_str()),
        (REVIEW_KIND, review.as_str())
    );

    let form = d.form(ReviewMove::Accept, &review).await.unwrap();
    let mut mislabelled = submit(ReviewMove::Accept, &review, &form, None);
    mislabelled.entity.as_mut().unwrap().id = "another".into();
    assert_eq!(d.admin.invoke(mislabelled).await.unwrap_err().status, Status::Invalid);
    let mut unseen = submit(ReviewMove::Accept, &review, &form, None);
    unseen.expected_revision = None;
    assert_eq!(d.admin.invoke(unseen).await.unwrap_err().status, Status::Invalid);
    let mut unnamed = submit(ReviewMove::Accept, &review, &form, None);
    unnamed.input.remove(FIELD_VERSION);
    assert_eq!(d.admin.invoke(unnamed).await.unwrap_err().status, Status::Invalid);

    let private = ["text 1", "Ann", "operator words"];
    for (what, words) in [
        (ReviewMove::Accept, None),
        (ReviewMove::Reply, Some("operator words")),
        (ReviewMove::Hide, Some("operator words")),
        (ReviewMove::Show, None),
        (ReviewMove::RemoveReply, None),
    ] {
        let form = d.form(what, &review).await.unwrap();
        assert_eq!(form.reason, ReasonReq::None, "{what:?}");
        let ok = format!("{:?}", d.press(what, &review, &form, words).await.unwrap());
        let refused = d.press(what, &review, &form, words).await.unwrap_err();
        for said in [ok, refused.msg] {
            assert!(private.iter().all(|p| !said.contains(p)), "{what:?}: {said}");
        }
    }
    d.clean(&[&user], &product).await;
}
