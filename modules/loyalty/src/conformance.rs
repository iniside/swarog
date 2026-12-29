//! Probes for `tools/conformance`: each drives the module against a pool that cannot connect.

use std::collections::BTreeMap;

use controlplane::{InvokeCall, Provider};
use loyaltyapi::Points;
use opsapi::{Error, Identity, Status};

use crate::admin::{LoyaltyAdmin, CHANGE, FIELD_DAYS, MODULE};
use crate::reading::MALFORMED_CURSOR;
use crate::Service;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

pub(crate) fn dead_service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service { pool }
}

/// Whether `my_history` refuses a cursor of `len` bytes for its length. No cursor of a page is as long as the cap, so
/// one at the cap is refused too, as malformed, and the message tells the two apart.
#[doc(hidden)]
pub fn conformance_cursor_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let asked = async {
        dead_service()
            .my_history(Identity::user("a-person"), "1".repeat(len), 0)
            .await
    };
    matches!(rt.block_on(asked), Err(e) if e.status == Status::Invalid && e.msg != MALFORMED_CURSOR)
}

/// Whether days of `len` bytes are refused as invalid.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let asked = async {
        let call = InvokeCall {
            module: MODULE.into(),
            action: CHANGE.into(),
            entity: None,
            input: BTreeMap::from([(FIELD_DAYS.to_owned(), "1".repeat(len))]),
            expected_revision: Some(0),
            reason: None,
            operator: String::new(),
            item: None,
            items: Vec::new(),
            request_id: None,
        };
        LoyaltyAdmin::new(dead_service().pool).invoke(call).await
    };
    matches!(rt.block_on(asked), Err(e) if e.status == Status::Invalid)
}

/// How a person stands, asked while the database is away: an error, never "switched off" or "no points".
#[doc(hidden)]
pub async fn conformance_database_outage() -> Result<(), Error> {
    dead_service().my_points(Identity::user("a-person")).await.map(drop)
}
