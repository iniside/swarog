use accountsapi::UserContact;
use bus::{Delivery, TxHandler as _};
use companiesapi::{
    AcceptedInvitation, EMAIL_NOT_VERIFIED, MAX_COMPANIES_PER_BUYER, OTHER_EMAIL_INVITED, TOO_MANY_COMPANIES,
};

use super::*;
use crate::purge::{purge_person, InvitationSweepHandler, KEEP_ADDRESS_DAYS, ROWS_PER_FIRE};
use crate::test_support::{change, remove};

impl Kit {
    /// Invites and answers the token in the mail.
    async fn token(&self, asked: Asked) -> String {
        self.invite(asked).await.unwrap();
        token_in(self.mails().await.last().unwrap()).to_owned()
    }

    /// A new account with this contact email.
    async fn account(&self, email: &str, verified: bool) -> String {
        let user = uuid(&self.pool).await;
        let contact = UserContact::Address {
            email: email.into(),
            verified,
            language: String::new(),
            guest: None,
        };
        self.accounts.contacts.lock().unwrap().insert(user.clone(), contact);
        user
    }

    async fn role_of(&self, user: &str) -> Option<CompanyRole> {
        self.svc.find_role(user, &self.company).await.unwrap()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }

    async fn fired(&self, name: &str) {
        let mut tx = self.pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "companies-test",
            tx: AnyTx::new(&mut *tx),
        };
        let payload = serde_json::to_vec(&schedulerevents::Fired { name: name.into() }).unwrap();
        InvitationSweepHandler.call(delivery, payload).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn dead() -> (Status, String) {
    (Status::NotFound, NO_INVITATION.into())
}

#[tokio::test]
async fn an_invited_person_comes_in_once_with_the_role_the_name_and_the_limit() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let limit = OrderLimit {
        amount: 500,
        currency: "PLN".into(),
    };
    let token = kit
        .token(Asked {
            order_limit: Some(limit.clone()),
            ..asked(ANN)
        })
        .await;
    let offered = kit.svc.look_at_invitation(token.clone()).await.unwrap();
    assert_eq!(
        (offered.company_name.as_str(), offered.role),
        ("Alfa", CompanyRole::Buyer)
    );
    assert_eq!(offered.expires_at, kit.open().await[0].expires_at);
    let told = serde_json::to_string(&offered).unwrap();
    assert!(!told.contains("Ann") && !told.contains(ANN), "{told}");

    let ann = kit.account(" ANN@Mail.example", true).await;
    let nobody = kit.svc.accept_invitation(Identity::default(), token.clone()).await;
    assert_eq!(nobody.unwrap_err().status, Status::Invalid);
    let who = Identity::user(ann.clone());
    let accepted = kit.svc.accept_invitation(who, token.clone()).await.unwrap();
    let joined = AcceptedInvitation {
        company_id: kit.company.clone(),
        company_name: "Alfa".into(),
        role: CompanyRole::Buyer,
        joined: true,
    };
    assert_eq!(accepted, joined);
    let company = kit.svc.find_for_buyer(&ann, &kit.company).await.unwrap().unwrap();
    assert_eq!(company.order_limit, Some(limit));
    let name: String = sqlx::query_scalar("SELECT name FROM companies.people() WHERE user_id = $1")
        .bind(&ann)
        .fetch_one(&kit.pool)
        .await
        .unwrap();
    assert_eq!(name, "Ann");
    assert_eq!(kit.open().await, []);

    assert_eq!(word(kit.svc.look(&token).await), dead());
    let other = kit.account(ANN, true).await;
    assert_eq!(word(kit.svc.accept(&other, &token).await), dead());
    let again = kit.svc.accept(&ann, &token).await.unwrap();
    assert_eq!(
        again,
        AcceptedInvitation {
            joined: false,
            ..joined
        }
    );
    let mut conn = kit.pool.acquire().await.unwrap();
    assert_eq!(remove(&mut conn, &kit.company, &ann, None).await, "removed");
    drop(conn);
    assert_eq!(
        word(kit.svc.accept(&ann, &token).await),
        dead(),
        "it opens nothing again"
    );
    assert_eq!((kit.role_of(&ann).await, kit.role_of(&other).await), (None, None));
    kit.done().await;
}

#[tokio::test]
async fn an_invitation_that_is_not_open_lets_nobody_in() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let ann = kit.account(ANN, true).await;
    let refused = async |token: &str, why: &str| {
        assert_eq!(word(kit.svc.look(token).await), dead(), "{why}");
        assert_eq!(word(kit.svc.accept(&ann, token).await), dead(), "{why}");
    };
    for text in ["", "a", "\0", &"a".repeat(TOKEN_BYTES), &"ą".repeat(TOKEN_BYTES)] {
        refused(text, "unknown").await;
    }
    let first = kit.token(asked(ANN)).await;
    let second = kit.token(asked(ANN)).await;
    refused(&first, "replaced").await;
    let id = kit.open().await[0].id.clone();
    kit.svc.withdraw(&kit.boss, &kit.company, &id).await.unwrap();
    refused(&second, "withdrawn").await;

    let third = kit.token(asked(ANN)).await;
    kit.run("UPDATE companies.invitations SET expires_at = now() WHERE ended_at IS NULL")
        .await;
    refused(&third, "ran out").await;
    kit.run("DELETE FROM companies.mail_quotas").await;

    let last = kit.token(asked(ANN)).await;
    let mut conn = kit.pool.acquire().await.unwrap();
    let demoted = change(&mut conn, &kit.company, &kit.boss, Some("buyer"), None, None).await;
    assert_eq!(demoted, "changed");
    refused(&last, "the sender is no manager").await;
    let restored = change(&mut conn, &kit.company, &kit.boss, Some("manager"), None, None).await;
    assert_eq!(restored, "changed");
    drop(conn);
    kit.run("UPDATE companies.companies SET active = false").await;
    refused(&last, "the company is off").await;
    kit.run("UPDATE companies.companies SET active = true").await;
    assert!(kit.svc.accept(&ann, &last).await.unwrap().joined);
    kit.done().await;
}

#[tokio::test]
async fn only_the_verified_invited_email_is_let_in_and_a_refusal_leaves_the_invitation_open() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let token = kit.token(asked(ANN)).await;
    let open = kit.open().await;
    let not_verified = (Status::Forbidden, EMAIL_NOT_VERIFIED.to_owned());
    for (email, verified, want) in [
        (
            "bob@mail.example",
            true,
            (Status::Forbidden, OTHER_EMAIL_INVITED.to_owned()),
        ),
        (ANN, false, not_verified.clone()),
        ("bob@mail.example", false, not_verified.clone()),
    ] {
        let user = kit.account(email, verified).await;
        let refused = kit.svc.accept(&user, &token).await;
        assert!(!format!("{refused:?}").contains(ANN));
        assert_eq!(word(refused), want, "{email} {verified}");
        assert_eq!(kit.role_of(&user).await, None);
    }
    let without = uuid(&kit.pool).await;
    assert_eq!(word(kit.svc.accept(&without, &token).await), not_verified);

    let ann = kit.account(ANN, true).await;
    for status in [Status::Unavailable, Status::NotFound] {
        *kit.accounts.fails.lock().unwrap() = Some(status);
        let answer = kit.svc.accept(&ann, &token).await.unwrap_err();
        assert_eq!(answer.status, Status::Unavailable, "{status:?} is no answer");
    }
    *kit.accounts.fails.lock().unwrap() = None;
    assert_eq!(kit.open().await, open);
    assert!(kit.svc.accept(&ann, &token).await.unwrap().joined);
    kit.done().await;
}

#[tokio::test]
async fn somebody_in_the_company_already_keeps_their_role_and_the_invitation_ends() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let ann = kit.account(ANN, true).await;
    let mut conn = kit.pool.acquire().await.unwrap();
    assert_eq!(add(&mut conn, &kit.company, &ann, "accountant", "Anna").await, "added");
    drop(conn);
    let limit = OrderLimit {
        amount: 500,
        currency: "PLN".into(),
    };
    let token = kit
        .token(Asked {
            order_limit: Some(limit),
            ..asked(ANN)
        })
        .await;
    let answer = kit.svc.accept(&ann, &token).await.unwrap();
    assert_eq!((answer.role, answer.joined), (CompanyRole::Accountant, false));
    assert_eq!(kit.role_of(&ann).await, Some(CompanyRole::Accountant));
    assert_eq!(kit.count("SELECT count(*) FROM companies.buyer_limits").await, 0);
    assert_eq!(kit.open().await, []);
    kit.done().await;
}

#[tokio::test]
async fn a_full_account_and_a_full_company_are_refused_and_the_last_place_is_the_invited_ones() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let ann = kit.account(ANN, true).await;
    let token = kit.token(asked(ANN)).await;
    let open = kit.open().await;
    sqlx::query(
        "WITH made AS (INSERT INTO companies.companies \
            (name, tax_number, line1, line2, postal_code, city, country, active) \
         SELECT 'Full', lpad(n::text, 10, '0'), 'a', '', 'a', 'a', 'PL', true FROM generate_series(1, $2) n \
         RETURNING id) \
         INSERT INTO companies.accountants (company_id, user_id) SELECT id, $1 FROM made",
    )
    .bind(&ann)
    .bind(MAX_COMPANIES_PER_BUYER)
    .execute(&kit.pool)
    .await
    .unwrap();
    let full = word(kit.svc.accept(&ann, &token).await);
    assert_eq!(full, (Status::Conflict, TOO_MANY_COMPANIES.into()));
    kit.run("DELETE FROM companies.accountants").await;

    // The manager and these leave one place, and one more, as an older process adds it, none.
    let crowd = "INSERT INTO companies.accountants (company_id, user_id) \
                 SELECT $1, gen_random_uuid()::text FROM generate_series(1, $2)";
    for more in [MAX_PEOPLE_PER_COMPANY - 2, 1] {
        sqlx::query(crowd)
            .bind(&kit.company)
            .bind(more)
            .execute(&kit.pool)
            .await
            .unwrap();
    }
    let full = word(kit.svc.accept(&ann, &token).await);
    assert_eq!(full, (Status::Conflict, COMPANY_FULL.into()));
    assert_eq!((kit.open().await, kit.role_of(&ann).await), (open, None));
    kit.run("DELETE FROM companies.accountants WHERE user_id = (SELECT max(user_id) FROM companies.accountants)")
        .await;
    assert!(kit.svc.accept(&ann, &token).await.unwrap().joined);
    kit.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_acceptances_at_once_one_lets_in() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let token = kit.token(asked(ANN)).await;
    let (one, two) = (kit.account(ANN, true).await, kit.account(ANN, true).await);
    let mut holder = kit.pool.begin().await.unwrap();
    sqlx::query("SELECT companies.lock_company($1)")
        .bind(&kit.company)
        .execute(&mut *holder)
        .await
        .unwrap();
    let release = async {
        both_wait(&kit.pool).await;
        holder.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(kit.svc.accept(&one, &token), kit.svc.accept(&two, &token), release);
    let (done, refused): (Vec<_>, Vec<_>) = [first, second].into_iter().partition(Result::is_ok);
    assert_eq!((done.len(), refused.len()), (1, 1));
    assert!(refused.into_iter().all(|answer| word(answer) == dead()));
    let people = "SELECT count(*) FROM companies.people() WHERE role = 'buyer'";
    assert_eq!(kit.count(people).await, 1);
    kit.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_deleted_meanwhile_does_not_come_in_and_one_deleted_later_takes_its_address() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let gone = kit.account(ANN, true).await;
    let token = kit.token(asked(ANN)).await;
    let mut deletion = kit.pool.begin().await.unwrap();
    purge_person(&mut deletion, &gone).await.unwrap();
    let release = async {
        someone_waits(&mut deletion).await;
        deletion.commit().await.unwrap();
    };
    let (late, ()) = tokio::join!(kit.svc.accept(&gone, &token), release);
    assert_eq!(word(late), (Status::Forbidden, EMAIL_NOT_VERIFIED.into()));
    assert_eq!((kit.role_of(&gone).await, kit.open().await.len()), (None, 1));

    let ann = kit.account(ANN, true).await;
    kit.svc.accept(&ann, &token).await.unwrap();
    let bob = kit.account("bob@mail.example", true).await;
    let other = kit.token(asked("bob@mail.example")).await;
    kit.svc.accept(&bob, &other).await.unwrap();
    let mut conn = kit.pool.acquire().await.unwrap();
    purge_person(&mut conn, &ann).await.unwrap();
    drop(conn);
    let left: Vec<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT email, name FROM companies.invitations ORDER BY invited_at")
            .fetch_all(&kit.pool)
            .await
            .unwrap();
    assert_eq!(
        left,
        [(None, None), (Some("bob@mail.example".into()), Some("Ann".into()))]
    );
    assert_eq!(kit.role_of(&ann).await, None);
    kit.done().await;
}

/// Each row says in its role what is to become of it: a manager's stays, a buyer's is cleared.
#[tokio::test]
async fn a_purge_fire_clears_the_addresses_of_old_invitations_and_the_counts_that_are_over() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    sqlx::query(
        "INSERT INTO companies.invitations \
            (company_id, email, name, role, invited_by, token_digest, expires_at, ended_at, ended_as) \
         SELECT $1, n || '@mail.example', 'Ann', role, 'x', sha256(n::text::bytea), now() + expires, now() + ended, how \
           FROM (VALUES (1, 'manager', interval '1 day', NULL::interval, NULL), \
                        (2, 'manager', '-29 days', NULL, NULL), \
                        (3, 'manager', '-40 days', '-29 days', 'accepted'), \
                        (4, 'buyer', '-30 days', NULL, NULL), \
                        (5, 'buyer', '-20 days', '-30 days', 'accepted'), \
                        (6, 'buyer', '-20 days', '-31 days', 'withdrawn')) v (n, role, expires, ended, how)",
    )
    .bind(&kit.company)
    .execute(&kit.pool)
    .await
    .unwrap();
    assert_eq!(KEEP_ADDRESS_DAYS, 30);
    kit.run(
        "INSERT INTO companies.mail_quotas VALUES ('\\x01', now() - interval '23 hours', 3), \
                                                  ('\\x02', now() - interval '24 hours', 3)",
    )
    .await;
    let kept = "SELECT count(*) FROM companies.invitations WHERE email IS NOT NULL AND name IS NOT NULL";
    kit.fired("some-other-schedule").await;
    assert_eq!(kit.count(kept).await, 6);

    kit.fired(schedulerevents::schedule_names::USER_PURGE).await;
    let wrong = "SELECT count(*) FROM companies.invitations \
                  WHERE (role = 'manager') <> (email IS NOT NULL AND name IS NOT NULL) \
                     OR (role = 'buyer' AND ended_as IS NULL)";
    assert_eq!((kit.count(kept).await, kit.count(wrong).await), (3, 0));
    let counts = "SELECT count(*) FROM companies.mail_quotas";
    let running = "SELECT count(*) FROM companies.mail_quotas WHERE key = '\\x01'";
    assert_eq!((kit.count(counts).await, kit.count(running).await), (1, 1));

    sqlx::query(
        "INSERT INTO companies.mail_quotas \
         SELECT sha256(n::text::bytea), now() - interval '2 days', 1 FROM generate_series(1, $1) n",
    )
    .bind(ROWS_PER_FIRE + 1)
    .execute(&kit.pool)
    .await
    .unwrap();
    for left in [2, 1] {
        kit.fired(schedulerevents::schedule_names::USER_PURGE).await;
        assert_eq!(kit.count(counts).await, left);
    }
    kit.done().await;
}
