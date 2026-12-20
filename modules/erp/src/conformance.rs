//! Minimal factual probes consumed by `tools/conformance`. Each drives the erp entry point
//! against a pool that cannot connect: an at-cap value passes the guard and fails later, an
//! over-cap value is `Invalid` before any statement.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use controlplane::{InvokeCall, Provider};
use opsapi::Status;

use crate::admin::{ErpAdmin, Setup, SET_KEY};
use crate::config::ProviderKind;
use crate::service::Service;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// An input value of `len` bytes, executed through `ErpAdmin::invoke` of "Set API key".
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
        let setup = Arc::new(OnceLock::new());
        let _ = setup.set(Setup {
            kind: ProviderKind::Fake,
            url: None,
            database: None,
            allowlist: None,
            anonymize: false,
            kek: None,
            odoo: None,
        });
        ErpAdmin::new(Arc::new(Service::new(pool)), setup)
    };
    let call = InvokeCall {
        module: "erp".into(),
        action: SET_KEY.into(),
        entity: None,
        input: BTreeMap::from([("value".to_string(), "a".repeat(len))]),
        expected_revision: None,
        reason: None,
        operator: String::new(),
        item: None,
        items: Vec::new(),
        request_id: Some("k".into()),
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == Status::Invalid)
}
