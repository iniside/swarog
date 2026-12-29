//! Probes for `tools/conformance`: each drives the module against a pool that cannot connect.

use std::collections::BTreeMap;
use std::sync::Arc;

use controlplane::{InvokeCall, Provider};
use opsapi::Status;

use crate::admin::{set_secrets, PaymentsAdmin};
use crate::fake::{FAKE, WEBHOOK_SECRET};
use crate::registry::Registry;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// Whether a secret of `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy(DEAD_DSN)
            .expect("lazy pool from a well-formed DSN");
        PaymentsAdmin::new(Arc::new(Registry::built_in(pool, None)))
    };
    let call = InvokeCall {
        module: "payments".into(),
        action: set_secrets(FAKE),
        entity: None,
        input: BTreeMap::from([(WEBHOOK_SECRET.to_string(), "a".repeat(len))]),
        expected_revision: Some(0),
        reason: None,
        operator: String::new(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == Status::Invalid)
}
