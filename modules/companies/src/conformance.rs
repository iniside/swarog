//! The factual probes `tools/conformance` consumes. The form probes check a draft as `Service::create_company`
//! does before any statement; the others run over a pool that cannot connect.

use std::collections::BTreeMap;
use std::sync::Arc;

use accountsapi::{Contacts, Directory, UserContact, UserSummary};
use async_trait::async_trait;
use companiesapi::{Buyer, CompanyAddress, CompanyDirectory, CompanyRole};
use controlplane::{InvokeCall, Provider};
use opsapi::{Error, Identity, Status};

use crate::admin::{CompaniesAdmin, MODULE};
use crate::operator::{check, CompanyDraft};
use crate::service::Service;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";

struct UnavailableDirectory;

#[async_trait]
impl Directory for UnavailableDirectory {
    async fn users_by_id(&self, _ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        Err(Error::unavailable("peer offline"))
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<UserSummary>, Error> {
        Err(Error::unavailable("peer offline"))
    }
}

#[async_trait]
impl Contacts for UnavailableDirectory {
    async fn contact_of(&self, _user_id: String) -> Result<UserContact, Error> {
        Err(Error::unavailable("peer offline"))
    }
}

fn dead_service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service::new(pool)
}

fn run<T>(call: impl std::future::Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime")
        .block_on(call)
}

fn invalid<T>(call: impl std::future::Future<Output = Result<T, Error>>) -> bool {
    matches!(run(call), Err(e) if e.status == Status::Invalid)
}

/// Whether a draft with `set` applied to an accepted one is refused.
fn draft_rejected(set: impl FnOnce(&mut CompanyDraft)) -> bool {
    let mut draft = CompanyDraft {
        name: "a".into(),
        tax_number: "5260250274".into(),
        address: CompanyAddress {
            line1: "a".into(),
            line2: String::new(),
            postal_code: "a".into(),
            city: "a".into(),
            country: "PL".into(),
        },
        active: true,
    };
    set(&mut draft);
    check(draft).is_err()
}

#[doc(hidden)]
pub fn conformance_name_rejected(len: usize) -> bool {
    draft_rejected(|d| d.name = "a".repeat(len))
}

/// Both address lines, which share a cap: refused only when each is.
#[doc(hidden)]
pub fn conformance_address_line_rejected(len: usize) -> bool {
    let first = draft_rejected(|d| d.address.line1 = "a".repeat(len));
    let second = draft_rejected(|d| d.address.line2 = "a".repeat(len));
    first && second
}

#[doc(hidden)]
pub fn conformance_postal_code_rejected(len: usize) -> bool {
    draft_rejected(|d| d.address.postal_code = "a".repeat(len))
}

#[doc(hidden)]
pub fn conformance_city_rejected(len: usize) -> bool {
    draft_rejected(|d| d.address.city = "a".repeat(len))
}

#[doc(hidden)]
pub fn conformance_company_ids_rejected(count: usize) -> bool {
    let ids = vec![PROBE_ID.to_string(); count];
    invalid(async move { dead_service().company_names(ids).await })
}

#[doc(hidden)]
pub fn conformance_person_name_rejected(len: usize) -> bool {
    let (who, id) = (Identity::user(PROBE_ID), PROBE_ID.to_string());
    let name = "a".repeat(len);
    invalid(async move { dead_service().set_person_name(who, id.clone(), id, Some(name)).await })
}

fn invite_refusal(name: String, email: String) -> Option<Error> {
    let who = Identity::user(PROBE_ID);
    let call = async move {
        let role = Some(CompanyRole::Buyer);
        dead_service()
            .invite_person(who, PROBE_ID.into(), Some(name), Some(email), role, None, None)
            .await
    };
    run(call).err()
}

#[doc(hidden)]
pub fn conformance_invited_name_rejected(len: usize) -> bool {
    invite_refusal("a".repeat(len), "a@shop.example".into()).is_some_and(|e| e.status == Status::Invalid)
}

/// Whether the cap itself refuses the address; one of the cap's length is refused for its shape.
#[doc(hidden)]
pub fn conformance_invited_email_rejected(len: usize) -> bool {
    invite_refusal("a".into(), "a".repeat(len))
        .is_some_and(|e| e.status == Status::Invalid && e.msg.contains("must be at most"))
}

/// Accepting an invitation over an `accounts` that answers Unavailable: an error, never "no verified email".
#[doc(hidden)]
pub async fn conformance_contacts_outage() -> Result<(), Error> {
    let svc = dead_service();
    let _ = svc.contacts.set(Arc::new(UnavailableDirectory) as Arc<dyn Contacts>);
    let token = "a".repeat(crate::invitations::TOKEN_BYTES);
    svc.accept(PROBE_ID, &token).await.map(|_| ())
}

#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let input = BTreeMap::from([("value".to_string(), "a".repeat(len))]);
    invalid(async move {
        CompaniesAdmin::new(Arc::new(dead_service()))
            .invoke(InvokeCall {
                module: MODULE.into(),
                action: "unknown".into(),
                entity: None,
                input,
                expected_revision: None,
                reason: None,
                operator: "probe".into(),
                item: None,
                items: Vec::new(),
                request_id: None,
            })
            .await
    })
}

/// Adding a person over an `accounts` that answers Unavailable: an error, never "no such account".
#[doc(hidden)]
pub async fn conformance_accounts_outage() -> Result<(), Error> {
    let svc = dead_service();
    let _ = svc.accounts.set(Arc::new(UnavailableDirectory) as Arc<dyn Directory>);
    svc.add_person(PROBE_ID, PROBE_ID, CompanyRole::Buyer, "")
        .await
        .map(|_| ())
}
