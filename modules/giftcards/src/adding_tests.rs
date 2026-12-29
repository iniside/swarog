use accountsapi::UserContact;
use giftcardsapi::{
    CardState, Cards, GUEST_ACCOUNT, MAX_CARDS_PER_ACCOUNT, NO_SUCH_CODE, SWITCHED_OFF, TOO_MANY_CARDS,
    TOO_MANY_WRONG_CODES, WRONG_CODES_PER_HOUR,
};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;

use crate::code::Code;
use crate::test_support::{
    add, balance, coded, contact, mine, movement, on_own_database, owned, run, service_of, switch, word, ANN, BOB,
};

const BLOCK: &str = "UPDATE giftcards.cards SET blocked_at = now() WHERE id = $1";

async fn tries(pool: &PgPool, user: &str) -> i32 {
    let tries = sqlx::query_scalar("SELECT tries FROM giftcards.wrong_codes WHERE user_id = $1")
        .bind(user)
        .fetch_optional(pool)
        .await
        .unwrap();
    tries.unwrap_or(0)
}

#[tokio::test]
async fn a_code_gives_the_card_for_good_and_then_opens_nothing_for_anybody_else() {
    on_own_database(async |pool| {
        let (id, code) = coded(&pool, "a", 5_000).await;
        let typed = format!(" {} ", code.to_lowercase().replace('-', " "));
        let added = add(&pool, ANN, &typed).await.unwrap();
        assert!(added.added);
        assert_eq!((added.card.id.as_str(), added.card.balance), (id.as_str(), 5_000));
        let again = add(&pool, ANN, &code).await.unwrap();
        assert_eq!((again.added, &again.card), (false, &added.card));
        assert_eq!(tries(&pool, ANN).await, 0);

        assert_eq!(word(add(&pool, BOB, &code).await), NO_SUCH_CODE);
        assert_eq!(mine(&pool, ANN).await, [added.card]);
        assert_eq!(mine(&pool, BOB).await, []);
    })
    .await;
}

#[tokio::test]
async fn two_people_with_one_code_at_once_and_one_of_them_has_the_card() {
    on_own_database(async |pool| {
        for turn in 0..10 {
            let (id, code) = coded(&pool, &format!("card {turn}"), 5_000).await;
            let (ann, bob) = tokio::join!(add(&pool, ANN, &code), add(&pool, BOB, &code));
            let (card, refused) = match (ann, bob) {
                (Ok(card), refused @ Err(_)) | (refused @ Err(_), Ok(card)) => (card, refused),
                both => panic!("{both:?}"),
            };
            assert!(card.added);
            assert_eq!(card.card.id, id);
            assert_eq!(word(refused), NO_SUCH_CODE);
            // Neither runs out of tries before the last turn.
            sqlx::query("DELETE FROM giftcards.wrong_codes")
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(mine(&pool, ANN).await.len() + mine(&pool, BOB).await.len(), 10);
    })
    .await;
}

/// Three come at once when one is left, and the count of the hour is not outrun.
#[tokio::test]
async fn after_the_wrong_codes_of_an_hour_no_code_is_looked_at_until_it_is_over() {
    on_own_database(async |pool| {
        let (_, good) = coded(&pool, "a", 5_000).await;
        for turn in 1..WRONG_CODES_PER_HOUR {
            let wrong = match turn % 2 {
                0 => Code::random().text(),
                _ => "not a code at all".into(),
            };
            let refused = add(&pool, ANN, &wrong).await.unwrap_err();
            assert_eq!(refused.status, Status::Invalid);
            assert_eq!(word::<()>(Err(refused)), NO_SUCH_CODE);
            assert_eq!(tries(&pool, ANN).await, turn);
        }
        let wrong = Code::random().text();
        let at_once = tokio::join!(
            add(&pool, ANN, &wrong),
            add(&pool, ANN, &wrong),
            add(&pool, ANN, &wrong)
        );
        let mut answers = [word(at_once.0), word(at_once.1), word(at_once.2)];
        answers.sort();
        assert_eq!(answers, [NO_SUCH_CODE, TOO_MANY_WRONG_CODES, TOO_MANY_WRONG_CODES]);
        assert_eq!(tries(&pool, ANN).await, WRONG_CODES_PER_HOUR);

        let refused = add(&pool, ANN, &good).await.unwrap_err();
        assert_eq!(refused.status, Status::Conflict);
        assert_eq!(word::<()>(Err(refused)), TOO_MANY_WRONG_CODES);
        assert_eq!(word(add(&pool, BOB, "wrong").await), NO_SUCH_CODE, "counted by itself");

        let back = "UPDATE giftcards.wrong_codes SET window_started_at = now() - interval '1 hour' WHERE user_id = $1";
        run(&pool, back, ANN).await;
        assert_eq!(word(add(&pool, ANN, "wrong").await), NO_SUCH_CODE);
        assert_eq!(tries(&pool, ANN).await, 1, "a new hour");
        assert!(add(&pool, ANN, &good).await.unwrap().added);
    })
    .await;
}

#[tokio::test]
async fn the_code_of_a_stopped_card_is_as_wrong_as_any_other() {
    on_own_database(async |pool| {
        let (blocked, code) = coded(&pool, "a", 5_000).await;
        run(&pool, BLOCK, &blocked).await;
        let refused = async |code: &str| {
            let refused = add(&pool, ANN, code).await.unwrap_err();
            (refused.status, refused.msg)
        };
        let of_nothing = refused(&Code::random().text()).await;
        assert_eq!(refused(&code).await, of_nothing);
        assert_eq!(balance(&pool, &blocked).await, 5_000);
        run(
            &pool,
            "UPDATE giftcards.cards SET blocked_at = NULL WHERE id = $1",
            &blocked,
        )
        .await;
        assert!(add(&pool, ANN, &code).await.unwrap().added);
        // Its owner still sees it, with what is on it.
        run(&pool, BLOCK, &blocked).await;
        let again = add(&pool, ANN, &code).await.unwrap();
        assert_eq!(
            (again.added, again.card.state, again.card.balance),
            (false, CardState::Blocked, 5_000)
        );

        let (closed, code) = coded(&pool, "b", 5_000).await;
        run(
            &pool,
            "UPDATE giftcards.cards SET closed_at = now() WHERE id = $1",
            &closed,
        )
        .await;
        assert_eq!(refused(&code).await, of_nothing);
        assert_eq!(tries(&pool, ANN).await, 3);
    })
    .await;
}

#[tokio::test]
async fn an_account_full_of_cards_adds_one_once_another_is_used_up() {
    on_own_database(async |pool| {
        let last = owned(&pool, "last", ANN, 700).await;
        sqlx::query(
            "SELECT giftcards.make_card('card/' || n, $1, NULL, 'issued', 'PLN', 700, NULL, NULL) \
               FROM generate_series(2, $2) n",
        )
        .bind(ANN)
        .bind(MAX_CARDS_PER_ACCOUNT)
        .execute(&pool)
        .await
        .unwrap();
        let (_, code) = coded(&pool, "a", 5_000).await;
        assert_eq!(word(add(&pool, ANN, &code).await), TOO_MANY_CARDS);
        assert_eq!(tries(&pool, ANN).await, 0, "the code is no wrong one");
        assert!(movement(&pool, &last, "all of it", -700, None).await);
        assert!(add(&pool, ANN, &code).await.unwrap().added);
    })
    .await;
}

#[tokio::test]
async fn nothing_is_added_or_counted_while_gift_cards_are_off() {
    on_own_database(async |pool| {
        let (_, code) = coded(&pool, "a", 5_000).await;
        switch(&pool, false).await;
        for typed in [code.as_str(), "wrong"] {
            assert_eq!(word(add(&pool, ANN, typed).await), SWITCHED_OFF);
        }
        assert_eq!(tries(&pool, ANN).await, 0);
        switch(&pool, true).await;
        assert!(add(&pool, ANN, &code).await.unwrap().added);
    })
    .await;
}

/// Who is surely no guest is not asked for a proven address; everybody else adds nothing and learns nothing of the code.
#[tokio::test]
async fn a_guest_adds_no_card_and_nobody_does_while_accounts_cannot_say_who_is_one() {
    on_own_database(async |pool| {
        let (_, code) = coded(&pool, "a", 5_000).await;
        let old_accounts = Err(Error::not_found("unknown method"));
        for (answer, status, starts) in [
            (Ok(contact(Some(true))), Status::Forbidden, GUEST_ACCOUNT),
            (Ok(UserContact::NoAddress), Status::Forbidden, GUEST_ACCOUNT),
            (Ok(contact(None)), Status::Unavailable, "the account cannot be checked"),
            (old_accounts, Status::Unavailable, "the account cannot be checked"),
        ] {
            let svc = service_of(&pool, answer);
            for typed in [code.as_str(), "wrong"] {
                let refused = svc.add_card(Identity::user(ANN), typed.into()).await.unwrap_err();
                assert_eq!(refused.status, status);
                assert!(refused.msg.starts_with(starts), "{refused:?}");
            }
        }
        assert_eq!(tries(&pool, ANN).await, 0);
        assert!(add(&pool, ANN, &code).await.unwrap().added);
    })
    .await;
}
