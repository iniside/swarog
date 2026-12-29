//! Probes for `tools/conformance`: each drives the module against a pool that cannot connect and without `accounts`.

use giftcardsapi::Cards;
use opsapi::{Error, Identity, Status};

use crate::reading::MALFORMED_CURSOR;
use crate::Service;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

fn dead_service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service {
        pool,
        contacts: Default::default(),
    }
}

fn refusal<T>(asked: impl AsyncFnOnce(Service) -> Result<T, Error>) -> Option<Error> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    rt.block_on(async { asked(dead_service()).await }).err()
}

/// Whether `card_history` refuses a cursor of `len` bytes for its length. No cursor of a page is as long as the cap, so
/// one at the cap is refused too, as malformed, and the message tells the two apart.
#[doc(hidden)]
pub fn conformance_cursor_rejected(len: usize) -> bool {
    let refused = refusal(async |svc: Service| {
        svc.card_history(Identity::user("a-person"), String::new(), "1".repeat(len), 0)
            .await
    });
    refused.is_some_and(|e| e.status == Status::Invalid && e.msg != MALFORMED_CURSOR)
}

/// Whether `add_card` refuses a code of `len` bytes for its length. At the cap it goes on to `accounts`, which is not
/// there.
#[doc(hidden)]
pub fn conformance_code_rejected(len: usize) -> bool {
    let refused = refusal(async |svc: Service| svc.add_card(Identity::user("a-person"), "A".repeat(len)).await);
    refused.is_some_and(|e| e.status == Status::Invalid)
}

/// The cards of a person, asked while the database is away: an error, never "switched off" or "no cards".
#[doc(hidden)]
pub async fn conformance_database_outage() -> Result<(), Error> {
    dead_service().my_cards(Identity::user("a-person")).await.map(drop)
}
