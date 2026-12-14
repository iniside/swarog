//! Tool-owned module policy. Shipping crates contribute only factual probes.

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{
    ArgonParams, CapCase, Convention, Entry, EnvCase, Fixture, InputPolicy, OutageCase,
    OutageClass, Stance,
};

fn na(why: &'static str) -> Stance {
    Stance::NotApplicable { why }
}

/// The widest cap any registered credential verifier states — read from the registry
/// accounts actually builds, never a literal, so the one policy row a single wire field
/// permits cannot claim a number no provider accepts.
fn widest_credential_cap() -> usize {
    accounts::conformance::credential_caps()
        .into_values()
        .max()
        .expect("accounts always registers at least the guest verifier")
}

/// The input-byte-caps case proving `provider`'s own credential cap through the op
/// `method` names. The typed binding (`CapCase::credential`) and the probe are built from
/// the SAME two values, so a case cannot claim one (op, provider) and execute another; the
/// probe drives the op itself (`accounts::conformance::conformance_credential_rejected`),
/// never the cap helper under it.
fn credential_case(
    name: &'static str,
    method: &'static str,
    provider: &'static str,
    cap: usize,
) -> CapCase {
    let op = match method {
        "accounts.link" => accounts::conformance::CredentialOp::Link,
        "accounts.loginFederated" => accounts::conformance::CredentialOp::LoginFederated,
        other => panic!("{other} is not an accounts op with a per-provider credential cap"),
    };
    CapCase {
        name,
        cap,
        exact: false,
        writer: None,
        credential: Some((method, provider)),
        proves: &[],
        probe: Arc::new(move |len| {
            accounts::conformance::conformance_credential_rejected(op, provider, len)
        }),
    }
}

fn argon(params: (u32, u32, u32, usize)) -> Fixture {
    Fixture::ArgonParity(ArgonParams {
        m_cost: params.0,
        t_cost: params.1,
        p_cost: params.2,
        output_len: params.3,
    })
}

pub fn entries() -> Vec<Entry> {
    vec![
        accounts(),
        admin(),
        apikeys(),
        audit(),
        authz(),
        characters(),
        config(),
        friends(),
        gateway(),
        groups(),
        inventory(),
        leaderboard(),
        lorehub(),
        mail(),
        match_module(),
        notifications(),
        party(),
        rating(),
        review(),
        scheduler(),
        storage(),
        tracker(),
        wallet(),
    ]
}

macro_rules! control_plane_invoke_rationale {
    () => {
        "cp.* is wire-only and served only to the portal; every monolith manifest with writes: true must carry, in its conformance entry, an input-byte-caps CapCase whose writer field names that manifest's module, with the cap of the cp.invoke req.input.<value> row, which must then be Validated"
    };
}
macro_rules! control_plane_read_rationale {
    () => {
        "cp.panel, cp.search and cp.prepare are read-only (no write path), wire-only, and called by the portal"
    };
}
macro_rules! control_plane_item_bound {
    () => {
        "; the portal bounds req.item with validate_item (non-empty, at most controlplane::MAX_ITEM_BYTES bytes, no control characters)"
    };
}
macro_rules! control_plane_items_bound {
    () => {
        "; the portal builds req.items with item_set (each item passes validate_item, repeats dropped, 1 to controlplane::MAX_SELECTED items) and LocalFace refuses with invalid, before the provider runs, an item set on an action that is not a valid multi one, beside req.item, of more than controlplane::MAX_SELECTED items or with an item over controlplane::MAX_ITEM_BYTES bytes"
    };
}
const CONTROL_PLANE_INVOKE_RATIONALE: &str = control_plane_invoke_rationale!();
const CONTROL_PLANE_INVOKE_ITEM_RATIONALE: &str =
    concat!(control_plane_invoke_rationale!(), control_plane_item_bound!());
const CONTROL_PLANE_INVOKE_ITEMS_RATIONALE: &str =
    concat!(control_plane_invoke_rationale!(), control_plane_items_bound!());
const CONTROL_PLANE_INVOKE_REQUEST_ID_RATIONALE: &str = concat!(
    control_plane_invoke_rationale!(),
    "; mail persists it as the suffix of a test-send idempotency key, which service::is_test_key bounds at the key column's cap before any statement (the \"mail admin send-test key\" CapCase); wallet persists it as the suffix of its admin:<request id> ledger key, which validate_movement bounds at walletapi::MAX_IDEMPOTENCY_KEY_BYTES before any statement (the \"wallet admin grant key\" CapCase); inventory persists it as the inventory.operator_grants primary key, which the grant bounds at inventory::conformance::GRANT_REQUEST_ID_BYTES before any statement (the \"inventory admin grant key\" CapCase); notifications persists only a digest of it: admin::operator_dedup_key hashes it with SHA-256 into a fixed-length operator dedup key (service::OPERATOR_DEDUP_PREFIX \"admin-send-mail-\" plus service::OPERATOR_DEDUP_HEX hex digits) stored in the notifications.messages source_event_id column, and Service::send_operator_mail refuses any other shape (service::is_operator_dedup_key) before any statement, so the request id's length never reaches the column and needs no cap of its own"
);
const CONTROL_PLANE_READ_RATIONALE: &str = control_plane_read_rationale!();
const CONTROL_PLANE_PANEL_REFS_RATIONALE: &str = concat!(
    control_plane_read_rationale!(),
    "; the portal sends at most controlplane::MAX_PANEL_REFS refs per call (admin columns::cells, shared by list columns and entity labels, chunks a longer list) and LocalFace::panel refuses a longer req.refs with invalid before the provider runs"
);
const CONTROL_PLANE_PREPARE_ITEM_RATIONALE: &str =
    concat!(control_plane_read_rationale!(), control_plane_item_bound!());

const CONTROL_PLANE_PREPARE_ITEMS_RATIONALE: &str =
    concat!(control_plane_read_rationale!(), control_plane_items_bound!());

const AUTHZ_PRINCIPAL_KIND_RATIONALE: &str = "a closed vocabulary, not free text: authzapi::PrincipalKind is a two-variant enum (User, Client), so the edge decode refuses any other value and authz stores the compiled literal \"user\" or \"client\", never the caller's bytes";

pub fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    use Exposure::{External, Wire};
    use InputPolicy::{Opaque, Validated};

    let key = |method: &str, field: &str, exposure| InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure,
    };
    vec![
        (key("accounts.createAgent", "displayName", External), Validated { cap: accountsapi::MAX_DISPLAY_NAME_BYTES, basis: "accounts::display_name_within_cap is checked in AgentAccounts::create_agent right after the caller identity, before the transaction opens, the same validator Service::register applies. The \"accounts create agent display name\" CapCase drives create_agent ITSELF against a pool that cannot connect, so at the cap the name reaches the store and answers Internal and over it the guard answers Invalid first" }),
        (key("accounts.createGuest", "clientId", External), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "accounts::client_id_within_cap is the first check of Service::create_guest, before a guest ticket is minted or the store is touched, so an over-cap id is never bound to a statement; it answers the same Unauthorized(\"invalid client\") an unknown client gets. The \"accounts create guest client id\" CapCase drives Service::create_guest itself against a pool that cannot connect, so the Unauthorized it asserts is reachable only ahead of the store: with the guard deleted an over-cap id reaches the store and answers another status instead" }),
        (key("accounts.deleteAccount", "ticket", External), Validated { cap: accounts::conformance::MAX_DELETE_TICKET_BYTES, basis: "accounts::delete_ticket_within_cap is the ONLY shape check accountsapi::Auth::delete_account applies, and it runs before Service::delete_user_atomic opens its transaction, so no over-cap ticket reaches a statement. The \"accounts delete ticket\" CapCase drives that op ITSELF against a pool that cannot connect and discriminates on STATUS: at the cap the ticket passes the guard, reaches the store and answers Internal; over the cap the guard answers Invalid first. A live pool could not decide this row — an unknown ticket is the same NotFound as a live one, by design, so the dead pool is what makes the cap executable" }),
        (key("accounts.deleteAgent", "agentId", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: accounts::Service::lock_own_agent_tx answers NotFound for anything else before any statement, and a canonical id is only bound as a uuid parameter and persisted only as that validated uuid, never interpolated or echoed" }),
        (key("accounts.disableAgent", "agentId", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: accounts::Service::lock_own_agent_tx answers NotFound for anything else before any statement, and a canonical id is only bound as a uuid parameter and persisted only as that validated uuid, never interpolated or echoed" }),
        (key("accounts.enableAgent", "agentId", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: accounts::Service::lock_own_agent_tx answers NotFound for anything else before any statement, and a canonical id is only bound as a uuid parameter and persisted only as that validated uuid, never interpolated or echoed" }),
        (key("accounts.findByHandle", "handle", Wire), Validated { cap: accountsapi::MAX_HANDLE_BYTES, basis: "accounts::handle_within_cap runs as the FIRST statement of Directory::find_by_handle, before the store round-trip — the same authority friends::User::request checks before resolving a target and the one input_policies() names for friends' target_handle, so a caller of either op meets the identical bound. The \"accounts directory find by handle\" CapCase drives Directory::find_by_handle ITSELF against a pool that cannot connect with a well-formed Name#1234 handle, so at the cap it answers Internal and over it Invalid" }),
        (key("accounts.findClient", "client_id", Wire), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "accounts::client_id_within_cap runs as the FIRST statement of ClientDirectory::find_client, before the store round-trip, the same authority the login ops check their clientId against. The \"accounts client directory find client\" CapCase drives ClientDirectory::find_client ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("accounts.issueAgentSession", "agentId", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: accounts::Service::lock_own_agent_tx answers NotFound for anything else before any statement, and a canonical id is only bound as a uuid parameter and persisted only as that validated uuid, never interpolated or echoed" }),
        (key("accounts.issueAgentSession", "clientId", External), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "accounts::client_id_within_cap is the first check of AgentAccounts::issue_agent_session, before the transaction opens, so an over-cap id is never bound to a statement; it answers the same Invalid(\"invalid client\") an unknown or ineligible client gets. The \"accounts issue agent session client id\" CapCase drives issue_agent_session ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("accounts.link", "credential", External), Validated { cap: widest_credential_cap(), basis: "the same single authority loginFederated traverses: accounts::Service::verify_credential applies the RESOLVED provider's own CredentialVerifier::max_credential_bytes through accounts::credential_within_cap, before any verifier, JWKS or database work. The number stated is the maximum of the cap map the registry accounts really builds. Each provider's own cap is proven through accountsapi::Auth::link ITSELF by the one CapCase whose CapCase::credential is (accounts.link, that provider), on a pool that cannot connect: at the cap the verifier rejects the dotless value as invalid credential, over it only the cap answers credential too long. checks::credential_cap_findings requires that case for every provider the production registry builds, so deleting the cap, routing link around it, or dropping a case turns the gate red" }),
        (key("accounts.link", "provider", External), Validated { cap: accounts::conformance::MAX_PROVIDER_NAME_BYTES, basis: "accounts::provider_name_within_cap runs first in accounts::Service::verify_credential — the one helper link and loginFederated share — before the provider name is used as a registry lookup key. The \"accounts link provider name\" CapCase executes it through accountsapi::Auth::link itself, not through the helper below the guard" }),
        (key("accounts.login", "clientId", External), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "accounts::client_id_within_cap is the first check of Service::login, before the login slot, the Argon2 verify (real or decoy) or any store read, so an over-cap id is never bound to a statement; it answers the same Unauthorized(\"invalid client\") an unknown client gets. The \"accounts login client id\" CapCase drives Service::login itself against a pool that cannot connect, so the Unauthorized it asserts is reachable only ahead of the store: with the guard deleted an over-cap id reaches the store and answers another status instead" }),
        (key("accounts.login", "email", External), Validated { cap: 320, basis: "accounts::email_within_cap gates Service::verify_password's store read, the one path accountsapi::Auth::login takes: an over-cap email meets the decoy verify and the same 401 an unknown email gets, never a statement. The \"accounts login email\" CapCase drives Auth::login ITSELF against a pool that cannot connect, so at the cap the email reaches the store and answers Internal and over it the 401 answers first" }),
        (key("accounts.login", "password", External), Validated { cap: 1024, basis: "accounts::password_within_cap gates Service::verify_password's store read, the one path accountsapi::Auth::login takes: an over-cap password meets the decoy verify and the same 401 a wrong password gets, never a statement. The \"accounts login password\" CapCase drives Auth::login ITSELF against a pool that cannot connect, so at the cap the password reaches the store and answers Internal and over it the 401 answers first" }),
        (key("accounts.loginFederated", "clientId", External), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "accounts::client_id_within_cap is the first check of Service::login_federated, before the provider is resolved or the credential verified, so an over-cap id is never bound to a statement; it answers the same Unauthorized(\"invalid client\") an unknown client gets. The \"accounts login federated client id\" CapCase drives Service::login_federated itself against a pool that cannot connect, so the Unauthorized it asserts is reachable only ahead of the store: with the guard deleted an over-cap id reaches the store and answers another status instead" }),
        (key("accounts.loginFederated", "credential", External), Validated { cap: widest_credential_cap(), basis: "there is no single cap here: this ONE wire field carries every provider's credential and the bound applied is the RESOLVED provider's own CredentialVerifier::max_credential_bytes, checked by accounts::credential_within_cap inside accounts::Service::verify_credential (shared with link) after the (already length-capped) provider name resolves in the registry and before any verifier, JWKS or database work. The number stated is the maximum of the cap map the registry accounts really builds, computed here rather than written down, so it cannot name a bound no provider states. Each provider's own cap is proven through accountsapi::Auth::login_federated ITSELF by the one CapCase whose CapCase::credential is (accounts.loginFederated, that provider), on a pool that cannot connect with every other input valid. checks::credential_cap_findings diffs checks::CREDENTIAL_CAPS against that same registry and requires that case for every provider it builds, so deleting the cap, routing login_federated around it, or dropping a case turns the gate red" }),
        (key("accounts.loginFederated", "provider", External), Validated { cap: accounts::conformance::MAX_PROVIDER_NAME_BYTES, basis: "accounts::provider_name_within_cap runs first in accounts::Service::verify_credential — the one helper login_federated and link share — before the provider name is used as a registry lookup key. The \"accounts login federated provider name\" CapCase executes it through accountsapi::Auth::login_federated itself: at the cap the name is an unknown provider, over it the guard answers \"provider too long\"" }),
        (key("accounts.mintServiceToken", "audience", Wire), Validated { cap: authzapi::MAX_RESOURCE_AUDIENCE_BYTES, basis: "ServiceTokens::mint_service_token refuses an audience that fails accounts' exact_audience (over authzapi::MAX_RESOURCE_AUDIENCE_BYTES, padded or holding a control character) with Invalid as its FIRST check, before the client is read or authz asked. The \"accounts mint service token audience\" CapCase drives mint_service_token ITSELF against a pool that cannot connect, so at the cap it answers Unavailable from the client lookup and over it Invalid" }),
        (key("accounts.mintServiceToken", "client_id", Wire), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "ServiceTokens::mint_service_token refuses a client_id over accountsapi::MAX_CLIENT_ID_BYTES with the one client refusal, Unauthorized, before the client lookup, the same check the /token endpoint's client authentication runs. The \"accounts mint service token client id\" CapCase drives mint_service_token ITSELF against a pool that cannot connect, so at the cap it answers Unavailable from the client lookup and over it Unauthorized" }),
        (key("accounts.mintServiceToken", "client_secret", Wire), Validated { cap: accountsapi::MAX_CLIENT_SECRET_BYTES, basis: "ServiceTokens::mint_service_token refuses a client_secret over accountsapi::MAX_CLIENT_SECRET_BYTES with the one client refusal, Unauthorized, before the client lookup and before the secret is hashed; the secret is never bound to a statement. The \"accounts mint service token client secret\" CapCase drives mint_service_token ITSELF against a pool that cannot connect, so at the cap it answers Unavailable from the client lookup and over it Unauthorized" }),
        (key("accounts.usersById", "ids", Wire), Validated { cap: accountsapi::MAX_LOOKUP_IDS, basis: "Directory::users_by_id refuses a batch over accountsapi::MAX_LOOKUP_IDS before the store round-trip; the cap bounds ITEM COUNT rather than a single field's byte length, the only field-level policy row of that shape. The \"accounts directory users by id count\" CapCase drives Directory::users_by_id ITSELF with that many canonical uuids against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("accounts.parentsOf", "user_ids", Wire), Validated { cap: accountsapi::MAX_LOOKUP_IDS, basis: "Agents::parents_of refuses a batch over accountsapi::MAX_LOOKUP_IDS before the store round-trip; the cap bounds ITEM COUNT rather than a single field's byte length, like accounts.usersById's ids. The \"accounts agents parents of count\" CapCase drives Agents::parents_of ITSELF with that many canonical uuids against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("accounts.refresh", "refresh_token", External), Validated { cap: accountsapi::MAX_OPAQUE_TOKEN_BYTES, basis: "accounts::opaque_token_within_cap runs as the FIRST statement of accountsapi::Auth::refresh, before the rotation transaction is opened. The \"accounts refresh token\" CapCase drives the op itself against a pool that cannot connect, so the 401 it asserts is reachable only ahead of the store: with the guard deleted the over-cap case reaches the rotation and answers Internal instead" }),
        (key("accounts.register", "clientId", External), Validated { cap: accountsapi::MAX_CLIENT_ID_BYTES, basis: "accounts::client_id_within_cap runs in Service::register right after the email and password caps, before the Argon2 hash or any store work, so an over-cap id is never bound to a statement; it answers the same Unauthorized(\"invalid client\") an unknown client gets. The \"accounts register client id\" CapCase drives Service::register itself against a pool that cannot connect, so the Unauthorized it asserts is reachable only ahead of the store: with the guard deleted an over-cap id reaches the store and answers another status instead" }),
        (key("accounts.register", "displayName", External), Validated { cap: accountsapi::MAX_DISPLAY_NAME_BYTES, basis: "accounts::display_name_within_cap validates the effective persisted display in Service::register before Argon or SQL. The \"accounts register display name\" CapCase drives accountsapi::Auth::register ITSELF with registration open against a pool that cannot connect, so at the cap the name is hashed through to the store and answers Internal and over it the guard answers Invalid first" }),
        (key("accounts.register", "email", External), Validated { cap: 320, basis: "accounts::email_within_cap runs in Service::register before the Argon2 hash or any store work. The \"accounts register email\" CapCase drives accountsapi::Auth::register ITSELF with registration open against a pool that cannot connect, so at the cap the email reaches the store and answers Internal and over it the guard answers Invalid first" }),
        (key("accounts.register", "password", External), Validated { cap: 1024, basis: "accounts::password_within_cap runs in Service::register before the Argon2 hash or any store work. The \"accounts register password\" CapCase drives accountsapi::Auth::register ITSELF with registration open against a pool that cannot connect, so at the cap the password is hashed through to the store and answers Internal and over it the guard answers Invalid first" }),
        (key("accounts.verifyAccessToken", "audiences", Wire), Validated { cap: accountsapi::MAX_VERIFY_AUDIENCES, basis: "TokenVerifier::verify_access_token refuses an audience list that is empty, over accountsapi::MAX_VERIFY_AUDIENCES or holds the Swarog audience as its FIRST check, before the token is looked at or any key, revocation or row is read; the audiences are only compared in memory against the token's aud. The cap bounds ITEM COUNT, like accounts.usersById's ids. The \"accounts verify access token audiences count\" CapCase drives TokenVerifier::verify_access_token ITSELF with that many audiences against a pool that cannot connect, so at the cap it answers Unavailable and over it Invalid" }),
        (key("accounts.verifyAccessToken", "token", Wire), Validated { cap: accountsapi::MAX_ACCESS_TOKEN_BYTES, basis: "TokenVerifier::verify_access_token answers Ok(None), the refusal every failed check gets, for a token over accountsapi::MAX_ACCESS_TOKEN_BYTES before the signing keys or revocations are read and before the JWT is parsed; the token is never bound to a statement at any size. The \"accounts verify access token\" CapCase drives TokenVerifier::verify_access_token ITSELF against a pool that cannot connect, so at the cap it answers Unavailable from the key read and over it Ok(None)" }),
        (key("apikeys.lookupKey", "key", Wire), Validated { cap: apikeysapi::MAX_KEY_BYTES, basis: "apikeys' Keys::lookup_key answers a key over apikeysapi::MAX_KEY_BYTES Ok(None) as its first statement, before the store round-trip, so a wire caller other than the gateway meets the bound too; secrets are server-generated, so there is no caller-supplied creation path to cap. The \"apikeys lookup key\" CapCase drives Keys::lookup_key ITSELF against a pool that cannot connect, so at the cap it answers Err and over it Ok(None). The gateway's RealKeyVerifier::lookup applies the same cap ahead of the call, proven by its own \"gateway presented api key\" case" }),
        (key("authz.actions", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::actions before any statement; the \"authz actions kind\" CapCase drives actions itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.actions", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::query_principal checks MAX_PRINCIPAL_ID_BYTES first, then parses a User id as a uuid stored canonical (lowercase, hyphenated) and takes a Client id as given, before AuthzQuery::actions reaches a statement; it asks the directory nothing. The \"authz actions principal id\" CapCase drives actions with a Client principal against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.actions", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.actions", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzQuery::actions before any statement; the \"authz actions resource\" CapCase drives actions itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.audienceAccess", "audience", Wire), Validated { cap: authzapi::MAX_RESOURCE_AUDIENCE_BYTES, basis: "AuthzQuery::audience_access on authz::Service refuses an audience over MAX_RESOURCE_AUDIENCE_BYTES with Invalid after query_principal and before any statement; the \"authz audience access audience\" CapCase drives audience_access itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.audienceAccess", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::query_principal checks MAX_PRINCIPAL_ID_BYTES first, then parses a User id as a uuid stored canonical (lowercase, hyphenated) and takes a Client id as given, as the first check of AuthzQuery::audience_access, before any statement; it asks the directory nothing. The \"authz audience access principal id\" CapCase drives audience_access with a Client principal against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.audienceAccess", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.declareKind", "actions", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_actions refuses more than MAX_ACTIONS actions or a repeated one and runs authzapi::check_name on each, before AuthzCatalog::declare_kind reaches a statement; the \"authz declare kind action\" and \"authz declare kind action count\" CapCases drive declare_kind itself against a pool that cannot connect" }),
        (key("authz.declareKind", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzCatalog::declare_kind before any statement or directory call; the \"authz declare kind kind\" CapCase drives declare_kind itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.declareKind", "owner", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzCatalog::declare_kind before any statement or directory call; the \"authz declare kind owner\" CapCase drives declare_kind itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.declareResourceServer", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzCatalog::declare_resource_server before authzapi::ResourceServer::validate and any statement; the \"authz declare resource server kind\" CapCase drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "owner", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzCatalog::declare_resource_server before authzapi::ResourceServer::validate and any statement; the \"authz declare resource server owner\" CapCase drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "server.actions", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement; every string it checks is printable ASCII with no space, \" or \\ (refusing a space is stricter than the plan's X1, which names control characters, \" and \\). validate refuses an empty list, more than MAX_ACTIONS names, a repeated name, or an action that fails authzapi::check_name. The \"authz declare resource server action\" and \"authz declare resource server action count\" CapCases drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "server.audience", Wire), Validated { cap: authzapi::MAX_RESOURCE_AUDIENCE_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement; every string it checks is printable ASCII with no space, \" or \\ (refusing a space is stricter than the plan's X1, which names control characters, \" and \\). validate refuses an audience over MAX_RESOURCE_AUDIENCE_BYTES, one that is not an http or https URL with a host, or one authzapi::is_web_audience refuses (not starting with http:// or https://). The \"authz declare resource server audience\" CapCase, the audience an https URL of the probed length, drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "server.required_action", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement; every string it checks is printable ASCII with no space, \" or \\ (refusing a space is stricter than the plan's X1, which names control characters, \" and \\). validate requires required_action to be one of actions, each of which passes authzapi::check_name, so a longer one is Invalid. The \"authz declare resource server required action\" CapCase drives declare_resource_server itself against a pool that cannot connect, actions holding one MAX_NAME_BYTES action: at the cap required_action is that action and is not Invalid, over it only the membership rule refuses it with Invalid" }),
        (key("authz.declareResourceServer", "server.resource_id_template", Wire), Validated { cap: authzapi::MAX_RESOURCE_ID_TEMPLATE_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement; every string it checks is printable ASCII with no space, \" or \\ (refusing a space is stricter than the plan's X1, which names control characters, \" and \\). validate refuses a resource_id_template over MAX_RESOURCE_ID_TEMPLATE_BYTES or without RESOURCE_ID_PLACEHOLDER exactly once, and a declaration whose longest grant (a MAX_RESOURCE_ID_BYTES id with every action) serializes over MAX_RESOURCE_GRANT_BYTES. The \"authz declare resource server resource id template\" CapCase drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "server.resource_template", Wire), Validated { cap: authzapi::MAX_RESOURCE_TEMPLATE_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement; every string it checks is printable ASCII with no space, \" or \\ (refusing a space is stricter than the plan's X1, which names control characters, \" and \\). validate refuses a resource_template over MAX_RESOURCE_TEMPLATE_BYTES, without RESOURCE_ID_PLACEHOLDER exactly once in its path or query, or that with the shortest and the longest id is not an http or https URL with a host and no fragment in the form the URL parser writes. The \"authz declare resource server resource template\" CapCase, the template an https URL of the probed length ending in the placeholder, drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "server.resource_wildcard", Wire), Validated { cap: authzapi::MAX_RESOURCE_ID_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement; every string it checks is printable ASCII with no space, \" or \\. validate refuses a resource_wildcard that is empty, over MAX_RESOURCE_ID_BYTES (the cap of the resource id it stands in for) or holding RESOURCE_ID_PLACEHOLDER, and a declaration whose longest grant serializes over MAX_RESOURCE_GRANT_BYTES. The \"authz declare resource server resource wildcard\" CapCase drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareResourceServer", "server.root_domains", Wire), Validated { cap: authzapi::MAX_ROOT_DOMAIN_BYTES, basis: "authzapi::ResourceServer::validate holds every field rule of a declaration and runs in AuthzCatalog::declare_resource_server on authz::Service after authzapi::check_name on kind and owner, before any statement. validate refuses more than MAX_RESOURCE_ROOT_DOMAINS domains, a domain authzapi::root_domain_refusal refuses (over MAX_ROOT_DOMAIN_BYTES, or not a lowercase DNS name of 1 to 63 byte labels of a-z, 0-9 and inner -), a repeated domain, and domains over MAX_RESOURCE_ROOT_DOMAINS_BYTES together. The \"authz declare resource server root domain\" CapCase, one domain of the probed length in labels of at most 32 bytes (alone within MAX_RESOURCE_ROOT_DOMAINS_BYTES), drives declare_resource_server itself against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.declareRoles", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzCatalog::declare_roles before any statement; the \"authz declare roles kind\" CapCase drives declare_roles itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.declareRoles", "owner", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzCatalog::declare_roles before any statement; the \"authz declare roles owner\" CapCase drives declare_roles itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.declareRoles", "roles.actions", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_actions refuses more than MAX_ACTIONS actions or a repeated one and runs authzapi::check_name on each, on every declared role's actions in AuthzCatalog::declare_roles before any statement; the \"authz declare roles role action\" and \"authz declare roles role action count\" CapCases drive declare_roles itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.declareRoles", "roles.name", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "AuthzCatalog::declare_roles refuses more than MAX_ROLE_DECLS roles, then runs authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) on every role name and refuses a repeated one, before any statement; the \"authz declare roles role name\" and \"authz declare roles role count\" CapCases drive declare_roles itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.dropResource", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::drop_resource before any statement or directory call; the \"authz drop resource kind\" CapCase drives drop_resource itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.dropResource", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzWrite::drop_resource before any statement or directory call; the \"authz drop resource resource\" CapCase drives drop_resource itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.globalRole", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::global_role before any statement; the \"authz global role kind\" CapCase drives global_role itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.globalRole", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::query_principal checks MAX_PRINCIPAL_ID_BYTES first, then parses a User id as a uuid stored canonical (lowercase, hyphenated) and takes a Client id as given, before AuthzQuery::global_role reaches a statement; it asks the directory nothing. The \"authz global role principal id\" CapCase drives global_role with a Client principal against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.globalRole", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.grant", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant before any statement or directory call; the \"authz grant kind\" CapCase drives grant itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grant", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::grant reaches a statement or the directory. The \"authz grant principal id\" CapCase drives grant itself with a Client principal against a pool that cannot connect and a client directory that knows every id: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.grant", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.grant", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzWrite::grant before any statement or directory call; the \"authz grant resource\" CapCase drives grant itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grant", "role", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant before any statement or directory call; the \"authz grant role\" CapCase drives grant itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantChecked", "expected", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_checked before any statement or directory call; the \"authz grant checked expected\" CapCase drives grant_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantChecked", "keep", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this optional field, when present, in AuthzWrite::grant_checked before any statement or directory call; the \"authz grant checked keep\" CapCase drives grant_checked itself with Some of the probe against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantChecked", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_checked before any statement or directory call; the \"authz grant checked kind\" CapCase drives grant_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantChecked", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::grant_checked reaches a statement or the directory. The \"authz grant checked principal id\" CapCase drives grant_checked itself with a Client principal against a pool that cannot connect and a client directory that knows every id: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.grantChecked", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.grantChecked", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzWrite::grant_checked before any statement or directory call; the \"authz grant checked resource\" CapCase drives grant_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantChecked", "role", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_checked before any statement or directory call; the \"authz grant checked role\" CapCase drives grant_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantCreator", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_creator before any statement or directory call; the \"authz grant creator kind\" CapCase drives grant_creator itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantCreator", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::grant_creator reaches a statement or the directory. The \"authz grant creator principal id\" CapCase drives grant_creator itself with a Client principal against a pool that cannot connect and a client directory that knows every id: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.grantCreator", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.grantCreator", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzWrite::grant_creator before any statement or directory call; the \"authz grant creator resource\" CapCase drives grant_creator itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantGlobalChecked", "expected", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_global_checked before any statement or directory call; the \"authz grant global checked expected\" CapCase drives grant_global_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantGlobalChecked", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_global_checked before any statement or directory call; the \"authz grant global checked kind\" CapCase drives grant_global_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantGlobalChecked", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::grant_global_checked reaches a statement or the directory. The \"authz grant global checked principal id\" CapCase drives grant_global_checked itself with a Client principal against a pool that cannot connect and a client directory that knows every id: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.grantGlobalChecked", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.grantGlobalChecked", "role", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::grant_global_checked before any statement or directory call; the \"authz grant global checked role\" CapCase drives grant_global_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantsOf", "cursor", Wire), Validated { cap: authzapi::MAX_CURSOR_BYTES, basis: "authz::service::decode_cursor refuses a cursor over MAX_CURSOR_BYTES with its own Invalid before the base64url decode, and every cursor it did not mint for this op with Invalid MALFORMED_CURSOR, before AuthzQuery::grants_of reaches a statement (a limit of 0 is Invalid, one over MAX_PAGE_LIMIT is clamped); the \"authz grants of cursor\" CapCase drives grants_of itself and tells the cap's Invalid from MALFORMED_CURSOR" }),
        (key("authz.grantsOf", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::grants_of before any statement; the \"authz grants of kind\" CapCase drives grants_of itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantsOf", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::query_principal checks MAX_PRINCIPAL_ID_BYTES first, then parses a User id as a uuid stored canonical (lowercase, hyphenated) and takes a Client id as given, before AuthzQuery::grants_of reaches a statement; it asks the directory nothing. The \"authz grants of principal id\" CapCase drives grants_of with a Client principal against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.grantsOf", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.holders", "cursor", Wire), Validated { cap: authzapi::MAX_CURSOR_BYTES, basis: "authz::service::decode_cursor refuses a cursor over MAX_CURSOR_BYTES with its own Invalid before the base64url decode, and every cursor it did not mint for this op with Invalid MALFORMED_CURSOR, before AuthzQuery::holders reaches a statement (a limit of 0 is Invalid, one over MAX_PAGE_LIMIT is clamped); the \"authz holders cursor\" CapCase drives holders itself and tells the cap's Invalid from MALFORMED_CURSOR" }),
        (key("authz.holders", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::holders before any statement; the \"authz holders kind\" CapCase drives holders itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.holders", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzQuery::holders before any statement; the \"authz holders resource\" CapCase drives holders itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.holdersOfKind", "cursor", Wire), Validated { cap: authzapi::MAX_CURSOR_BYTES, basis: "authz::service::decode_cursor refuses a cursor over MAX_CURSOR_BYTES with its own Invalid before the base64url decode, and every cursor it did not mint for this op with Invalid MALFORMED_CURSOR, before AuthzQuery::holders_of_kind reaches a statement (a limit of 0 is Invalid, one over MAX_PAGE_LIMIT is clamped); the \"authz holders of kind cursor\" CapCase drives holders_of_kind itself and tells the cap's Invalid from MALFORMED_CURSOR" }),
        (key("authz.holdersOfKind", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::holders_of_kind before any statement; the \"authz holders of kind kind\" CapCase drives holders_of_kind itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.resourceAccess", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::query_principal checks MAX_PRINCIPAL_ID_BYTES first, then parses a User id as a uuid stored canonical (lowercase, hyphenated) and takes a Client id as given, as the first check of AuthzQuery::resource_access, before any statement; it asks the directory nothing. The \"authz resource access principal id\" CapCase drives resource_access with a Client principal against a pool that cannot connect, so at the cap it is not Invalid and over it Invalid" }),
        (key("authz.resourceAccess", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.resourceAccess", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_URL_BYTES, basis: "AuthzQuery::resource_access on authz::Service answers NotAResource for a resource over MAX_RESOURCE_URL_BYTES (MAX_RESOURCE_TEMPLATE_BYTES - 4 + MAX_RESOURCE_ID_BYTES, the longest resource a declared template admits, so longer than MAX_RESOURCE_BYTES and not bounded by check_resource) after query_principal and before any statement; the \"authz resource access resource\" CapCase drives resource_access itself against a pool that cannot connect, so at the cap it reaches the pool and over it answers NotAResource" }),
        (key("authz.resourcesFor", "action", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::resources_for before any statement; the \"authz resources for action\" CapCase drives resources_for itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.resourcesFor", "cursor", Wire), Validated { cap: authzapi::MAX_CURSOR_BYTES, basis: "authz::service::decode_cursor refuses a cursor over MAX_CURSOR_BYTES with its own Invalid before the base64url decode, and every cursor it did not mint for this op with Invalid MALFORMED_CURSOR, before AuthzQuery::resources_for reaches a statement (a limit of 0 is Invalid, one over MAX_PAGE_LIMIT is clamped); the \"authz resources for cursor\" CapCase drives resources_for itself and tells the cap's Invalid from MALFORMED_CURSOR" }),
        (key("authz.resourcesFor", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::resources_for before any statement; the \"authz resources for kind\" CapCase drives resources_for itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.resourcesFor", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::query_principal checks MAX_PRINCIPAL_ID_BYTES first, then parses a User id as a uuid stored canonical (lowercase, hyphenated) and takes a Client id as given, before AuthzQuery::resources_for reaches a statement; it asks the directory nothing. The \"authz resources for principal id\" CapCase drives resources_for with a Client principal against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.resourcesFor", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.roles", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzQuery::roles (authz::Service::roles_of_kind) before any statement; the \"authz roles kind\" CapCase drives roles itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revoke", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::revoke before any statement or directory call; the \"authz revoke kind\" CapCase drives revoke itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revoke", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::revoke reaches a statement; a revoke asks the directory nothing. The \"authz revoke principal id\" CapCase drives revoke itself with a Client principal against a pool that cannot connect: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.revoke", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.revoke", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzWrite::revoke before any statement or directory call; the \"authz revoke resource\" CapCase drives revoke itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revokeChecked", "keep", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this optional field, when present, in AuthzWrite::revoke_checked before any statement or directory call; the \"authz revoke checked keep\" CapCase drives revoke_checked itself with Some of the probe against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revokeChecked", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::revoke_checked before any statement or directory call; the \"authz revoke checked kind\" CapCase drives revoke_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revokeChecked", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::revoke_checked reaches a statement; a revoke asks the directory nothing. The \"authz revoke checked principal id\" CapCase drives revoke_checked itself with a Client principal against a pool that cannot connect: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.revokeChecked", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.revokeChecked", "resource", Wire), Validated { cap: authzapi::MAX_RESOURCE_BYTES, basis: "authz::service::check_resource (non-empty, at most MAX_RESOURCE_BYTES, no control characters) runs on this field in AuthzWrite::revoke_checked before any statement or directory call; the \"authz revoke checked resource\" CapCase drives revoke_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revokeChecked", "shown", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::revoke_checked before any statement or directory call; the \"authz revoke checked shown\" CapCase drives revoke_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revokeGlobalChecked", "kind", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::revoke_global_checked before any statement or directory call; the \"authz revoke global checked kind\" CapCase drives revoke_global_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("authz.revokeGlobalChecked", "principal.id", Wire), Validated { cap: authzapi::MAX_PRINCIPAL_ID_BYTES, basis: "authz::service::write_principal checks MAX_PRINCIPAL_ID_BYTES first, then takes a Client id as given and a User id only as a uuid spelling, stored canonical (lowercase, hyphenated), before AuthzWrite::revoke_global_checked reaches a statement; a revoke asks the directory nothing. The \"authz revoke global checked principal id\" CapCase drives revoke_global_checked itself with a Client principal against a pool that cannot connect: at the cap the op passes its checks and answers Internal off the pool, over it the cap's own Invalid, which runs first" }),
        (key("authz.revokeGlobalChecked", "principal.kind", Wire), Opaque { rationale: AUTHZ_PRINCIPAL_KIND_RATIONALE }),
        (key("authz.revokeGlobalChecked", "shown", Wire), Validated { cap: authzapi::MAX_NAME_BYTES, basis: "authzapi::check_name (1 to MAX_NAME_BYTES of ASCII [a-z0-9][a-z0-9._-]*) runs on this field in AuthzWrite::revoke_global_checked before any statement or directory call; the \"authz revoke global checked shown\" CapCase drives revoke_global_checked itself against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("characters.create", "class", External), Validated { cap: 64, basis: "characters::class_within_cap validates the defaulted persisted class in Service::create before SQL. The \"characters create class\" CapCase drives charactersapi::User::create ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("characters.create", "name", External), Validated { cap: 128, basis: "characters::name_within_cap validates the persisted name in Service::create before SQL. The \"characters create name\" CapCase drives charactersapi::User::create ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("characters.delete", "character_id", External), Opaque { rationale: "opaque character UUID resolved by the characters store, not user-authored free text" }),
        (key("characters.ownerOf", "character_id", Wire), Opaque { rationale: "opaque character UUID passed between domain capabilities" }),
        (key("friends.accept", "edge_id", External), Opaque { rationale: "opaque relation-edge UUID, bound as $1::uuid alongside the caller's user_id in store::view_edge/accept_tx; a value that is not a uuid raises 22P02, which friends::store::is_invalid_uuid folds into the same 404 an unknown edge id gets, so it is never persisted, interpolated or echoed" }),
        (key("friends.decline", "edge_id", External), Opaque { rationale: "opaque relation-edge UUID, bound as $1::uuid alongside the caller's user_id in store::view_edge/decline_tx; a value that is not a uuid raises 22P02, folded by friends::store::is_invalid_uuid into the same 404 an unknown edge id gets" }),
        (key("friends.list", "cursor", External), Validated { cap: friendsapi::MAX_CURSOR_BYTES, basis: "friends::service::decode_cursor checks MAX_CURSOR_BYTES before the base64 decode, before the keyset halves are parsed and before any store read, and User::list/pending both call it ahead of Store::page. The \"friends list cursor\" CapCase drives User::list itself against a pool that cannot connect and discriminates on the VERDICT, both arms being Status::Invalid: at the cap the value cannot be a well-formed keyset and answers the malformed-cursor verdict, over the cap the cap verdict answers first" }),
        (key("friends.pending", "cursor", External), Validated { cap: friendsapi::MAX_CURSOR_BYTES, basis: "friends::service::decode_cursor is the SAME authority User::list's row states — User::pending calls the identical helper before any store read, so the cursor cap and its verdict discrimination are shared, not restated. The \"friends pending cursor\" CapCase drives User::pending ITSELF on the list case's verdict discrimination" }),
        (key("friends.remove", "edge_id", External), Opaque { rationale: "opaque relation-edge UUID, bound as $1::uuid alongside the caller's user_id in store::view_edge/delete_tx; a value that is not a uuid raises 22P02, folded by friends::store::is_invalid_uuid into the same 404 an unknown edge id gets" }),
        (key("friends.request", "target_handle", External), Validated { cap: accountsapi::MAX_HANDLE_BYTES, basis: "friends deliberately owns no second const for this bound: User::request checks target_handle.len() against accountsapi::MAX_HANDLE_BYTES — the SAME authority accounts::handle_within_cap enforces for Directory::find_by_handle — before ever calling the directory. The \"friends request target handle\" CapCase drives User::request itself against a resolved-but-failing Directory, discriminating on status: an at-cap handle reaches (and is refused by) the directory and answers Unavailable, never Invalid, so only the cap's own rejection registers as Invalid" }),
        (key("groups.create", "join_policy", External), Opaque { rationale: "a closed vocabulary, not free text: groups::service::validate_policy matches the posted value against the three groupsapi join-policy consts (open/request/invite) and answers a &'static str, so the value that reaches a statement is the compiled literal and never the caller's bytes. Anything outside the set is refused with Status::Invalid before any store work, and the rejection names the ALLOWED values rather than echoing the input" }),
        (key("groups.create", "name", External), Validated { cap: groupsapi::MAX_NAME_BYTES, basis: "groups::service::validate_name runs as User::create's second statement — after the identity is read and before the transaction is opened, so no operator value has reached a statement. The \"groups create name\" CapCase drives User::create ITSELF against a pool that cannot connect and discriminates on STATUS: at the cap the name passes the guard, reaches the store and answers Internal; over the cap the guard answers Invalid first. Delete validate_name and the over-cap name reaches the dead store too, so the case goes red rather than passing on the column below it" }),
        (key("groups.decide", "decision", External), Opaque { rationale: "a closed vocabulary, not free text: groups::service::validate_decision matches the posted value against the two groupsapi decision consts (accept/reject) and answers a &'static str, so the value that reaches a statement is the compiled literal and never the caller's bytes. Anything outside the set is refused with Status::Invalid before any store work, and the rejection names the ALLOWED values rather than echoing the input" }),
        (key("groups.decide", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for decide; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.decide", "subject_id", External), Opaque { rationale: "opaque user UUID naming the subject of the decision, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for decide; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.invite", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for invite; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.invite", "target_handle", External), Validated { cap: accountsapi::MAX_HANDLE_BYTES, basis: "groups deliberately owns no second const for this bound: User::invite checks target_handle.len() against accountsapi::MAX_HANDLE_BYTES — the SAME authority accounts::handle_within_cap enforces for Directory::find_by_handle and the one friends::User::request checks — before the roster read and before the directory call. The \"groups invite target handle\" CapCase drives User::invite ITSELF against a pool that cannot connect, discriminating on status: at the cap the handle passes the guard and the op answers Internal off the dead store, so only the cap's own rejection registers as Invalid" }),
        (key("groups.join", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for join; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.leave", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for leave; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.listMine", "cursor", External), Validated { cap: groupsapi::MAX_CURSOR_BYTES, basis: "groups::service::decode_cursor applies MAX_CURSOR_BYTES as its first check after the empty-cursor arm — before the base64 decode, before the keyset halves are parsed and before any store read — and list_mine/members/pending all call it ahead of the page statement. The \"groups list mine cursor\" CapCase drives User::list_mine ITSELF against a pool that cannot connect and discriminates on the VERDICT rather than the status, because both arms are Status::Invalid: at the cap the filler cannot be a well-formed keyset and answers the malformed-cursor verdict, over the cap the cap verdict answers first" }),
        (key("groups.members", "cursor", External), Validated { cap: groupsapi::MAX_CURSOR_BYTES, basis: "groups::service::decode_cursor is the SAME authority list_mine's row states — page_group calls the identical helper before the visibility check and before any store read, so the cursor cap and its verdict discrimination are shared, not restated. The \"groups members cursor\" CapCase drives User::members ITSELF on the list_mine case's verdict discrimination" }),
        (key("groups.members", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for the member page; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.pending", "cursor", External), Validated { cap: groupsapi::MAX_CURSOR_BYTES, basis: "the same groups::service::decode_cursor call page_group makes for the member page — one helper, one cap, two ops. The \"groups pending cursor\" CapCase drives User::pending ITSELF on the list_mine case's verdict discrimination" }),
        (key("groups.pending", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for the pending page; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.respond", "decision", External), Opaque { rationale: "a closed vocabulary, not free text: groups::service::validate_decision matches the posted value against the two groupsapi decision consts (accept/reject) and answers a &'static str, so the value that reaches a statement is the compiled literal and never the caller's bytes. Anything outside the set is refused with Status::Invalid before any store work, and the rejection names the ALLOWED values rather than echoing the input" }),
        (key("groups.respond", "group_id", External), Opaque { rationale: "opaque group UUID, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for respond; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.roleOf", "group_id", Wire), Opaque { rationale: "opaque group UUID passed between domain capabilities, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for the roster predicate; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("groups.roleOf", "user_id", Wire), Opaque { rationale: "opaque user UUID passed between domain capabilities, bound as $1::uuid alongside the caller's own user_id in the statements groups::store runs for the roster predicate; every one of those helpers folds the 22P02 a non-uuid raises into the ABSENT-row answer (Ok(None)/empty rows), so a malformed id gets the same NotFound an unknown id gets and is never persisted, interpolated or echoed" }),
        (key("inventory.grant", "item_id", External), Opaque { rationale: "opaque catalog identifier accepted only when it exactly resolves to an existing inventory item" }),
        (key("inventory.listCharacter", "character_id", External), Opaque { rationale: "opaque character UUID authorized through characters::Ownership" }),
        (key("lorehub.branchHead", "branch", Wire), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's Revisions::branch_head refuses this branch with Invalid unless it is exactly 32 lowercase hex characters, as one of its first checks, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub branch head branch\" CapCase drives the op itself on the lorehubapi::Revisions impl with no loreserver, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.branchHead", "repository", Wire), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's Revisions::branch_head refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as one of its first checks, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub branch head repository\" CapCase drives the op itself on the lorehubapi::Revisions impl with no loreserver, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.defaultBranch", "repository", Wire), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's Revisions::default_branch refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub default branch repository\" CapCase drives the op itself on the lorehubapi::Revisions impl with no loreserver, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.addMember", "handle", External), Validated { cap: lorehub::conformance::MAX_HANDLE_BYTES, basis: "lorehub's User::add_member refuses a handle over lorehubapi::MAX_HANDLE_BYTES (pinned at compile time to accountsapi::MAX_HANDLE_BYTES) with Invalid as its first check after the user identity, before the id check, any statement, authz or the accounts lookup; the handle goes to accounts' find_by_handle only, bound and never interpolated. The \"lorehub add member handle\" CapCase drives the op itself as a user with no reachable database: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.addMember", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::add_member refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, after the handle and role caps and before any statement or authz call. The \"lorehub add member repository\" CapCase drives the op itself as a user with no reachable database, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.addMember", "role", External), Validated { cap: lorehub::conformance::MAX_ROLE_BYTES, basis: "lorehub's User::add_member refuses a role over lorehubapi::MAX_ROLE_BYTES (pinned at compile time to authzapi::MAX_NAME_BYTES) with Invalid after the handle cap and before the id check, any statement or authz; a role is then only matched against the kind's offered roles, never written unless it is one. The \"lorehub add member role\" CapCase drives the op itself as a user with no reachable database: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.changeMember", "user", External), Validated { cap: lorehub::conformance::MAX_USER_ID_BYTES, basis: "lorehub's User::change_member refuses an empty user id or one over lorehubapi::MAX_USER_ID_BYTES (pinned at compile time to authzapi::MAX_PRINCIPAL_ID_BYTES) with Invalid after the role cap and before the shown-role cap, the id check, any statement or authz; the id is only compared with the repository's holders and passed to authz's checked grant as the principal. The \"lorehub change member user\" CapCase drives the op itself as a user with no reachable database, every other field valid: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.changeMember", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::change_member refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, after the role, user and shown-role caps and before any statement or authz call. The \"lorehub change member repository\" CapCase drives the op itself as a user with no reachable database, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.changeMember", "role", External), Validated { cap: lorehub::conformance::MAX_ROLE_BYTES, basis: "lorehub's User::change_member refuses a role over lorehubapi::MAX_ROLE_BYTES (pinned at compile time to authzapi::MAX_NAME_BYTES) with Invalid as its first check after the user identity, before any statement or authz; a role is then only matched against the kind's offered roles, never written unless it is one. The \"lorehub change member role\" CapCase drives the op itself as a user with no reachable database, every other field valid: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.changeMember", "shown_role", External), Validated { cap: lorehub::conformance::MAX_ROLE_BYTES, basis: "lorehub's User::change_member refuses a shown role over lorehubapi::MAX_ROLE_BYTES with Invalid after the role and user caps and before the id check, any statement or authz; it is only compared with the member's role and passed to authz's checked grant as the expected role. The \"lorehub change member shown role\" CapCase drives the op itself as a user with no reachable database, every other field valid: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.create", "description", External), Validated { cap: lorehub::conformance::MAX_DESCRIPTION_BYTES, basis: "lorehub's User::create refuses a description over lorehubapi::MAX_DESCRIPTION_BYTES or holding a NUL with Invalid, after the name check and before the loreserver client, authz or the intent write; the description goes to loreserver only. The \"lorehub create description\" CapCase drives the op itself as a user with no bridge: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.create", "name", External), Validated { cap: lorehub::conformance::MAX_NAME_BYTES, basis: "lorehub's User::create runs service::check_name first, the same check register uses: a name outside loreserver's is_valid_name rule (only ASCII alphanumerics, '/', '-', '_' and '.', no empty or dot-leading segment) or one over lorehubapi::MAX_NAME_BYTES is Invalid before the loreserver client, authz or the intent write; the name is bound, never interpolated. The \"lorehub create name\" CapCase drives the op itself as a user with no bridge: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.delete", "confirm_name", External), Validated { cap: lorehub::conformance::MAX_NAME_BYTES, basis: "lorehub's User::delete refuses a confirm name over lorehubapi::MAX_NAME_BYTES with Invalid after the id check and before the loreserver client or any statement; it is only compared with the stored name, never written. The \"lorehub delete confirm name\" CapCase drives the op itself as a user with no bridge: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.delete", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::delete refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check after the user identity, before the loreserver client or any statement. The \"lorehub delete repository\" CapCase drives the op itself as a user with no bridge, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.list", "cursor", External), Validated { cap: lorehub::conformance::MAX_CURSOR_BYTES, basis: "lorehub's User::list refuses a cursor over lorehubapi::MAX_CURSOR_BYTES with Invalid before Service::list parses it, asks authz or reads a row; a parsed cursor is an authz page cursor or a repository id, bound and never interpolated. The \"lorehub list cursor\" CapCase drives the op itself as a user with a well-formed cursor and an authz that answers Unavailable: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.publicList", "cursor", External), Validated { cap: lorehub::conformance::MAX_CURSOR_BYTES, basis: "lorehub's User::public_list refuses a cursor over lorehubapi::MAX_CURSOR_BYTES with Invalid (the list_cursor check lorehub.list runs) before Service::readable parses it, asks authz or reads a row; a parsed cursor is an authz page cursor or a repository id, bound and never interpolated. The \"lorehub public list cursor\" CapCase drives the op itself with no identity, an anonymous client configured, a well-formed cursor and an authz that answers Unavailable: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.members", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::members refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check after the user identity, before any statement or authz call. The \"lorehub members repository\" CapCase drives the op itself as a user with no reachable database, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.mergedHeads", "candidates", Wire), Validated { cap: lorehub::conformance::REVISION_HEX_BYTES, basis: "lorehub's Revisions::merged_heads refuses more than lorehubapi::MAX_CANDIDATES candidates with Invalid, and each candidate unless it is exactly 64 lowercase hex characters, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub merged heads candidate\" CapCase drives the op itself with one candidate of the probed length, every other field valid, so at 64 bytes it is not Invalid and over it, and one byte under it, Invalid; the \"lorehub merged heads candidate count\" CapCase drives it with MAX_CANDIDATES valid candidates (not Invalid) and one more (Invalid)" }),
        (key("lorehub.mergedHeads", "head", Wire), Validated { cap: lorehub::conformance::REVISION_HEX_BYTES, basis: "lorehub's Revisions::merged_heads refuses this head with Invalid unless it is exactly 64 lowercase hex characters, as one of its first checks, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub merged heads head\" CapCase drives the op itself on the lorehubapi::Revisions impl with no loreserver, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.mergedHeads", "repository", Wire), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's Revisions::merged_heads refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as one of its first checks, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub merged heads repository\" CapCase drives the op itself on the lorehubapi::Revisions impl with no loreserver, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.mergedHeads", "stop_at", Wire), Validated { cap: lorehub::conformance::REVISION_HEX_BYTES, basis: "lorehub's Revisions::merged_heads refuses this stop at with Invalid unless it is exactly 64 lowercase hex characters, as one of its first checks, before it reads the loreserver client; with no loreserver configured it then answers Unavailable. The \"lorehub merged heads stop at\" CapCase drives the op itself on the lorehubapi::Revisions impl with no loreserver, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.protect", "branch", External), Validated { cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES, basis: "lorehub's User::protect refuses an empty branch name, one over lorehubapi::MAX_BRANCH_NAME_BYTES (loreserver's own branch name cap) or one holding a NUL with Invalid after the id check and before the loreserver client, any statement or authz; the name is only looked up in lorehub.branch_heads, bound and never interpolated, and never sent to loreserver (the branch id is). The \"lorehub protect branch\" CapCase drives the op itself as a user with no bridge: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.protect", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::protect refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check after the user identity, before the loreserver client, any statement or authz. The \"lorehub protect repository\" CapCase drives the op itself as a user with no bridge, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.removeMember", "user", External), Validated { cap: lorehub::conformance::MAX_USER_ID_BYTES, basis: "lorehub's User::remove_member refuses an empty user id or one over lorehubapi::MAX_USER_ID_BYTES (pinned at compile time to authzapi::MAX_PRINCIPAL_ID_BYTES) with Invalid as its first check after the user identity, before the shown-role cap, the id check, any statement or authz; the id is only compared with the repository's holders and passed to authz's checked revoke as the principal. The \"lorehub remove member user\" CapCase drives the op itself as a user with no reachable database, every other field valid: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.removeMember", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::remove_member refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, after the user and shown-role caps and before any statement or authz call. The \"lorehub remove member repository\" CapCase drives the op itself as a user with no reachable database, every other field valid, so at the cap it is not Invalid and over it, and one byte under it, Invalid" }),
        (key("lorehub.removeMember", "shown_role", External), Validated { cap: lorehub::conformance::MAX_ROLE_BYTES, basis: "lorehub's User::remove_member refuses a shown role over lorehubapi::MAX_ROLE_BYTES with Invalid after the user cap and before the id check, any statement or authz; it is only compared with the member's role and passed to authz's checked revoke as the expected role. The \"lorehub remove member shown role\" CapCase drives the op itself as a user with no reachable database, every other field valid: at the cap it answers Internal from the registration read, over it Invalid" }),
        (key("lorehub.locks", "branch", External), Validated { cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES, basis: "lorehub's User::locks refuses a branch name over lorehubapi::MAX_BRANCH_NAME_BYTES or one holding a NUL with Invalid after the id check and before the cursor, the bridge check, any statement or authz (an empty one is every branch); the name is only compared with lorehub.branch_heads.name, bound and never interpolated. The \"lorehub locks branch\" CapCase drives the op itself as a user with no bridge: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.locks", "cursor", External), Validated { cap: lorehub::conformance::MAX_CURSOR_BYTES, basis: "lorehub's User::locks refuses a cursor over lorehubapi::MAX_CURSOR_BYTES with Invalid after the id and branch checks before it parses the cursor as the admin Locks table's (admin::parse_lock_cursor, a microsecond count and three hex keys), asks authz or reads a row; the parsed keys are bound and never interpolated. The \"lorehub locks cursor\" CapCase drives the op itself as a user with no bridge and a well-formed cursor: at the cap it answers Unavailable from the missing bridge, over it Invalid" }),
        (key("lorehub.locks", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::locks refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check after the user identity, before the bridge check, any statement or authz call; the repository is then only read from lorehub.repositories and lorehub.locks, bound, and passed to authz as the resource. The \"lorehub locks repository\" CapCase drives the op itself as a user with no bridge, every other field valid, so at the cap it answers Unavailable from the missing bridge and over it, and one byte under it, Invalid" }),
        (key("lorehub.publicLocks", "branch", External), Validated { cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES, basis: "lorehub's User::public_locks runs lorehub.locks' checks (LorehubUser::repository_locks) as the anonymous client: a branch name over lorehubapi::MAX_BRANCH_NAME_BYTES or one holding a NUL is Invalid after the id check and before the cursor, the bridge check, any statement or authz; the name is only compared with lorehub.branch_heads.name, bound and never interpolated. The \"lorehub public locks branch\" CapCase drives the op itself with no identity, an anonymous client configured and no bridge: at the cap it answers Unavailable, over it Invalid" }),
        (key("lorehub.publicLocks", "cursor", External), Validated { cap: lorehub::conformance::MAX_CURSOR_BYTES, basis: "lorehub's User::public_locks runs lorehub.locks' checks (LorehubUser::repository_locks): a cursor over lorehubapi::MAX_CURSOR_BYTES is Invalid after the id and branch checks, before it is parsed as the admin Locks table's (admin::parse_lock_cursor), authz is asked or a row read; the parsed keys are bound and never interpolated. The \"lorehub public locks cursor\" CapCase drives the op itself with no identity, an anonymous client configured, no bridge and a well-formed cursor: at the cap it answers Unavailable from the missing bridge, over it Invalid" }),
        (key("lorehub.publicLocks", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::public_locks runs lorehub.locks' checks (LorehubUser::repository_locks): the repository is Invalid unless it is exactly 32 lowercase hex characters, its first check, before the bridge check, any statement or authz call; it is then only read from lorehub.repositories and lorehub.locks, bound, and passed to authz as the resource. The \"lorehub public locks repository\" CapCase drives the op itself with no identity, an anonymous client configured and no bridge, every other field valid, so at the cap it answers Unavailable from the missing bridge and over it, and one byte under it, Invalid" }),
        (key("lorehub.myLocks", "cursor", External), Validated { cap: lorehub::conformance::MAX_CURSOR_BYTES, basis: "lorehub's User::my_locks refuses a cursor over lorehubapi::MAX_CURSOR_BYTES with Invalid as its first check after the user identity, before it parses the cursor as the admin Locks table's (admin::parse_lock_cursor, a microsecond count and three hex keys), asks authz or reads a row; the parsed keys are bound and never interpolated. The \"lorehub my locks cursor\" CapCase drives the op itself as a user with no bridge and a well-formed cursor: at the cap it answers Unavailable from the missing bridge, over it Invalid" }),
        (key("lorehub.users", "ids", External), Validated { cap: lorehub::conformance::MAX_USER_ID_BYTES, basis: "lorehub's User::users refuses more than lorehubapi::MAX_USER_IDS ids with Invalid, and an empty id or one over lorehubapi::MAX_USER_ID_BYTES, after the id check and before any statement or authz call; the ids then go only to accounts' Directory::users_by_id, which leaves out an id naming no user. The \"lorehub users id\" CapCase drives the op itself as a user with no reachable database, one id of the probed length, so at the cap it is not Invalid and one byte over it Invalid; the \"lorehub users id count\" CapCase drives it with MAX_USER_IDS valid ids (not Invalid) and one more (Invalid)" }),
        (key("lorehub.users", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::users refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check after the user identity, before any statement or authz call; the repository is then only read from lorehub.repositories, bound, and passed to authz. The \"lorehub users repository\" CapCase drives the op itself as a user with no reachable database, every other field valid, so at 32 characters it is not Invalid and either side of it Invalid" }),
        (key("lorehub.setVisibility", "repository", External), Validated { cap: lorehub::conformance::ID_HEX_BYTES, basis: "lorehub's User::set_visibility refuses this repository with Invalid unless it is exactly 32 lowercase hex characters, as its first check after the user identity, before any statement or authz call; the repository is then only read from lorehub.repositories, bound, and passed to authz as the resource. The \"lorehub set visibility repository\" CapCase drives the op itself as a user with no reachable database and an anonymous client configured, every other field valid, so at the cap it answers Internal from the registration read and over it, and one byte under it, Invalid" }),
        (key("match.report", "Loser", External), Validated { cap: 128, basis: "match_module::validate_participant is called by Match::report for every new loser before rating or the insert, but AFTER the replay lookup reads the store, so a zero-I/O probe of the op cannot reach it: the \"match loser\" CapCase calls validate_participant directly and does not prove report calls it" }),
        (key("match.report", "ReportId", External), Validated { cap: 128, basis: "match_module::validate_report_id is the first statement of Match::report, before the replay lookup. The \"match report id\" CapCase drives Match::report ITSELF against a pool that cannot connect, so at the cap the id reaches the lookup and answers Internal and over it the guard answers Invalid first" }),
        (key("match.report", "Winner", External), Validated { cap: 128, basis: "match_module::validate_participant is called by Match::report for every new winner before rating or the insert, but AFTER the replay lookup reads the store, so a zero-I/O probe of the op cannot reach it: the \"match winner\" CapCase calls validate_participant directly and does not prove report calls it" }),
        (key("notifications.delete", "notification_id", External), Opaque { rationale: "opaque notification UUID, bound as $1::uuid in the DELETE's own predicate alongside the caller's user_id; a value that is not a uuid raises 22P02, which notifications::is_invalid_uuid folds into the same 404 an unknown id gets, so it is never persisted, interpolated or echoed" }),
        (key("notifications.list", "cursor", External), Validated { cap: notificationsapi::MAX_CURSOR_BYTES, basis: "notifications::service::decode_cursor applies MAX_CURSOR_BYTES as its first check after the empty-cursor arm — before the base64 decode, before the keyset halves are parsed and before any store read — and notificationsapi::User::list calls it ahead of Store::page_by_user. The \"notifications list cursor\" CapCase drives that op ITSELF against a pool that cannot connect, and discriminates on the VERDICT rather than the status because both arms are Status::Invalid: at the cap the value cannot be a well-formed keyset and answers the malformed-cursor verdict, over the cap the cap verdict answers first. Delete the cap and the over-cap value falls through to malformed; delete the decode_cursor call and both arms reach the dead store and answer Internal — either way the case goes red" }),
        (key("notifications.list", "kind", External), Opaque { rationale: "list filter: bound as a text parameter in an equality predicate (kind = $4) of the page's own SELECT, which also binds the caller's user_id; it is never persisted, interpolated or echoed, so its length reaches no column" }),
        (key("notifications.list", "repository", External), Opaque { rationale: "list filter: bound as a text parameter in an equality predicate (repository = $3) of the page's own SELECT, which also binds the caller's user_id; it is never persisted, interpolated or echoed, so its length reaches no column" }),
        (key("notifications.markAllRead", "kind", External), Opaque { rationale: "mark_all_read filter, the list's kind filter: bound as a text parameter in an equality predicate (kind = $5) of the UPDATE's own WHERE, which also binds the caller's user_id; it is never persisted, interpolated or echoed, so its length reaches no column" }),
        (key("notifications.markAllRead", "repository", External), Opaque { rationale: "mark_all_read filter, the list's repository filter: bound as a text parameter in an equality predicate (repository = $4) of the UPDATE's own WHERE, which also binds the caller's user_id; it is never persisted, interpolated or echoed, so its length reaches no column" }),
        (key("notifications.markAllRead", "up_to", External), Validated { cap: notificationsapi::MAX_CURSOR_BYTES, basis: "up_to is a Page.newest position, decoded by the SAME notifications::service::decode_cursor notifications.list's cursor row states — User::mark_all_read calls it before the UPDATE, and refuses its empty arm too. The \"notifications mark all read up_to\" CapCase drives User::mark_all_read ITSELF against a pool that cannot connect, on the list case's verdict discrimination: at the cap the value answers the malformed-cursor verdict, over the cap the cap verdict answers first; delete the decode_cursor call and both arms reach the dead store and answer Internal" }),
        (key("notifications.markRead", "notification_id", External), Opaque { rationale: "opaque notification UUID, bound as $1::uuid in the UPDATE's own predicate alongside the caller's user_id; a value that is not a uuid raises 22P02, which notifications::is_invalid_uuid folds into the same 404 an unknown id gets, so it is never persisted, interpolated or echoed" }),
        (key("party.accept", "invite_id", External), Opaque { rationale: "opaque invite UUID: party::service::uuid_arg answers Status::Invalid for any value that is not a uuid shape before a statement runs, and an accepted value is lowercased and bound as a parameter, never interpolated or echoed" }),
        (key("party.decline", "invite_id", External), Opaque { rationale: "opaque invite UUID: party::service::uuid_arg answers Status::Invalid for any value that is not a uuid shape before a statement runs, and an accepted value is lowercased and bound as a parameter, never interpolated or echoed" }),
        (key("party.invite", "target_handle", External), Validated { cap: accountsapi::MAX_HANDLE_BYTES, basis: "party deliberately owns no second const for this bound: User::invite checks target_handle.len() against accountsapi::MAX_HANDLE_BYTES — the SAME authority accounts::handle_within_cap enforces for Directory::find_by_handle — before the leadership read and before the directory call. The \"party invite target handle\" CapCase drives User::invite ITSELF against a pool that cannot connect, discriminating on status: at the cap the handle passes the guard and the op answers Internal off the dead store, so only the cap's own rejection registers as Invalid" }),
        (key("party.kick", "user_id", External), Opaque { rationale: "opaque user UUID: party::service::uuid_arg answers Status::Invalid for any value that is not a uuid shape before a statement runs, and an accepted value is lowercased and bound as a parameter, never interpolated or echoed" }),
        (key("party.promote", "user_id", External), Opaque { rationale: "opaque user UUID: party::service::uuid_arg answers Status::Invalid for any value that is not a uuid shape before a statement runs, and an accepted value is lowercased and bound as a parameter, never interpolated or echoed" }),
        (key("party.setReady", "state", External), Opaque { rationale: "a closed vocabulary, not free text: party::service::validate_state matches the posted value against the two compiled ready-state literals and answers a &'static str, so the value that reaches a statement is the compiled literal and never the caller's bytes; anything outside the set is Status::Invalid before any store work" }),
        (key("rating.mmr", "player_id", Wire), Opaque { rationale: "opaque player UUID passed between domain capabilities" }),
        (key("review.close", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::close calls it first. The \"review close merge request id\" CapCase drives User::close itself" }),
        (key("review.comment", "body", External), Validated { cap: reviewapi::MAX_BODY_BYTES, basis: "review::checks::check_text refuses an empty body, one over MAX_BODY_BYTES and one holding a NUL before the merge request is read, authz is asked or any statement runs. The \"review comment body\" CapCase drives User::comment itself: at the cap it fails on the store read, over it Invalid" }),
        (key("review.comment", "file", External), Validated { cap: reviewapi::MAX_FILE_BYTES, basis: "review::checks::check_text refuses a file over MAX_FILE_BYTES or holding a NUL before the merge request is read or any statement runs; the file is bound, never interpolated. The \"review comment file\" CapCase drives User::comment itself" }),
        (key("review.comment", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states: User::comment calls it first, so over MAX_ID_BYTES is Invalid and any other id that is not uuid text NotFound before any store read. The \"review comment merge request id\" CapCase drives User::comment itself" }),
        (key("review.comment", "side", External), Opaque { rationale: "a closed vocabulary, not free text: User::comment admits only old or new with a line above 0 and only the empty side with line 0, answering Status::Invalid for anything else before the merge request is read, authz is asked or any statement runs; the side is bound, never interpolated" }),
        (key("review.comment", "revision", External), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision admits only REVISION_LEN lowercase hex characters (an empty revision means none) before any store read. The \"review comment revision\" CapCase drives User::comment itself (exact: one admitted length)" }),
        (key("review.comment", "thread_root", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::comment_id refuses a thread root over MAX_ID_BYTES with the id_over_cap message and any other id that is not uuid text as no comment of this merge request, both Invalid and before any store read; a uuid is bound, never interpolated. The \"review comment thread root\" CapCase drives User::comment itself and discriminates on the message, both arms being Status::Invalid" }),
        (key("review.create", "description", External), Validated { cap: reviewapi::MAX_DESCRIPTION_BYTES, basis: "review::checks::check_create_bounds refuses a description over MAX_DESCRIPTION_BYTES before authz, the directory, lorehub or any store write. The \"review create description\" CapCase drives User::create itself with authz down: at the cap it answers Unavailable, over it Invalid" }),
        (key("review.create", "labels", External), Validated { cap: reviewapi::MAX_LABEL_BYTES, basis: "review::checks::check_create_bounds refuses an empty label, one over MAX_LABEL_BYTES and more than MAX_LABELS labels before authz or any store write; the labels are stored as given. The \"review create label\" CapCase drives User::create itself with one label at the probed length, and \"review create label count\" the count cap" }),
        (key("review.create", "repository", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id admits only LORE_ID_LEN lowercase hex characters, before authz is asked or the id is bound in a statement. The \"review create repository\" CapCase drives User::create itself (exact: one admitted length)" }),
        (key("review.create", "reviewers", External), Validated { cap: accountsapi::MAX_HANDLE_BYTES, basis: "review owns no second const for a handle: check_create_bounds refuses a reviewer handle over accountsapi::MAX_HANDLE_BYTES, the bound accounts::handle_within_cap enforces for Directory::find_by_handle, one holding a NUL and more than MAX_REVIEWERS handles, before authz or the directory is reached; the handle stored is the directory's, never the posted one. The \"review create reviewer\" CapCase drives User::create itself with one handle at the probed length, and \"review create reviewer count\" the count cap" }),
        (key("review.create", "source_branch", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id admits only LORE_ID_LEN lowercase hex characters, before authz, lorehub or any statement. The \"review create source branch\" CapCase drives User::create itself (exact: one admitted length)" }),
        (key("review.create", "target_branch", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id admits only LORE_ID_LEN lowercase hex characters, before authz, lorehub or any statement. The \"review create target branch\" CapCase drives User::create itself (exact: one admitted length)" }),
        (key("review.create", "title", External), Validated { cap: reviewapi::MAX_TITLE_BYTES, basis: "review::checks::check_create_bounds refuses an empty title and one over MAX_TITLE_BYTES before authz or any store write. The \"review create title\" CapCase drives User::create itself with authz down: at the cap it answers Unavailable, over it Invalid" }),
        (key("review.edit", "description", External), Validated { cap: reviewapi::MAX_DESCRIPTION_BYTES, basis: "review::checks::check_title_description is the SAME authority review.create's description row states: User::edit calls it before the merge request is read, authz is asked or any statement runs. The \"review edit description\" CapCase drives User::edit itself: at the cap it fails on the store read, over it Invalid" }),
        (key("review.edit", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::edit calls it first. The \"review edit merge request id\" CapCase drives User::edit itself" }),
        (key("review.edit", "title", External), Validated { cap: reviewapi::MAX_TITLE_BYTES, basis: "review::checks::check_title_description is the SAME authority review.create's title row states: User::edit refuses an empty title, one over MAX_TITLE_BYTES and one holding a NUL before the merge request is read (User::readable reads it before authz is asked) or any statement runs. The \"review edit title\" CapCase drives User::edit itself: at the cap it fails on the store read, over it Invalid; review::conformance::conformance_edit_title_nul_rejected drives it with a NUL in a title of valid length on the same dead pool and down authz and gets Invalid (asserted by review's edit_tests)" }),
        (key("review.get", "cursor", External), Validated { cap: reviewapi::MAX_CURSOR_BYTES, basis: "review::checks::decode_cursor checks MAX_CURSOR_BYTES before the base64 decode, before the keyset halves are parsed and before any store read; User::get calls it ahead of the merge request read. The \"review get cursor\" CapCase drives User::get itself and discriminates on the verdict, both arms being Status::Invalid: at the cap the filler is the malformed-cursor verdict, over it the cap verdict answers first" }),
        (key("review.get", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id refuses an id over MAX_ID_BYTES as Invalid and answers any other id that is not uuid text NotFound, before any store read; a uuid is bound as text, never interpolated. The \"review get merge request id\" CapCase drives User::get itself: at the cap NotFound, over it Invalid" }),
        (key("review.list", "author_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::check_text refuses an author id over MAX_ID_BYTES or holding a NUL before authz is asked or any statement runs; the id is bound, never interpolated, and one naming no user answers an empty page. The \"review list author id\" CapCase drives User::list itself" }),
        (key("review.list", "cursor", External), Validated { cap: reviewapi::MAX_CURSOR_BYTES, basis: "review::checks::decode_cursor is the SAME authority review.get's row states: User::list calls it before authz and before Store::list, so the cap and its verdict discrimination are shared. The \"review list cursor\" CapCase drives User::list itself" }),
        (key("review.list", "repository", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id admits only the empty repository (every readable one) and LORE_ID_LEN lowercase hex characters, before authz is asked or the id is bound in a statement. The \"review list repository\" CapCase drives User::list itself (exact: one admitted length); the empty value is proven by the list unit tests in modules/review/src/list_tests.rs, not by the CapCase" }),
        (key("review.list", "reviewer_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::check_text refuses a reviewer id over MAX_ID_BYTES or holding a NUL before authz is asked or any statement runs; the id is bound, never interpolated, and one naming no reviewer answers an empty page. The \"review list reviewer id\" CapCase drives User::list itself" }),
        (key("review.list", "state", External), Opaque { rationale: "a closed vocabulary, not free text: User::list matches the posted value against \"\", open, closed and merged and answers Status::Invalid for anything else before authz or any statement, so no other value is persisted, interpolated or echoed" }),
        (key("review.rules", "repository", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id admits only LORE_ID_LEN lowercase hex characters, before authz is asked or the id is bound in a statement. The \"review rules repository\" CapCase drives User::rules itself (exact: one admitted length)" }),
        (key("review.setRules", "repository", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id is the SAME authority review.rules' row states: User::set_rules calls it before the rules' bounds, before authz is asked and before the id is bound in a statement. The \"review set rules repository\" CapCase drives User::set_rules itself (exact: one admitted length)" }),
        (key("review.openCounts", "repositories", External), Validated { cap: review::conformance::ID_HEX_BYTES, basis: "review::checks::check_lore_id admits only LORE_ID_LEN lowercase hex characters for each id; User::open_counts refuses more than MAX_COUNTED_REPOSITORIES ids, then any malformed one, before authz is asked or an id is bound in a statement. The \"review open counts repository\" CapCase drives User::open_counts itself with one id (exact: one admitted length), and \"review open counts repository count\" the count cap" }),
        (key("review.overrideReview", "head", External), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision is the SAME authority review.review's head row states: User::override_review calls it right after the merge request id, before the merge request is read or any statement runs; the head is bound, compared for equality with the source head in the override's UPDATE and stored only when equal. The \"review override head\" CapCase drives User::override_review itself (exact: one admitted length)" }),
        (key("review.overrideReview", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::override_review calls it first. The \"review override merge request id\" CapCase drives User::override_review itself" }),
        (key("review.overrideReview", "reason", External), Validated { cap: reviewapi::MAX_OVERRIDE_REASON_BYTES, basis: "review::checks::check_text refuses an empty reason, one over MAX_OVERRIDE_REASON_BYTES and one holding a NUL before the merge request is read or any statement runs; the reason is bound, stored and posted as a comment body well under MAX_BODY_BYTES. The \"review override reason\" CapCase drives User::override_review itself: at the cap it fails on the store read, over it Invalid" }),
        (key("review.ready", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::ready calls it first. The \"review ready merge request id\" CapCase drives User::ready itself" }),
        (key("review.reopen", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::reopen calls it first. The \"review reopen merge request id\" CapCase drives User::reopen itself" }),
        (key("review.resolve", "comment_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::comment_id is the SAME authority review.comment's thread_root row states: User::resolve calls it before any store read. The \"review resolve comment id\" CapCase drives User::resolve itself and discriminates on the message" }),
        (key("review.resolve", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::resolve calls it first. The \"review resolve merge request id\" CapCase drives User::resolve itself" }),
        (key("review.review", "body", External), Validated { cap: reviewapi::MAX_BODY_BYTES, basis: "review::checks::check_text refuses a body over MAX_BODY_BYTES or holding a NUL before the merge request is read or any statement runs; an empty body stores no comment. The \"review review body\" CapCase drives User::review itself" }),
        (key("review.review", "head", External), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision admits only REVISION_LEN lowercase hex characters (an empty head skips the comparison) before the merge request is read or any statement runs; the head is bound, compared for equality with the merge request's source head and never stored. The \"review review head\" CapCase drives User::review itself (exact: one admitted length)" }),
        (key("review.review", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::review calls it first. The \"review review merge request id\" CapCase drives User::review itself" }),
        (key("review.review", "verdict", External), Opaque { rationale: "a closed vocabulary, not free text: User::review matches the posted value against approve and request_changes and answers Status::Invalid for anything else before any store read; the event carries only an admitted value and the stored state is the matching reviewer constant" }),
        (key("review.setReviewers", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::set_reviewers calls it first. The \"review set reviewers merge request id\" CapCase drives User::set_reviewers itself" }),
        (key("review.setReviewers", "reviewers", External), Validated { cap: accountsapi::MAX_HANDLE_BYTES, basis: "review::checks::check_reviewer_handles is the SAME authority review.create's reviewers row states: User::set_reviewers calls it before the merge request is read or the directory is asked, refusing a handle over accountsapi::MAX_HANDLE_BYTES or holding a NUL and more than MAX_REVIEWERS handles; the handle stored is the directory's, never the posted one. The \"review set reviewers reviewer\" CapCase drives User::set_reviewers itself with one handle at the probed length, and \"review set reviewers reviewer count\" the count cap" }),
        (key("review.viewed", "file", External), Validated { cap: reviewapi::MAX_FILE_BYTES, basis: "review::checks::check_text refuses an empty file, one over MAX_FILE_BYTES and one holding a NUL before the merge request is read or any statement runs. The \"review viewed file\" CapCase drives User::viewed itself" }),
        (key("review.viewed", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::viewed calls it first. The \"review viewed merge request id\" CapCase drives User::viewed itself" }),
        (key("review.viewed", "revision", External), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision admits only REVISION_LEN lowercase hex characters on a mark and an unmark alike, before any store read. The \"review viewed revision\" CapCase drives User::viewed itself (exact: one admitted length)" }),
        (key("review.viewedFiles", "cursor", External), Validated { cap: reviewapi::MAX_VIEWED_CURSOR_BYTES, basis: "review::checks::decode_file_cursor checks MAX_VIEWED_CURSOR_BYTES before the base64 decode and refuses a cursor that is not base64 or not UTF-8 and a decoded file that is empty, over MAX_FILE_BYTES or holding a NUL, before any store read. The \"review viewed files cursor\" CapCase drives User::viewed_files itself and discriminates on the verdict, both arms being Status::Invalid: at the cap the filler decodes to bytes that are not UTF-8 and is refused as malformed, over it the cap verdict answers first" }),
        (key("review.viewedFiles", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::viewed_files calls it first. The \"review viewed files merge request id\" CapCase drives User::viewed_files itself" }),
        (key("storage.delete", "collection", External), Validated { cap: storageapi::MAX_COLLECTION_BYTES, basis: "storage::service::validate_address is the SAME authority the put rows state — User::delete calls it as its second statement, after the identity is read and before any store work, so the collection bound and its wording are shared, not restated. The \"storage delete collection\" CapCase drives User::delete ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("storage.delete", "key", External), Validated { cap: storageapi::MAX_KEY_BYTES, basis: "the key half of the same storage::service::validate_address call User::delete makes before any store work; one helper words the collection and key verdicts identically. The \"storage delete key\" CapCase drives User::delete ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("storage.get", "collection", External), Validated { cap: storageapi::MAX_COLLECTION_BYTES, basis: "storage::service::validate_address, called by User::get before any store work — the same helper put and delete call, so the three ops cannot drift to different bounds. The \"storage get collection\" CapCase drives User::get ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("storage.get", "key", External), Validated { cap: storageapi::MAX_KEY_BYTES, basis: "the key half of the same storage::service::validate_address call User::get makes before any store work. The \"storage get key\" CapCase drives User::get ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("storage.get", "owner_id", External), Opaque { rationale: "opaque user UUID naming the object's owner, never text this module parses: it is bound as $1::uuid into store::VISIBLE_SQL beside the caller's own id, and the statement's uuid equality — not a Rust string compare — is what lets a caller reading its own object echo its id back in any DB-equal spelling. A nonexistent object, another owner's private object, a malformed owner id and a malformed caller id collapse into ONE NotFound, so the field cannot discriminate; a length verdict would be the only answer that told a caller its address named something real. The empty string is the sole value read in Rust, and it means the caller's own id" }),
        (key("storage.list", "collection", External), Validated { cap: storageapi::MAX_COLLECTION_BYTES, basis: "storage::service::validate_segment applied to the collection as User::list's second statement — the same authority validate_address wraps for the addressed ops, called directly here because list names no key. The \"storage list collection\" CapCase drives User::list ITSELF with no cursor against a pool that cannot connect, so at the cap it answers Internal and over it Invalid" }),
        (key("storage.list", "cursor", External), Validated { cap: storageapi::MAX_CURSOR_BYTES, basis: "storage::service::cursor_within_cap runs ahead of the paging read, before the cursor is decoded and before the limit is resolved. The \"storage list cursor\" CapCase drives User::list ITSELF against a pool that cannot connect and discriminates on the MESSAGE rather than the status, because the decoder behind this cap answers Invalid for an at-cap filler too — as a MALFORMED cursor, a different verdict from the cap's own" }),
        (key("storage.put", "acl", External), Opaque { rationale: "a closed vocabulary, not free text: storage::service::validate_acl matches the posted value against the two storageapi acl consts (private/public_read) plus the EMPTY string, which means leave the acl unchanged so a value-only write cannot silently un-share an object. Anything outside that set is Status::Invalid before any store work. An accepted value is NOT normalized to a compiled literal: User::put binds the caller's own acl string straight into Store::create_object's call of storage.create_object, whose INSERT stores it, and Store::cas_object's COALESCE($6::text, acl) — the closed vocabulary is what constrains it, not a substitution ahead of the statement" }),
        (key("storage.put", "collection", External), Validated { cap: storageapi::MAX_COLLECTION_BYTES, basis: "storage::service::validate_address runs as User::put's second statement, after the identity is read and before the store is touched. The \"storage put collection\" CapCase drives that op ITSELF against a pool that cannot connect and discriminates on STATUS: at the cap the collection passes the guard, reaches the store and answers Internal; over the cap the guard answers Invalid first. Delete the guard and the over-cap value reaches the dead store too, so the case goes red rather than passing on the storage_collection_len_check CHECK below it" }),
        (key("storage.put", "key", External), Validated { cap: storageapi::MAX_KEY_BYTES, basis: "the key half of the same storage::service::validate_address call, with its own \"storage put key\" CapCase on User::put and the same status discrimination — both halves sit in the table's btree primary key, where an uncapped value is a 54000 no error mapping can turn into the 400 the contract promises" }),
        (key("storage.put", "value", External), Validated { cap: storageapi::MAX_VALUE_BYTES, basis: "storage::service::validate_value checks the byte length BEFORE it parses the document, inside User::put and ahead of the store. This cap is deliberately NOT paired with storage_value_len_check: the CHECK measures NORMALIZED jsonb text — whitespace dropped, keys reordered, escapes and numbers rewritten — which is a different byte string at a deliberately different number, so it is a backstop rather than a twin and the COLUMN_CAPS pairing must exclude it. The \"storage put value\" CapCase drives User::put ITSELF with a document that is well-formed at every length, so only its length can decide the verdict" }),
        (key("tracker.addArea", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.addArea", "name", External), Validated { cap: trackerapi::MAX_AREA_NAME_BYTES, basis: "tracker validates the name (1 to MAX_AREA_NAME_BYTES, tracker::areas::check_name) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker add area name\" CapCase drives User::add_area itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.addMember", "handle", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the handle (at most MAX_HANDLE_BYTES, as accounts caps it) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker add member handle\" CapCase drives User::add_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.addMember", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.addMember", "role", External), Validated { cap: trackerapi::MAX_ROLE_BYTES, basis: "tracker validates the role (at most MAX_ROLE_BYTES) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker add member role\" CapCase drives User::add_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.archiveArea", "area", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::areas checks it with is_uuid(area_id) after administered has read the project and checked the caller's admin, and answers NotFound for anything else before any area statement, so a malformed id is never stored, interpolated or echoed" }),
        (key("tracker.archiveArea", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.areas", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.changeMember", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.changeMember", "role", External), Validated { cap: trackerapi::MAX_ROLE_BYTES, basis: "tracker validates the role (at most MAX_ROLE_BYTES) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker change member role\" CapCase drives User::change_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.changeMember", "shown_role", External), Validated { cap: trackerapi::MAX_ROLE_BYTES, basis: "tracker validates shown_role (at most MAX_ROLE_BYTES, in tracker::members::target) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker change member shown role\" CapCase drives User::change_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.changeMember", "user", External), Validated { cap: trackerapi::MAX_USER_ID_BYTES, basis: "tracker validates the user id (non-empty, at most MAX_USER_ID_BYTES, in tracker::members::target) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker change member user\" CapCase drives User::change_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.claim", "claimed_for", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the claimed_for handle (at most MAX_HANDLE_BYTES, in tracker::claims::Projects::item_claim) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker claim claimed for\" CapCase drives Items::claim itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.claim", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.claim", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::claims::Projects::item_claim) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker claim model\" CapCase drives Items::claim itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.comment", "body", External), Validated { cap: trackerapi::MAX_COMMENT_BYTES, basis: "tracker validates the body (1 to MAX_COMMENT_BYTES, in tracker::links::check_comment) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker comment body\" CapCase drives Items::comment itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.comment", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.comment", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::links::check_comment) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker comment model\" CapCase drives Items::comment itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.comment", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::links::check_comment) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker comment on behalf of\" CapCase drives Items::comment itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.commits", "agent_type", External), Validated { cap: trackerapi::MAX_TRAILER_VALUE_BYTES, basis: "tracker validates the agent_type (at most MAX_TRAILER_VALUE_BYTES, in tracker::commits::commit_page) before its first pool, authz or directory call and answers Invalid over the cap; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker commits agent type\" CapCase drives Items::commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.commits", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the project id, a repository, a signature and a time in microseconds, bound parameters, never interpolated) only after the project is read, and one malformed or of another project is Invalid; the \"tracker commits cursor\" CapCase drives Items::commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.commits", "item", External), Opaque { rationale: "an item key: tracker::items::parse_key answers Invalid for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and only the parsed number is a bound parameter, never interpolated or echoed" }),
        (key("tracker.commits", "kind", External), Validated { cap: trackerapi::MAX_TRAILER_VALUE_BYTES, basis: "tracker validates the kind (at most MAX_TRAILER_VALUE_BYTES, in tracker::commits::commit_page) before its first pool, authz or directory call and answers Invalid over the cap; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker commits kind\" CapCase drives Items::commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.commits", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::commits::commit_page through tracker::items::check_model) before its first pool, authz or directory call and answers Invalid over the cap; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker commits model\" CapCase drives Items::commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.commits", "plan", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the plan (empty or a document slug, at most MAX_SLUG_BYTES, tracker::documents::is_slug, in tracker::commits::commit_page) before its first pool, authz or directory call and answers Invalid otherwise; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker commits plan\" CapCase drives Items::commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.commits", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::commits answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.commits", "pushed_by", External), Opaque { rationale: "a user id: empty or a canonical lowercase uuid (tracker::service::is_uuid), anything else Invalid before any statement or authz call; it is a bound parameter, never interpolated or echoed" }),
        (key("tracker.commits", "repository", External), Opaque { rationale: "a Lore repository id: empty or 32 lowercase hex digits (tracker::service::is_repository_or_empty), anything else Invalid before any statement or authz call; it is a bound parameter, never interpolated or echoed" }),
        (key("tracker.commits", "task", External), Opaque { rationale: "an item key: tracker::items::parse_key answers Invalid for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and only the parsed number is a bound parameter, never interpolated or echoed" }),
        (key("tracker.create", "description", External), Validated { cap: trackerapi::MAX_DESCRIPTION_BYTES, basis: "tracker validates the description (at most MAX_DESCRIPTION_BYTES, in tracker::service::check_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create description\" CapCase drives User::create itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.create", "key", External), Validated { cap: trackerapi::MAX_KEY_LEN, basis: "tracker validates the key (MIN_KEY_LEN to MAX_KEY_LEN ASCII uppercase letters, trackerapi::check_key) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create key\" CapCase drives User::create itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.create", "name", External), Validated { cap: trackerapi::MAX_NAME_BYTES, basis: "tracker validates the name (1 to MAX_NAME_BYTES, in tracker::service::check_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create name\" CapCase drives User::create itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.createItem", "area", External), Opaque { rationale: "empty or an opaque uuid: tracker::items::check_create answers Invalid for anything else before any statement or authz call, and tracker.create_item matches it against the project's live areas, so it is never interpolated; a refusal names the live areas, never the value" }),
        (key("tracker.createItem", "body", External), Validated { cap: trackerapi::MAX_BODY_BYTES, basis: "tracker validates the body (at most MAX_BODY_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item body\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "claim_token", External), Validated { cap: trackerapi::MAX_CLAIM_TOKEN_BYTES, basis: "tracker validates the claim token (at most MAX_CLAIM_TOKEN_BYTES, in tracker::items::check_create via tracker::claims::check_token; it must be a canonical uuid; compared as uuid with the stored tokens in tracker.create_item, a bound parameter never interpolated or echoed) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item claim token\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so a uuid at the cap passes its guard and answers NotFound, and any other non-empty value (over the cap, or a non-uuid at or under it) Invalid" }),
        (key("tracker.createItem", "delegate", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the delegate handle (at most MAX_HANDLE_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item delegate\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "distinct_because", External), Validated { cap: trackerapi::MAX_REASON_BYTES, basis: "tracker validates distinct_because (at most MAX_REASON_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the stored value is a bound parameter written into the changes of the item's first history row under distinct_because, never its reason; the \"tracker create item distinct because\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "flags", External), Validated { cap: trackerapi::MAX_FLAGS, basis: "tracker validates the flags (at most MAX_FLAGS distinct flags; each one is then matched against the live flags in tracker.create_item, never interpolated, and a refusal names the live flags, never the value, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item flags\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "item_type", External), Opaque { rationale: "a closed vocabulary, not free text: tracker.create_item matches it against the live tracker.types rows as a bound parameter and answers Invalid naming the live types for anything else; the stored value is a foreign key to that table" }),
        (key("tracker.createItem", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item model\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item on behalf of\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "owner", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the owner handle (at most MAX_HANDLE_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item owner\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createItem", "priority", External), Opaque { rationale: "a closed vocabulary, not free text: empty, or matched by tracker.create_item against the live tracker.priorities rows as a bound parameter, answering Invalid naming the live priorities for anything else; the stored value is a foreign key to that table" }),
        (key("tracker.createItem", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.createItem", "title", External), Validated { cap: trackerapi::MAX_TITLE_BYTES, basis: "tracker validates the title (1 to MAX_TITLE_BYTES, in tracker::items::check_create) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create item title\" CapCase drives Items::create_item itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.delete", "confirm_key", External), Opaque { rationale: "compared for equality with the stored key of the project after the project is read and the caller's admin is checked, never persisted, interpolated or echoed; anything but that key answers Invalid" }),
        (key("tracker.delete", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.get", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.decisions", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap); the cursor is decoded (base64url of the project id, a fixed tag and a decision number, bound parameters, never interpolated) only after tracker::service::visible has read the project, and one malformed, of another op or of another project is Invalid; it checks before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker decisions cursor\" CapCase drives Items::decisions itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.decisions", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.decisions", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker parses the query (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, only item:KEY-n, doc:slug and decided_by:handle, a handle at most MAX_HANDLE_BYTES, a slug checked by is_slug, in tracker::decisions::parse_query) and every value is a bound parameter, never SQL text; it parses it before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker decisions query\" CapCase drives Items::decisions itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentRevisions", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the document id and a version, bound parameters, never interpolated) only after the project is read, and one malformed or of another scope is Invalid; the \"tracker document revisions cursor\" CapCase drives the op itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentRevisions", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.documentRevisions", "slug", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the slug (a lowercase ASCII letter or digit, then lowercase letters, digits or dashes, at most MAX_SLUG_BYTES, tracker::documents::is_slug) in tracker::document_reads before its first pool, authz or directory call and answers Invalid otherwise; it is a bound parameter, never interpolated or echoed; the \"tracker document revisions slug\" CapCase drives the op itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.getDocument", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.getDocument", "slug", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the slug (a lowercase ASCII letter or digit, then lowercase letters, digits or dashes, at most MAX_SLUG_BYTES, tracker::documents::is_slug) in tracker::document_reads before its first pool, authz or directory call and answers Invalid otherwise; it is a bound parameter, never interpolated or echoed; the \"tracker get document slug\" CapCase drives the op itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.getItem", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.itemComments", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of item id, tag, microsecond timestamp and comment uuid, bound parameters, never interpolated) only after the item is read, and one malformed or of another item is Invalid; the \"tracker item comments cursor\" CapCase drives Items::item_comments itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.itemComments", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.itemHistory", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of item id, tag and version, bound parameters, never interpolated) only after the item is read, and one malformed or of another item is Invalid; the \"tracker item history cursor\" CapCase drives Items::item_history itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.itemHistory", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.itemLinks", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of item id, tag, microsecond timestamp and link uuid, bound parameters, never interpolated) only after the item is read, and one malformed or of another item is Invalid; the \"tracker item links cursor\" CapCase drives Items::item_links itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.itemLinks", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.link", "kind", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::links::check_link answers Invalid naming trackerapi::LINK_KINDS for anything else, and Invalid naming the allowed pairs of trackerapi::LINK_PAIRS for a kind not allowed with to_kind, and Invalid with tracker::links::AUTOMATIC_LINK for part-of and addresses (trackerapi::DOC_LINK_PAIRS), which only a document sync writes, before any statement or authz call; the stored value is one of those kinds" }),
        (key("tracker.link", "to_kind", External), Opaque { rationale: "a closed vocabulary, not free text: empty is an item, anything else tracker::links::check_link answers Invalid naming trackerapi::OBJECT_KINDS for before any statement or authz call; the stored value is one of those kinds" }),
        (key("tracker.link", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.link", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::links::check_link) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker link model\" CapCase drives Items::link itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.link", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::links::check_link) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker link on behalf of\" CapCase drives Items::link itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.link", "to", External), Validated { cap: trackerapi::MAX_REF_BYTES, basis: "tracker validates the far end (1 to MAX_REF_BYTES, an item key or an external value bound as a parameter and never resolved, in tracker::links::check_link) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker link to\" CapCase drives Items::link itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.list", "cursor", External), Validated { cap: trackerapi::MAX_KEY_LEN, basis: "tracker validates the cursor (empty, or a project key as trackerapi::check_key states it, so MAX_KEY_LEN is its bound) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker list cursor\" CapCase drives User::list itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.listDocuments", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the project id and the last slug, checked as a slug, bound parameters, never interpolated) only after the project is read, and one malformed or of another scope is Invalid; the \"tracker list documents cursor\" CapCase drives the op itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.listDocuments", "doc_type", External), Validated { cap: trackerapi::MAX_DOC_TYPE_BYTES, basis: "tracker validates the doc_type filter (at most MAX_DOC_TYPE_BYTES, in tracker::document_reads::document_list) before its first pool, authz or directory call and answers Invalid over the cap; it is a bound parameter compared for equality with tracker.documents.doc_type, never interpolated or echoed; the \"tracker list documents doc type\" CapCase drives Items::list_documents itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.listDocuments", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.listDocuments", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker splits the query into words (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, tracker::query::tokens) before its first pool, authz or directory call and answers Invalid over the cap; the words are one bound parameter of plainto_tsquery, never SQL text; the \"tracker list documents query\" CapCase drives Items::list_documents itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.listItems", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the project id and an item number, both bound parameters, never interpolated) only after tracker::service::visible has read the project, and one malformed or of another project is Invalid; the \"tracker list items cursor\" CapCase drives Items::list_items itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.listItems", "fields", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::query::selected answers Invalid naming trackerapi::SUMMARY_FIELDS for anything else before any statement or authz call; a field only selects which ItemSummary fields are answered and is never interpolated or echoed" }),
        (key("tracker.listItems", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.listItems", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker parses the query (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, unknown fields and states Invalid, tracker::query::parse) before its first pool, authz or directory call and answers Invalid over the cap; every value is a bound parameter, never SQL text; the \"tracker list items query\" CapCase drives Items::list_items itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.members", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.myClaims", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the caller id, a project id and an item number, bound parameters, never interpolated) only after the caller's read grants are read, and one malformed or of another caller is Invalid; the \"tracker my claims cursor\" CapCase drives Items::my_claims itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable, and over it Invalid" }),
        (key("tracker.publicAreas", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicCommits", "agent_type", External), Validated { cap: trackerapi::MAX_TRAILER_VALUE_BYTES, basis: "tracker validates the agent_type (at most MAX_TRAILER_VALUE_BYTES, in tracker::commits::commit_page) before its first pool or directory call and answers Invalid over the cap; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker public commits agent type\" CapCase drives Items::public_commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicCommits", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the project id and seq, bound parameters, never interpolated) only after the project is read, and one malformed or of another project is Invalid; the \"tracker public commits cursor\" CapCase drives Items::public_commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicCommits", "item", External), Opaque { rationale: "an item key: tracker::items::parse_key answers Invalid for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement, and only the parsed number is a bound parameter, never interpolated or echoed" }),
        (key("tracker.publicCommits", "kind", External), Validated { cap: trackerapi::MAX_TRAILER_VALUE_BYTES, basis: "tracker validates the kind (at most MAX_TRAILER_VALUE_BYTES, in tracker::commits::commit_page) before its first pool or directory call and answers Invalid over the cap; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker public commits kind\" CapCase drives Items::public_commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicCommits", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::commits::commit_page through tracker::items::check_model) before its first pool or directory call and answers Invalid over the cap; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker public commits model\" CapCase drives Items::public_commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicCommits", "plan", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the plan (empty or a document slug, at most MAX_SLUG_BYTES, tracker::documents::is_slug, in tracker::commits::commit_page) before its first pool or directory call and answers Invalid otherwise; it is a bound parameter compared for equality, never interpolated or echoed; the \"tracker public commits plan\" CapCase drives Items::public_commits itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicCommits", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicCommits", "pushed_by", External), Opaque { rationale: "a user id: empty or a canonical lowercase uuid (tracker::service::is_uuid), anything else Invalid before any statement; it is a bound parameter, never interpolated or echoed" }),
        (key("tracker.publicCommits", "repository", External), Opaque { rationale: "a Lore repository id: empty or 32 lowercase hex digits (tracker::service::is_repository_or_empty), anything else Invalid before any statement; it is a bound parameter, never interpolated or echoed" }),
        (key("tracker.publicCommits", "task", External), Opaque { rationale: "an item key: tracker::items::parse_key answers Invalid for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement, and only the parsed number is a bound parameter, never interpolated or echoed" }),
        (key("tracker.publicDecisions", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool or directory call and answers Invalid over the cap; the cursor is decoded only after tracker::service::visible_to has read the project, and one malformed, of another op or of another project is Invalid; the \"tracker public decisions cursor\" CapCase drives Items::public_decisions itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDecisions", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicDecisions", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker parses the query (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, only item:KEY-n, doc:slug and decided_by:handle, in tracker::decisions::parse_query) before its first pool or directory call and answers Invalid over the cap; every value is a bound parameter, never SQL text; the \"tracker public decisions query\" CapCase drives Items::public_decisions itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDocument", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicDocument", "slug", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the slug (a lowercase ASCII letter or digit, then lowercase letters, digits or dashes, at most MAX_SLUG_BYTES, tracker::documents::is_slug) in tracker::document_reads before its first pool or directory call and answers Invalid otherwise; it is a bound parameter, never interpolated or echoed; the \"tracker public document slug\" CapCase drives Items::public_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDocumentRevisions", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool or directory call and answers Invalid over the cap; the cursor is decoded only after the project is read, and one malformed or of another scope is Invalid; the \"tracker public document revisions cursor\" CapCase drives Items::public_document_revisions itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDocumentRevisions", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicDocumentRevisions", "slug", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the slug (a lowercase ASCII letter or digit, then lowercase letters, digits or dashes, at most MAX_SLUG_BYTES, tracker::documents::is_slug) in tracker::document_reads before its first pool or directory call and answers Invalid otherwise; it is a bound parameter, never interpolated or echoed; the \"tracker public document revisions slug\" CapCase drives Items::public_document_revisions itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDocuments", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool call and answers Invalid over the cap; the cursor is decoded only after the project is read, and one malformed or of another scope is Invalid; the \"tracker public documents cursor\" CapCase drives Items::public_documents itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDocuments", "doc_type", External), Validated { cap: trackerapi::MAX_DOC_TYPE_BYTES, basis: "tracker validates the doc_type filter (at most MAX_DOC_TYPE_BYTES, in tracker::document_reads::document_list) before its first pool call and answers Invalid over the cap; it is a bound parameter compared for equality with tracker.documents.doc_type, never interpolated or echoed; the \"tracker public documents doc type\" CapCase drives Items::public_documents itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicDocuments", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicDocuments", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker splits the query into words (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, tracker::query::tokens) before its first pool call and answers Invalid over the cap; the words are one bound parameter of plainto_tsquery, never SQL text; the \"tracker public documents query\" CapCase drives Items::public_documents itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicItem", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.publicItemComments", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool or directory call and answers Invalid over the cap; the cursor is decoded only after the item is read, and one malformed or of another item is Invalid; the \"tracker public item comments cursor\" CapCase drives Items::public_item_comments itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicItemComments", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.publicItemHistory", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool or directory call and answers Invalid over the cap; the cursor is decoded only after the item is read, and one malformed or of another item is Invalid; the \"tracker public item history cursor\" CapCase drives Items::public_item_history itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicItemHistory", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.publicItemLinks", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool or directory call and answers Invalid over the cap; the cursor is decoded only after the item is read, and one malformed or of another item is Invalid; the \"tracker public item links cursor\" CapCase drives Items::public_item_links itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicItemLinks", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.publicProjectByRepository", "repository", External), Validated { cap: tracker::conformance::ID_HEX_BYTES, basis: "tracker::service::is_repository admits only exactly ID_HEX_BYTES lowercase hex characters, and public_project_by_repository checks it before its first statement. The \"tracker public project by repository repository\" CapCase drives User::public_project_by_repository itself against unreachable capabilities: at the one admitted length it fails on the dead pool, at any other Invalid (exact)" }),
        (key("tracker.projectByRepository", "repository", External), Validated { cap: tracker::conformance::ID_HEX_BYTES, basis: "tracker::service::is_repository admits only exactly ID_HEX_BYTES lowercase hex characters, and project_by_repository checks it before its first statement, authz or directory call. The \"tracker project by repository repository\" CapCase drives User::project_by_repository itself against unreachable capabilities: at the one admitted length it fails on the dead pool, at any other Invalid (exact)" }),
        (key("tracker.publicItems", "cursor", External), Validated { cap: trackerapi::MAX_CURSOR_BYTES, basis: "tracker checks only the cursor's cap (at most MAX_CURSOR_BYTES, tracker::query::check_cursor_cap) before its first pool, authz or directory call and answers Invalid over the cap; the cursor is decoded (base64url of the project id and an item number, both bound parameters, never interpolated) only after tracker::service::visible_to has read the project, and one malformed or of another project is Invalid; the \"tracker public items cursor\" CapCase drives Items::public_items itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicItems", "fields", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::query::selected answers Invalid naming trackerapi::SUMMARY_FIELDS for anything else before any statement or authz call; a field only selects which ItemSummary fields are answered and is never interpolated or echoed" }),
        (key("tracker.publicItems", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicItems", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker parses the query (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, unknown fields and states Invalid, tracker::query::parse) before its first pool, authz or directory call and answers Invalid over the cap; every value is a bound parameter, never SQL text; the \"tracker public items query\" CapCase drives Items::public_items itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.publicProject", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicProjects", "cursor", External), Validated { cap: trackerapi::MAX_KEY_LEN, basis: "tracker validates the cursor (empty, or a project key as trackerapi::check_key states it, so MAX_KEY_LEN is its bound) before its first pool call and answers Invalid over the cap; the \"tracker public projects cursor\" CapCase drives User::public_projects itself against an unreachable pool, so at the cap the op passes its guard and fails on the pool, and over it Invalid" }),
        (key("tracker.ready", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.recordDecision", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.recordDecision", "decided_by", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the decided_by handle (at most MAX_HANDLE_BYTES, in tracker::decisions::check_decision) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker record decision decided by\" CapCase drives Items::record_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.recordDecision", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::items::check_model) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker record decision model\" CapCase drives Items::record_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.recordDecision", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::items::check_handles) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker record decision on behalf of\" CapCase drives Items::record_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.recordDecision", "quote", External), Validated { cap: trackerapi::MAX_DECISION_BYTES, basis: "tracker validates the quote (at most MAX_DECISION_BYTES, in tracker::decisions::check_decision) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker record decision quote\" CapCase drives Items::record_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.recordDecision", "what", External), Validated { cap: trackerapi::MAX_DECISION_BYTES, basis: "tracker validates the decision (1 to MAX_DECISION_BYTES, in tracker::decisions::check_decision) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker record decision what\" CapCase drives Items::record_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.removeMember", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.removeMember", "shown_role", External), Validated { cap: trackerapi::MAX_ROLE_BYTES, basis: "tracker validates shown_role (at most MAX_ROLE_BYTES, in tracker::members::target) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker remove member shown role\" CapCase drives User::remove_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.removeMember", "user", External), Validated { cap: trackerapi::MAX_USER_ID_BYTES, basis: "tracker validates the user id (non-empty, at most MAX_USER_ID_BYTES, in tracker::members::target) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker remove member user\" CapCase drives User::remove_member itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.renameArea", "area", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::areas checks it with is_uuid(area_id) after administered has read the project and checked the caller's admin, and answers NotFound for anything else before any area statement, so a malformed id is never stored, interpolated or echoed" }),
        (key("tracker.renameArea", "name", External), Validated { cap: trackerapi::MAX_AREA_NAME_BYTES, basis: "tracker validates the name (1 to MAX_AREA_NAME_BYTES, tracker::areas::check_name) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker rename area name\" CapCase drives User::rename_area itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers Unavailable or NotFound, and over it Invalid" }),
        (key("tracker.renameArea", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.renew", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.renew", "token", External), Validated { cap: trackerapi::MAX_CLAIM_TOKEN_BYTES, basis: "tracker validates the token (at most MAX_CLAIM_TOKEN_BYTES, in tracker::claims::check_token; it must be a canonical uuid; compared as uuid with the item's stored token in tracker.renew_claim, a bound parameter never interpolated or echoed) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker renew token\" CapCase drives Items::renew itself against capabilities that are all unreachable, so a uuid at the cap passes its guard and answers NotFound, and any other non-empty value (over the cap, or a non-uuid at or under it) Invalid" }),
        (key("tracker.setFields", "area", External), Opaque { rationale: "empty or an opaque uuid: tracker::items::check_fields answers Invalid for anything else before any statement or authz call, and tracker.set_item_fields matches it against the project's live areas through tracker.check_vocabulary, so it is never interpolated; a refusal names the live areas, never the value" }),
        (key("tracker.setFields", "body", External), Validated { cap: trackerapi::MAX_BODY_BYTES, basis: "tracker validates the body (at most MAX_BODY_BYTES; empty is unchanged, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields body\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setFields", "clear", External), Opaque { rationale: "a closed set of field names, not free text: tracker::item_writes::check_set_fields answers Invalid for a name not in trackerapi::CLEARABLE, a repeated name or a name also given, before any statement or authz call; the names are compared in tracker.set_item_fields as a bound parameter and never stored or echoed" }),
        (key("tracker.setFields", "delegate", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the delegate handle (at most MAX_HANDLE_BYTES, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields delegate\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setFields", "flags", External), Validated { cap: trackerapi::MAX_FLAGS, basis: "tracker validates the flags (at most MAX_FLAGS distinct flags; each one added is then matched against the live flags in tracker.check_vocabulary, never interpolated, and a refusal names the live flags, never the value, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields flags\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setFields", "item_type", External), Opaque { rationale: "a closed vocabulary, not free text: empty is unchanged, anything else is matched by tracker.check_vocabulary against the live tracker.types rows as a bound parameter, answering Invalid naming the live types; the stored value is a foreign key to that table" }),
        (key("tracker.setFields", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.setFields", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields model\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setFields", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields on behalf of\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setFields", "owner", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the owner handle (at most MAX_HANDLE_BYTES, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields owner\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setFields", "priority", External), Opaque { rationale: "a closed vocabulary, not free text: empty is unchanged, anything else is matched by tracker.check_vocabulary against the live tracker.priorities rows as a bound parameter, answering Invalid naming the live priorities; the stored value is a foreign key to that table" }),
        (key("tracker.setFields", "title", External), Validated { cap: trackerapi::MAX_TITLE_BYTES, basis: "tracker validates the title (at most MAX_TITLE_BYTES; empty is unchanged, in tracker::items::check_fields, through tracker::item_writes::check_set_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set fields title\" CapCase drives Items::set_fields itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setState", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.setState", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::items::check_model, through tracker::item_writes::check_set_state) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set state model\" CapCase drives Items::set_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setState", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::items::check_handles, through tracker::item_writes::check_set_state) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set state on behalf of\" CapCase drives Items::set_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setState", "state", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::item_writes::check_set_state answers Invalid naming trackerapi::STATES for anything else before any statement or authz call; the stored value is one of those states, CHECKed by items_state_check" }),
        (key("tracker.setState", "subject", External), Validated { cap: trackerapi::MAX_SUBJECT_BYTES, basis: "tracker validates the subject (at most MAX_SUBJECT_BYTES, needed for needs-decision and refused for any other state, in tracker::item_writes::check_set_state) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set state subject\" CapCase drives Items::set_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setState", "decided_by", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the decided_by handle (at most MAX_HANDLE_BYTES, in tracker::decisions::check_decision, through tracker::item_writes::check_set_state) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set state decided by\" CapCase drives Items::set_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setState", "quote", External), Validated { cap: trackerapi::MAX_DECISION_BYTES, basis: "tracker validates the quote (at most MAX_DECISION_BYTES, in tracker::decisions::check_decision, through tracker::item_writes::check_set_state) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set state quote\" CapCase drives Items::set_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setState", "what", External), Validated { cap: trackerapi::MAX_DECISION_BYTES, basis: "tracker validates the decision (at most MAX_DECISION_BYTES; empty is none, needed only to leave needs-decision, which is known after the read, in tracker::decisions::check_decision, through tracker::item_writes::check_set_state) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set state what\" CapCase drives Items::set_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setRepository", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.setRepository", "repository", External), Validated { cap: tracker::conformance::ID_HEX_BYTES, basis: "tracker::service::is_repository_or_empty admits only empty or exactly ID_HEX_BYTES lowercase hex characters, and set_repository checks it before its first statement, authz or directory call. The \"tracker set repository repository\" CapCase drives User::set_repository itself (shown_repository empty) against unreachable capabilities: at the one admitted length it answers NotFound, at any other Invalid (exact)" }),
        (key("tracker.setRepository", "shown_repository", External), Validated { cap: tracker::conformance::ID_HEX_BYTES, basis: "tracker::service::is_repository_or_empty admits only empty or exactly ID_HEX_BYTES lowercase hex characters, and set_repository checks it before its first statement, authz or directory call. The \"tracker set repository shown repository\" CapCase drives User::set_repository itself (repository empty) against unreachable capabilities: at the one admitted length it answers NotFound, at any other Invalid (exact)" }),
        (key("tracker.setVisibility", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.documentDecision", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.documentDecision", "decided_by", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the decided_by handle (at most MAX_HANDLE_BYTES) in tracker::decisions::Projects::doc_record_decision before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker document decision decided by\" CapCase drives Items::document_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentDecision", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES) in tracker::decisions::Projects::doc_record_decision before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker document decision model\" CapCase drives Items::document_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentDecision", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES) in tracker::decisions::Projects::doc_record_decision before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker document decision on behalf of\" CapCase drives Items::document_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentDecision", "quote", External), Validated { cap: trackerapi::MAX_DECISION_BYTES, basis: "tracker validates the quote (at most MAX_DECISION_BYTES) in tracker::decisions::Projects::doc_record_decision before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker document decision quote\" CapCase drives Items::document_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentDecision", "slug", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the slug (a lowercase ASCII letter or digit, then lowercase letters, digits or dashes, at most MAX_SLUG_BYTES) in tracker::decisions::Projects::doc_record_decision before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker document decision slug\" CapCase drives Items::document_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.documentDecision", "what", External), Validated { cap: trackerapi::MAX_DECISION_BYTES, basis: "tracker validates the decision (1 to MAX_DECISION_BYTES) in tracker::decisions::Projects::doc_record_decision before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker document decision what\" CapCase drives Items::document_decision itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.syncDocument", "body", External), Validated { cap: trackerapi::MAX_DOC_BODY_BYTES, basis: "tracker validates the body (at most MAX_DOC_BODY_BYTES) in tracker::documents::check_sync before its first pool, authz or directory call and answers Invalid over the cap; it is stored as a bound parameter, never interpolated, and no refusal echoes it; the \"tracker sync document body\" CapCase drives Items::sync_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.syncDocument", "doc_type", External), Opaque { rationale: "a closed vocabulary, not free text: tracker.sync_document matches it against the live tracker.doc_types rows as a bound parameter and answers Invalid naming the live types for anything else; the stored value is a foreign key to that table" }),
        (key("tracker.syncDocument", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, through tracker::items::check_model) in tracker::documents::check_sync before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker sync document model\" CapCase drives Items::sync_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.syncDocument", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, through tracker::items::check_handles) in tracker::documents::check_sync before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker sync document on behalf of\" CapCase drives Items::sync_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.syncDocument", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.syncDocument", "slug", External), Validated { cap: trackerapi::MAX_SLUG_BYTES, basis: "tracker validates the slug (a lowercase ASCII letter or digit, then lowercase letters, digits or dashes, at most MAX_SLUG_BYTES; the documents_slug_check CHECK repeats it) in tracker::documents::check_sync before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker sync document slug\" CapCase drives Items::sync_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.syncDocument", "status", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::documents::check_sync answers Invalid naming trackerapi::DOC_STATUSES for anything else before any statement or authz call; the stored value is one of those statuses, CHECKed by documents_status_check" }),
        (key("tracker.syncDocument", "steps.id", External), Opaque { rationale: "a step id: tracker::documents::check_sync answers Invalid, never echoing the value, for anything but decimal digits without a leading zero whose number fits a u32 and at most one lowercase ASCII letter, and for ids not unique and ascending, before any statement or authz call; so a valid id is at most 11 bytes (ten digits and a letter), a bound jsonb value, never interpolated" }),
        (key("tracker.syncDocument", "steps.key", External), Opaque { rationale: "empty or an item key: tracker::documents::check_sync answers Invalid for anything but a project key (trackerapi::check_key), a dash and a positive decimal number (tracker::items::parse_key) before any statement or authz call; tracker.sync_document compares it with the step's task key as a bound jsonb value, never interpolated" }),
        (key("tracker.syncDocument", "steps.title", External), Validated { cap: trackerapi::MAX_TITLE_BYTES - 3, basis: "tracker validates the step title (1 byte up to MAX_TITLE_BYTES less the step id and \": \", the task title being \"<id>: <title>\") in tracker::documents::check_sync before its first pool, authz or directory call and answers Invalid over the cap; the cap shown is for a one-byte step id; the \"tracker sync document step title\" CapCase drives Items::sync_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.syncDocument", "title", External), Validated { cap: trackerapi::MAX_TITLE_BYTES, basis: "tracker validates the title (1 to MAX_TITLE_BYTES) in tracker::documents::check_sync before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker sync document title\" CapCase drives Items::sync_document itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.unclaim", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.unclaim", "token", External), Validated { cap: trackerapi::MAX_CLAIM_TOKEN_BYTES, basis: "tracker validates the token (at most MAX_CLAIM_TOKEN_BYTES, in tracker::claims::check_token; it must be a canonical uuid; compared as uuid with the item's stored token in tracker.release_claim, a bound parameter never interpolated or echoed) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker unclaim token\" CapCase drives Items::unclaim itself against capabilities that are all unreachable, so a uuid at the cap passes its guard and answers NotFound, and any other non-empty value (over the cap, or a non-uuid at or under it) Invalid" }),
        (key("tracker.unlink", "kind", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::links::check_link answers Invalid naming trackerapi::LINK_KINDS for anything else, and Invalid naming the allowed pairs of trackerapi::LINK_PAIRS for a kind not allowed with to_kind, and Invalid with tracker::links::AUTOMATIC_LINK for part-of and addresses (trackerapi::DOC_LINK_PAIRS), which only a document sync writes, before any statement or authz call; the stored value is one of those kinds" }),
        (key("tracker.unlink", "to_kind", External), Opaque { rationale: "a closed vocabulary, not free text: empty is an item, anything else tracker::links::check_link answers Invalid naming trackerapi::OBJECT_KINDS for before any statement or authz call; the stored value is one of those kinds" }),
        (key("tracker.unlink", "key", External), Opaque { rationale: "an item key: tracker::items::parse_key answers NotFound for anything but a project key (trackerapi::check_key), a dash and a positive decimal number before any statement or authz call, and the parsed parts are bound parameters, never interpolated or echoed" }),
        (key("tracker.unlink", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::links::check_link) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker unlink model\" CapCase drives Items::unlink itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.unlink", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::links::check_link) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker unlink on behalf of\" CapCase drives Items::unlink itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.unlink", "to", External), Validated { cap: trackerapi::MAX_REF_BYTES, basis: "tracker validates the far end (1 to MAX_REF_BYTES, an item key or an external value bound as a parameter and never resolved, in tracker::links::check_link) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker unlink to\" CapCase drives Items::unlink itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("wallet.balances", "user_id", Wire), Opaque { rationale: "opaque user UUID passed between domain capabilities" }),
        (key("wallet.credit", "movement.idempotency_key", Wire), Validated { cap: walletapi::MAX_IDEMPOTENCY_KEY_BYTES, basis: "wallet::idempotency_key_within_cap runs inside validate_movement, which Wallet::credit runs before it opens the ledger transaction (and Service::apply_on again inside it). The \"wallet credit idempotency key\" CapCase drives Wallet::credit ITSELF against a pool that cannot connect, every other field valid, so at the cap the movement answers Internal and over it Invalid" }),
        (key("wallet.credit", "movement.user_id", Wire), Opaque { rationale: "opaque user UUID passed between domain capabilities" }),
        (key("wallet.credit", "movement.currency", Wire), Validated { cap: walletapi::MAX_CURRENCY_CODE_BYTES, basis: "wallet::currency_code_within_cap runs inside validate_movement, which Wallet::credit runs before it opens the ledger transaction (and Service::apply_on again inside it). The \"wallet credit currency\" CapCase drives Wallet::credit ITSELF against a pool that cannot connect, every other field valid, so at the cap the movement answers Internal and over it Invalid" }),
        (key("wallet.credit", "movement.reason", Wire), Validated { cap: walletapi::MAX_REASON_BYTES, basis: "wallet::reason_within_cap runs inside validate_movement, which Wallet::credit runs before it opens the ledger transaction (and Service::apply_on again inside it). The \"wallet credit reason\" CapCase drives Wallet::credit ITSELF against a pool that cannot connect, every other field valid, so at the cap the movement answers Internal and over it Invalid" }),
        (key("wallet.debit", "movement.idempotency_key", Wire), Validated { cap: walletapi::MAX_IDEMPOTENCY_KEY_BYTES, basis: "wallet::idempotency_key_within_cap runs inside validate_movement, which Wallet::debit runs before it opens the ledger transaction (and Service::apply_on again inside it). The \"wallet debit idempotency key\" CapCase drives Wallet::debit ITSELF against a pool that cannot connect, every other field valid, so at the cap the movement answers Internal and over it Invalid" }),
        (key("wallet.debit", "movement.user_id", Wire), Opaque { rationale: "opaque user UUID passed between domain capabilities" }),
        (key("wallet.debit", "movement.currency", Wire), Validated { cap: walletapi::MAX_CURRENCY_CODE_BYTES, basis: "wallet::currency_code_within_cap runs inside validate_movement, which Wallet::debit runs before it opens the ledger transaction (and Service::apply_on again inside it). The \"wallet debit currency\" CapCase drives Wallet::debit ITSELF against a pool that cannot connect, every other field valid, so at the cap the movement answers Internal and over it Invalid" }),
        (key("wallet.debit", "movement.reason", Wire), Validated { cap: walletapi::MAX_REASON_BYTES, basis: "wallet::reason_within_cap runs inside validate_movement, which Wallet::debit runs before it opens the ledger transaction (and Service::apply_on again inside it). The \"wallet debit reason\" CapCase drives Wallet::debit ITSELF against a pool that cannot connect, every other field valid, so at the cap the movement answers Internal and over it Invalid" }),
        (key("cp.invoke", "req.action", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.entity.id", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.entity.kind", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.input.<key>", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.input.<value>", Wire), Validated { cap: admin::conformance::CORE_EVENTS_INPUT_VALUE_BYTES, basis: "core.events refuses an InvokeCall whose input carries a value over this many bytes as the first statement of EventsProvider::invoke, before any statement runs; it declares no form fields, so a value within the cap is never read, persisted or echoed. The CapCase whose writer field is core.events executes that check (events_provider::input_within_cap). mail applies the same controlplane::MAX_INPUT_VALUE_BYTES as the first statement of admin::MailAdmin::invoke; its one declared form value, the test-send recipient, then runs address::parse_address and service::validate_new before any statement carries it, and its CapCase, linked by CapCase.writer = mail, executes admin::input_within_cap. wallet applies it as the first statement of admin::WalletAdmin::invoke; its declared form values then run parse_amount, parse_reason and, inside Service::credit/debit, validate_movement before any statement carries them, and its CapCase, linked by CapCase.writer = wallet, executes admin::input_within_cap through WalletAdmin::invoke. groups applies it as the first statement of admin::GroupsAdmin::invoke; its one action, membership.promote, declares no form fields and reads no input, so a value within the cap is never read, persisted or echoed, and its CapCase, linked by CapCase.writer = groups, executes admin::input_within_cap through GroupsAdmin::invoke. notifications applies it as the first statement of admin::NotificationsAdmin::invoke; its declared form values, title and body, then run admin::send_fields against the message column caps and, inside Service::send_operator_mail, validate_new before any statement carries them, and its CapCase, linked by CapCase.writer = notifications, executes admin::input_within_cap through NotificationsAdmin::invoke. apikeys applies it as the first statement of admin::ApiKeysAdmin::invoke; its declared form values, the key name and role, then run store::validate_name before any statement carries them and the expiry must equal \"Never\", and its CapCase, linked by CapCase.writer = apikeys, executes that check through ApiKeysAdmin::invoke. config applies it as the first statement of admin::ConfigAdmin::invoke; its declared form values, the key, the type and the value, then run valid_ident on both halves of the key, the type's decode_field and the read-back type check (admin::stored_value) before any statement carries them, and its CapCase, linked by CapCase.writer = config, executes that check through ConfigAdmin::invoke. accounts applies it as the first statement of admin::AccountsAdmin::invoke; its two actions, revoke-session and revoke-all, declare no form fields and read no input, so a value within the cap is never read, persisted or echoed, and its CapCase, linked by CapCase.writer = accounts, executes admin::input_within_cap through AccountsAdmin::invoke. inventory applies it as the first statement of admin::InventoryAdmin::invoke; its declared grant form values, the character, the item and the quantity, then run admin::grant_fields (a uuid-shaped character, a non-empty item, validate_quantity) and, inside the grant transaction, the character_owners and item catalog checks before grant_exec carries them, and its CapCase, linked by CapCase.writer = inventory, executes admin::input_within_cap through InventoryAdmin::invoke. scheduler applies it as the first statement of admin::SchedulerAdmin::invoke; its one action, schedule.fire, declares no form fields and reads no input, so a value within the cap is never read, persisted or echoed, and its CapCase, linked by CapCase.writer = scheduler, executes admin::input_within_cap through SchedulerAdmin::invoke. friends applies it as the first statement of admin::FriendsAdmin::invoke; its one action, friendship.remove, declares no form fields and reads no input, so a value within the cap is never read, persisted or echoed, and its CapCase, linked by CapCase.writer = friends, executes admin::input_within_cap through FriendsAdmin::invoke. lorehub applies it as the first statement of admin::LorehubAdmin::invoke, before its loreserver check; its declared form values, the new repository's name, description and default branch (new_repository requires the name and branch) and the protection form's branch and flag (protection_input requires the branch and a true or false flag), go to loreserver and to a lorehub.branch_heads read, never into a lorehub statement that writes, and its CapCase, linked by CapCase.writer = lorehub, executes admin::input_within_cap through LorehubAdmin::invoke. tracker applies it as the first statement of admin::TrackerAdmin::invoke, before parse_action; its declared form values, a value's name, description and position and the rename and remap targets, then run name_input (vocabulary_store::valid_name), edit_input (vocabulary_store::valid_description and an i16 position) and remap_target before any statement carries them, and its two CapCases, linked by CapCase.writer = tracker, execute that check through TrackerAdmin::invoke, one through New value and one through an unknown action, so a cap moved after parse_action or into add fails. Each writer's case is linked to it by its CapCase.writer field, never by the case name; a writer added later carries its own CapCase so marked, at this same cap, which control_plane_cap_findings enforces" }),
        (key("cp.invoke", "req.item", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_ITEM_RATIONALE }),
        (key("cp.invoke", "req.items", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_ITEMS_RATIONALE }),
        (key("cp.invoke", "req.module", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.operator", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.reason", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_RATIONALE }),
        (key("cp.invoke", "req.request_id", Wire), Opaque { rationale: CONTROL_PLANE_INVOKE_REQUEST_ID_RATIONALE }),
        (key("cp.panel", "req.before", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.contribution", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.cursor", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.entity.id", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.entity.kind", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.module", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.params.<key>", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.params.<value>", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.queue_state", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.range", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.panel", "req.refs", Wire), Opaque { rationale: CONTROL_PLANE_PANEL_REFS_RATIONALE }),
        (key("cp.panel", "req.search", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.prepare", "req.action", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.prepare", "req.entity.id", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.prepare", "req.entity.kind", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.prepare", "req.item", Wire), Opaque { rationale: CONTROL_PLANE_PREPARE_ITEM_RATIONALE }),
        (key("cp.prepare", "req.items", Wire), Opaque { rationale: CONTROL_PLANE_PREPARE_ITEMS_RATIONALE }),
        (key("cp.prepare", "req.module", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.prepare", "req.operator", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.search", "req.kind", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.search", "req.module", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
        (key("cp.search", "req.q", Wire), Opaque { rationale: CONTROL_PLANE_READ_RATIONALE }),
    ]
}

fn accounts() -> Entry {
    Entry {
        module: "accounts",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    // accounts::providers::ProviderConfig::from_vars is a validating
                    // parse: the verifier constructors do no I/O at init, so a
                    // malformed provider value can only be caught here or never. Each
                    // case sets ONE variable and reaches a distinct branch — the URL
                    // rule, the issuer floor, and the browser-flow endpoint rule that
                    // must not be contingent on EPIC_CLIENT_SECRET being present.
                    EnvCase {
                        var: "EPIC_JWKS_URL",
                        bad_value: "hunter2",
                        expect: "invalid EPIC_JWKS_URL",
                    },
                    EnvCase {
                        var: "EPIC_ISSUER_PREFIX",
                        bad_value: "h",
                        expect: "invalid EPIC_ISSUER_PREFIX",
                    },
                    EnvCase {
                        var: "EPIC_AUTHORIZE_URL",
                        bad_value: "hunter2",
                        expect: "invalid EPIC_AUTHORIZE_URL",
                    },
                    // The second OIDC provider's own parse: three of its keys, one case
                    // each, so a key dropped from `provider_env_keys` turns its own case
                    // red; the other GOOGLE_* keys are guarded by the accounts unit tests
                    // `reject_set_but_empty_google_oauth_vars` and
                    // `malformed_google_endpoint_fails_on_its_own_rule_without_client_ids_or_secret`.
                    EnvCase {
                        var: "GOOGLE_JWKS_URL",
                        bad_value: "hunter2",
                        expect: "invalid GOOGLE_JWKS_URL",
                    },
                    EnvCase {
                        var: "GOOGLE_CLIENT_IDS",
                        bad_value: ",",
                        expect: "invalid GOOGLE_CLIENT_IDS",
                    },
                    EnvCase {
                        var: "GOOGLE_AUTHORIZE_URL",
                        bad_value: "hunter2",
                        expect: "invalid GOOGLE_AUTHORIZE_URL",
                    },
                    // `register` parses both OIDC signing keys; an unset KEK fails only at
                    // `migrate`, which this boot never reaches.
                    EnvCase {
                        var: "ACCOUNTS_SIGNING_KEK",
                        bad_value: "hunter2",
                        expect: "invalid ACCOUNTS_SIGNING_KEK",
                    },
                    EnvCase {
                        var: "ACCOUNTS_OIDC_ISSUER",
                        bad_value: "hunter2",
                        expect: "invalid ACCOUNTS_OIDC_ISSUER",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "accounts login email",
                        cap: 320,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.login", "email")],
                        probe: Arc::new(accounts::conformance::conformance_login_email_rejected),
                    },
                    CapCase {
                        name: "accounts register email",
                        cap: 320,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.register", "email")],
                        probe: Arc::new(accounts::conformance::conformance_register_email_rejected),
                    },
                    CapCase {
                        name: "accounts login password",
                        cap: 1024,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.login", "password")],
                        probe: Arc::new(accounts::conformance::conformance_login_password_rejected),
                    },
                    CapCase {
                        name: "accounts register password",
                        cap: 1024,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.register", "password")],
                        probe: Arc::new(accounts::conformance::conformance_register_password_rejected),
                    },
                    CapCase {
                        name: "accounts create agent display name",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.createAgent", "displayName")],
                        probe: Arc::new(accounts::conformance::conformance_create_agent_display_name_rejected),
                    },
                    CapCase {
                        name: "accounts register display name",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.register", "displayName")],
                        probe: Arc::new(accounts::conformance::conformance_register_display_name_rejected),
                    },
                    credential_case(
                        "accounts login federated epic credential",
                        "accounts.loginFederated",
                        accounts::conformance::EPIC,
                        accounts::conformance::MAX_OIDC_CREDENTIAL_BYTES,
                    ),
                    credential_case(
                        "accounts login federated google credential",
                        "accounts.loginFederated",
                        accounts::conformance::GOOGLE,
                        accounts::conformance::MAX_OIDC_CREDENTIAL_BYTES,
                    ),
                    credential_case(
                        "accounts login federated guest credential",
                        "accounts.loginFederated",
                        accounts::conformance::GUEST,
                        accounts::conformance::MAX_GUEST_CREDENTIAL_BYTES,
                    ),
                    credential_case(
                        "accounts link epic credential",
                        "accounts.link",
                        accounts::conformance::EPIC,
                        accounts::conformance::MAX_OIDC_CREDENTIAL_BYTES,
                    ),
                    credential_case(
                        "accounts link google credential",
                        "accounts.link",
                        accounts::conformance::GOOGLE,
                        accounts::conformance::MAX_OIDC_CREDENTIAL_BYTES,
                    ),
                    credential_case(
                        "accounts link guest credential",
                        "accounts.link",
                        accounts::conformance::GUEST,
                        accounts::conformance::MAX_GUEST_CREDENTIAL_BYTES,
                    ),
                    CapCase {
                        name: "accounts login federated provider name",
                        cap: accounts::conformance::MAX_PROVIDER_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.loginFederated", "provider")],
                        probe: Arc::new(
                            accounts::conformance::conformance_login_federated_provider_rejected,
                        ),
                    },
                    CapCase {
                        name: "accounts link provider name",
                        cap: accounts::conformance::MAX_PROVIDER_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.link", "provider")],
                        probe: Arc::new(accounts::conformance::conformance_link_provider_rejected),
                    },
                    CapCase {
                        name: "accounts delete ticket",
                        cap: accounts::conformance::MAX_DELETE_TICKET_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.deleteAccount", "ticket")],
                        probe: Arc::new(accounts::conformance::conformance_delete_ticket_rejected),
                    },
                    CapCase {
                        name: "accounts directory find by handle",
                        cap: accountsapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.findByHandle", "handle")],
                        probe: Arc::new(accounts::conformance::conformance_find_by_handle_rejected),
                    },
                    CapCase {
                        name: "accounts client directory find client",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.findClient", "client_id")],
                        probe: Arc::new(accounts::conformance::conformance_find_client_rejected),
                    },
                    CapCase {
                        name: "accounts verify access token",
                        cap: accountsapi::MAX_ACCESS_TOKEN_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.verifyAccessToken", "token")],
                        probe: Arc::new(accounts::conformance::conformance_verify_token_rejected),
                    },
                    CapCase {
                        name: "accounts verify access token audiences count",
                        cap: accountsapi::MAX_VERIFY_AUDIENCES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.verifyAccessToken", "audiences")],
                        probe: Arc::new(accounts::conformance::conformance_verify_audiences_rejected),
                    },
                    CapCase {
                        name: "accounts mint service token audience",
                        cap: authzapi::MAX_RESOURCE_AUDIENCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.mintServiceToken", "audience")],
                        probe: Arc::new(accounts::conformance::conformance_mint_audience_rejected),
                    },
                    CapCase {
                        name: "accounts mint service token client id",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.mintServiceToken", "client_id")],
                        probe: Arc::new(accounts::conformance::conformance_mint_client_id_rejected),
                    },
                    CapCase {
                        name: "accounts mint service token client secret",
                        cap: accountsapi::MAX_CLIENT_SECRET_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.mintServiceToken", "client_secret")],
                        probe: Arc::new(accounts::conformance::conformance_mint_client_secret_rejected),
                    },
                    CapCase {
                        name: "accounts directory users by id count",
                        cap: accountsapi::MAX_LOOKUP_IDS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.usersById", "ids")],
                        probe: Arc::new(accounts::conformance::conformance_users_by_id_rejected),
                    },
                    CapCase {
                        name: "accounts agents parents of count",
                        cap: accountsapi::MAX_LOOKUP_IDS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.parentsOf", "user_ids")],
                        probe: Arc::new(accounts::conformance::conformance_parents_of_rejected),
                    },
                    CapCase {
                        name: "accounts refresh token",
                        cap: accountsapi::MAX_OPAQUE_TOKEN_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.refresh", "refresh_token")],
                        probe: Arc::new(accounts::conformance::conformance_refresh_token_rejected),
                    },
                    CapCase {
                        name: "accounts register client id",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.register", "clientId")],
                        probe: Arc::new(accounts::conformance::conformance_register_client_id_rejected),
                    },
                    CapCase {
                        name: "accounts login client id",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.login", "clientId")],
                        probe: Arc::new(accounts::conformance::conformance_login_client_id_rejected),
                    },
                    CapCase {
                        name: "accounts login federated client id",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.loginFederated", "clientId")],
                        probe: Arc::new(accounts::conformance::conformance_login_federated_client_id_rejected),
                    },
                    CapCase {
                        name: "accounts issue agent session client id",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.issueAgentSession", "clientId")],
                        probe: Arc::new(accounts::conformance::conformance_issue_agent_session_client_id_rejected),
                    },
                    CapCase {
                        name: "accounts create guest client id",
                        cap: accountsapi::MAX_CLIENT_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("accounts.createGuest", "clientId")],
                        probe: Arc::new(accounts::conformance::conformance_create_guest_client_id_rejected),
                    },
                    CapCase {
                        name: "accounts opaque token",
                        cap: accountsapi::MAX_OPAQUE_TOKEN_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(accounts::conformance::conformance_opaque_token_rejected),
                    },
                    CapCase {
                        name: "cp.invoke accounts input value",
                        cap: accounts::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("accounts"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(accounts::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "accounts admin bound user id",
                        cap: accounts::conformance::UUID_SHAPE_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(accounts::conformance::conformance_admin_user_rejected),
                    },
                    CapCase {
                        name: "accounts admin bound session family",
                        cap: accounts::conformance::UUID_SHAPE_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(accounts::conformance::conformance_admin_family_rejected),
                    },
                    CapCase {
                        name: "accounts admin create email",
                        cap: 320,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(accounts::conformance::conformance_admin_create_email_rejected),
                    },
                    CapCase {
                        name: "accounts admin create display name",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(
                            accounts::conformance::conformance_admin_create_display_name_rejected,
                        ),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "accounts loginFederated with a known but unconfigured provider",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match accounts::conformance::conformance_login_federated_unconfigured_provider()
                                .await
                            {
                                Err(error) if error.status.http() == 503 => {
                                    OutageClass::Unavailable
                                }
                                Err(error) if error.status.http() == 401 => OutageClass::Rejected,
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(_) => OutageClass::Other(
                                    "login_federated succeeded with no provider configured".into(),
                                ),
                            }
                        })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                Stance::Applies(argon(accounts::argon2_params_for_parity_test())),
            ),
        ],
    }
}

fn admin() -> Entry {
    Entry {
        module: "admin",
        stances: vec![
            (
                Convention::EnvValidation,
                na("ADMIN_COOKIE_SECURE and ADMIN_OPEN are behavior gates, not parsed values"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "admin login username",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(admin::conformance::conformance_username_rejected),
                    },
                    CapCase {
                        name: "admin login password",
                        cap: 1024,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(admin::conformance::conformance_password_rejected),
                    },
                    CapCase {
                        name: "cp.invoke core.events input value",
                        cap: admin::conformance::CORE_EVENTS_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some(controlplane::EVENT_LOG_PAGE_MODULE),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(admin::conformance::conformance_core_events_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("admin has no infrastructure-backed credential verifier of its own"),
            ),
            (
                Convention::ArgonParity,
                Stance::Applies(argon(admin::argon2_params_for_parity_test())),
            ),
        ],
    }
}

fn apikeys() -> Entry {
    Entry {
        module: "apikeys",
        stances: vec![
            (
                Convention::EnvValidation,
                na("APIKEYS_DEV_SEED is a boolean opt-in gate, not a parsed value"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "apikeys role policy",
                        cap: apikeys::conformance::MAX_POLICY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(apikeys::conformance::conformance_policy_rejected),
                    },
                    CapCase {
                        name: "apikeys role/key name",
                        cap: apikeys::conformance::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(apikeys::conformance::conformance_name_rejected),
                    },
                    CapCase {
                        name: "apikeys lookup key",
                        cap: apikeysapi::MAX_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("apikeys.lookupKey", "key")],
                        probe: Arc::new(apikeys::conformance::conformance_lookup_key_rejected),
                    },
                    CapCase {
                        name: "cp.invoke apikeys input value",
                        cap: apikeys::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("apikeys"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(apikeys::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("the API-key verifier and its outage classification live in gateway"),
            ),
            (
                Convention::ArgonParity,
                na("apikeys hashes high-entropy, server-generated secrets with SHA-256 for O(1) indexed lookup, not a password-KDF — argon2 parity does not apply"),
            ),
        ],
    }
}

fn audit() -> Entry {
    Entry {
        module: "audit",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    EnvCase {
                        var: "AUDIT_RETENTION_DAYS",
                        bad_value: "0",
                        expect: "AUDIT_RETENTION_DAYS",
                    },
                    EnvCase {
                        var: "AUDIT_RETENTION_DAYS",
                        bad_value: "-3",
                        expect: "AUDIT_RETENTION_DAYS",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                na("audit is a raw event sink with no user-supplied free-text field"),
            ),
            (
                Convention::InfraOutage503,
                na("audit has no auth verifier or request-path outage classification"),
            ),
            (
                Convention::ArgonParity,
                na("audit has no credential material and performs no password hashing"),
            ),
        ],
    }
}

fn authz() -> Entry {
    Entry {
        module: "authz",
        stances: vec![
            (Convention::EnvValidation, na("authz parses no process environment")),
            (
                Convention::InputByteCaps,
                // Each case runs the trait op itself on authz::Service against a pool that
                // cannot connect: within the cap the op passes its checks and is not Invalid,
                // over it the field's own check answers Invalid first.
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "authz declare kind kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareKind", "kind")],
                        probe: Arc::new(authz::conformance::conformance_declare_kind_kind_rejected),
                    },
                    CapCase {
                        name: "authz declare kind owner",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareKind", "owner")],
                        probe: Arc::new(authz::conformance::conformance_declare_kind_owner_rejected),
                    },
                    CapCase {
                        name: "authz declare kind action",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareKind", "actions")],
                        probe: Arc::new(authz::conformance::conformance_declare_kind_action_rejected),
                    },
                    CapCase {
                        name: "authz declare kind action count",
                        cap: authzapi::MAX_ACTIONS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(authz::conformance::conformance_declare_kind_action_count_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "kind")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_kind_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server owner",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "owner")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_owner_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server audience",
                        cap: authzapi::MAX_RESOURCE_AUDIENCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.audience")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_audience_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server resource template",
                        cap: authzapi::MAX_RESOURCE_TEMPLATE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.resource_template")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_resource_template_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server resource id template",
                        cap: authzapi::MAX_RESOURCE_ID_TEMPLATE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.resource_id_template")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_resource_id_template_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server resource wildcard",
                        cap: authzapi::MAX_RESOURCE_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.resource_wildcard")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_resource_wildcard_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server root domain",
                        cap: authzapi::MAX_ROOT_DOMAIN_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.root_domains")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_root_domain_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server required action",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.required_action")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_required_action_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server action",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareResourceServer", "server.actions")],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_action_rejected),
                    },
                    CapCase {
                        name: "authz declare resource server action count",
                        cap: authzapi::MAX_ACTIONS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(authz::conformance::conformance_declare_resource_server_action_count_rejected),
                    },
                    CapCase {
                        name: "authz declare roles kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareRoles", "kind")],
                        probe: Arc::new(authz::conformance::conformance_declare_roles_kind_rejected),
                    },
                    CapCase {
                        name: "authz declare roles owner",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareRoles", "owner")],
                        probe: Arc::new(authz::conformance::conformance_declare_roles_owner_rejected),
                    },
                    CapCase {
                        name: "authz declare roles role name",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareRoles", "roles.name")],
                        probe: Arc::new(authz::conformance::conformance_declare_roles_name_rejected),
                    },
                    CapCase {
                        name: "authz declare roles role action",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.declareRoles", "roles.actions")],
                        probe: Arc::new(authz::conformance::conformance_declare_roles_action_rejected),
                    },
                    CapCase {
                        name: "authz declare roles role action count",
                        cap: authzapi::MAX_ACTIONS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(authz::conformance::conformance_declare_roles_action_count_rejected),
                    },
                    CapCase {
                        name: "authz declare roles role count",
                        cap: authzapi::MAX_ROLE_DECLS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(authz::conformance::conformance_declare_roles_count_rejected),
                    },
                    CapCase {
                        name: "authz resource access principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.resourceAccess", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_resource_access_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz resource access resource",
                        cap: authzapi::MAX_RESOURCE_URL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.resourceAccess", "resource")],
                        probe: Arc::new(authz::conformance::conformance_resource_access_resource_not_a_resource),
                    },
                    CapCase {
                        name: "authz audience access principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.audienceAccess", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_audience_access_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz audience access audience",
                        cap: authzapi::MAX_RESOURCE_AUDIENCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.audienceAccess", "audience")],
                        probe: Arc::new(authz::conformance::conformance_audience_access_audience_rejected),
                    },
                    CapCase {
                        name: "authz grant kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grant", "kind")],
                        probe: Arc::new(authz::conformance::conformance_grant_kind_rejected),
                    },
                    CapCase {
                        name: "authz grant resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grant", "resource")],
                        probe: Arc::new(authz::conformance::conformance_grant_resource_rejected),
                    },
                    CapCase {
                        name: "authz grant role",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grant", "role")],
                        probe: Arc::new(authz::conformance::conformance_grant_role_rejected),
                    },
                    CapCase {
                        name: "authz grant principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grant", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_grant_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz grant checked expected",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantChecked", "expected")],
                        probe: Arc::new(authz::conformance::conformance_grant_checked_expected_rejected),
                    },
                    CapCase {
                        name: "authz grant checked keep",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantChecked", "keep")],
                        probe: Arc::new(authz::conformance::conformance_grant_checked_keep_rejected),
                    },
                    CapCase {
                        name: "authz grant checked kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantChecked", "kind")],
                        probe: Arc::new(authz::conformance::conformance_grant_checked_kind_rejected),
                    },
                    CapCase {
                        name: "authz grant checked principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantChecked", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_grant_checked_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz grant checked resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantChecked", "resource")],
                        probe: Arc::new(authz::conformance::conformance_grant_checked_resource_rejected),
                    },
                    CapCase {
                        name: "authz grant checked role",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantChecked", "role")],
                        probe: Arc::new(authz::conformance::conformance_grant_checked_role_rejected),
                    },
                    CapCase {
                        name: "authz grant global checked expected",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantGlobalChecked", "expected")],
                        probe: Arc::new(authz::conformance::conformance_grant_global_checked_expected_rejected),
                    },
                    CapCase {
                        name: "authz grant global checked kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantGlobalChecked", "kind")],
                        probe: Arc::new(authz::conformance::conformance_grant_global_checked_kind_rejected),
                    },
                    CapCase {
                        name: "authz grant global checked principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantGlobalChecked", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_grant_global_checked_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz grant global checked role",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantGlobalChecked", "role")],
                        probe: Arc::new(authz::conformance::conformance_grant_global_checked_role_rejected),
                    },
                    CapCase {
                        name: "authz grant creator kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantCreator", "kind")],
                        probe: Arc::new(authz::conformance::conformance_grant_creator_kind_rejected),
                    },
                    CapCase {
                        name: "authz grant creator resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantCreator", "resource")],
                        probe: Arc::new(authz::conformance::conformance_grant_creator_resource_rejected),
                    },
                    CapCase {
                        name: "authz grant creator principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantCreator", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_grant_creator_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz revoke kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revoke", "kind")],
                        probe: Arc::new(authz::conformance::conformance_revoke_kind_rejected),
                    },
                    CapCase {
                        name: "authz revoke resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revoke", "resource")],
                        probe: Arc::new(authz::conformance::conformance_revoke_resource_rejected),
                    },
                    CapCase {
                        name: "authz revoke principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revoke", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_revoke_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz revoke checked keep",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeChecked", "keep")],
                        probe: Arc::new(authz::conformance::conformance_revoke_checked_keep_rejected),
                    },
                    CapCase {
                        name: "authz revoke checked kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeChecked", "kind")],
                        probe: Arc::new(authz::conformance::conformance_revoke_checked_kind_rejected),
                    },
                    CapCase {
                        name: "authz revoke checked principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeChecked", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_revoke_checked_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz revoke checked resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeChecked", "resource")],
                        probe: Arc::new(authz::conformance::conformance_revoke_checked_resource_rejected),
                    },
                    CapCase {
                        name: "authz revoke checked shown",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeChecked", "shown")],
                        probe: Arc::new(authz::conformance::conformance_revoke_checked_shown_rejected),
                    },
                    CapCase {
                        name: "authz revoke global checked kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeGlobalChecked", "kind")],
                        probe: Arc::new(authz::conformance::conformance_revoke_global_checked_kind_rejected),
                    },
                    CapCase {
                        name: "authz revoke global checked principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeGlobalChecked", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_revoke_global_checked_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz revoke global checked shown",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.revokeGlobalChecked", "shown")],
                        probe: Arc::new(authz::conformance::conformance_revoke_global_checked_shown_rejected),
                    },
                    CapCase {
                        name: "authz drop resource kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.dropResource", "kind")],
                        probe: Arc::new(authz::conformance::conformance_drop_resource_kind_rejected),
                    },
                    CapCase {
                        name: "authz drop resource resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.dropResource", "resource")],
                        probe: Arc::new(authz::conformance::conformance_drop_resource_resource_rejected),
                    },
                    CapCase {
                        name: "authz actions kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.actions", "kind")],
                        probe: Arc::new(authz::conformance::conformance_actions_kind_rejected),
                    },
                    CapCase {
                        name: "authz actions principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.actions", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_actions_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz actions resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.actions", "resource")],
                        probe: Arc::new(authz::conformance::conformance_actions_resource_rejected),
                    },
                    CapCase {
                        name: "authz grants of cursor",
                        cap: authzapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantsOf", "cursor")],
                        probe: Arc::new(authz::conformance::conformance_grants_of_cursor_rejected),
                    },
                    CapCase {
                        name: "authz grants of kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantsOf", "kind")],
                        probe: Arc::new(authz::conformance::conformance_grants_of_kind_rejected),
                    },
                    CapCase {
                        name: "authz grants of principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.grantsOf", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_grants_of_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz global role kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.globalRole", "kind")],
                        probe: Arc::new(authz::conformance::conformance_global_role_kind_rejected),
                    },
                    CapCase {
                        name: "authz global role principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.globalRole", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_global_role_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz holders cursor",
                        cap: authzapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.holders", "cursor")],
                        probe: Arc::new(authz::conformance::conformance_holders_cursor_rejected),
                    },
                    CapCase {
                        name: "authz holders kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.holders", "kind")],
                        probe: Arc::new(authz::conformance::conformance_holders_kind_rejected),
                    },
                    CapCase {
                        name: "authz holders resource",
                        cap: authzapi::MAX_RESOURCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.holders", "resource")],
                        probe: Arc::new(authz::conformance::conformance_holders_resource_rejected),
                    },
                    CapCase {
                        name: "authz holders of kind cursor",
                        cap: authzapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.holdersOfKind", "cursor")],
                        probe: Arc::new(authz::conformance::conformance_holders_of_kind_cursor_rejected),
                    },
                    CapCase {
                        name: "authz holders of kind kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.holdersOfKind", "kind")],
                        probe: Arc::new(authz::conformance::conformance_holders_of_kind_kind_rejected),
                    },
                    CapCase {
                        name: "authz resources for action",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.resourcesFor", "action")],
                        probe: Arc::new(authz::conformance::conformance_resources_for_action_rejected),
                    },
                    CapCase {
                        name: "authz resources for cursor",
                        cap: authzapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.resourcesFor", "cursor")],
                        probe: Arc::new(authz::conformance::conformance_resources_for_cursor_rejected),
                    },
                    CapCase {
                        name: "authz resources for kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.resourcesFor", "kind")],
                        probe: Arc::new(authz::conformance::conformance_resources_for_kind_rejected),
                    },
                    CapCase {
                        name: "authz resources for principal id",
                        cap: authzapi::MAX_PRINCIPAL_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.resourcesFor", "principal.id")],
                        probe: Arc::new(authz::conformance::conformance_resources_for_principal_id_rejected),
                    },
                    CapCase {
                        name: "authz roles kind",
                        cap: authzapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("authz.roles", "kind")],
                        probe: Arc::new(authz::conformance::conformance_roles_kind_rejected),
                    },
                    CapCase {
                        name: "cp.invoke authz input value",
                        cap: authz::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("authz"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(authz::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("authz has no external credential verifier"),
            ),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn characters() -> Entry {
    Entry {
        module: "characters",
        stances: vec![
            (
                Convention::EnvValidation,
                na("characters parses no process environment"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "characters create name",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("characters.create", "name")],
                        probe: Arc::new(characters::conformance::conformance_name_rejected),
                    },
                    CapCase {
                        name: "characters create class",
                        cap: 64,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("characters.create", "class")],
                        probe: Arc::new(characters::conformance::conformance_class_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("characters has no external credential verifier"),
            ),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn config() -> Entry {
    Entry {
        module: "config",
        stances: vec![
            (Convention::EnvValidation, na("config parses no process environment")),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![CapCase {
                    name: "cp.invoke config input value",
                    cap: config::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                    exact: false,
                    writer: Some("config"),
                    credential: None,
                    proves: &[],
                    probe: Arc::new(config::conformance::conformance_cp_invoke_input_rejected),
                }])),
            ),
            (Convention::InfraOutage503, na("config has no credential verifier")),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn friends() -> Entry {
    Entry {
        module: "friends",
        stances: vec![
            (
                Convention::EnvValidation,
                na("friends parses no process environment"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    // `accountsapi::MAX_HANDLE_BYTES` is friends' one borrowed cap — see
                    // the input_policies() row for why friends owns no second const for
                    // it. Driven through `User::request` itself, discriminated by
                    // status against a resolved-but-failing directory so an at-cap value
                    // reaches (and is refused by) the directory, never the cap.
                    CapCase {
                        name: "friends request target handle",
                        cap: accountsapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("friends.request", "target_handle")],
                        probe: Arc::new(friends::conformance::conformance_target_handle_rejected),
                    },
                    CapCase {
                        name: "friends list cursor",
                        cap: friendsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("friends.list", "cursor")],
                        probe: Arc::new(friends::conformance::conformance_cursor_rejected),
                    },
                    CapCase {
                        name: "friends pending cursor",
                        cap: friendsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("friends.pending", "cursor")],
                        probe: Arc::new(friends::conformance::conformance_pending_cursor_rejected),
                    },
                    CapCase {
                        name: "cp.invoke friends input value",
                        cap: friends::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("friends"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(friends::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                // The directory IS friends' one synchronous external dependency: every
                // mutating op resolves it before any write. `directory_unavailable`
                // (modules/friends/src/service.rs) folds ANY directory error into
                // Status::Unavailable, never a page of blank names — this is the ONE
                // outage story friends has, and it is genuine, unlike a module with no
                // synchronous op at all (mail's na() explains that distinct case).
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "friends request over a failing accounts directory capability",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match friends::conformance::conformance_directory_outage().await {
                                Err(error) if error.status.http() == 503 => {
                                    OutageClass::Unavailable
                                }
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(_) => OutageClass::Other(
                                    "request succeeded with the directory capability down"
                                        .into(),
                                ),
                            }
                        })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                na("friends performs no password hashing"),
            ),
        ],
    }
}

fn groups() -> Entry {
    Entry {
        module: "groups",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    // Only an UNSET variable takes the compiled default
                    // (groups::projection::retention_days_from_env). Blank rather than empty
                    // because std::env::set_var("") REMOVES the variable on Windows, where
                    // the case would then assert nothing.
                    EnvCase {
                        var: "GROUPS_RETENTION_DAYS",
                        bad_value: "   ",
                        expect: "GROUPS_RETENTION_DAYS must be a whole number of days",
                    },
                    EnvCase {
                        var: "GROUPS_RETENTION_DAYS",
                        bad_value: "0",
                        expect: "GROUPS_RETENTION_DAYS must be between 1 and",
                    },
                    // The ceiling: a retention beyond the range make_interval can subtract
                    // from now() passes startup and then raises 22008 on every sweep,
                    // pausing the subscription.
                    EnvCase {
                        var: "GROUPS_RETENTION_DAYS",
                        bad_value: "99999999",
                        expect: "GROUPS_RETENTION_DAYS must be between 1 and",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "groups create name",
                        cap: groupsapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("groups.create", "name")],
                        probe: Arc::new(groups::conformance::conformance_name_rejected),
                    },
                    CapCase {
                        name: "groups list mine cursor",
                        cap: groupsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("groups.listMine", "cursor")],
                        probe: Arc::new(groups::conformance::conformance_cursor_rejected),
                    },
                    CapCase {
                        name: "groups members cursor",
                        cap: groupsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("groups.members", "cursor")],
                        probe: Arc::new(groups::conformance::conformance_members_cursor_rejected),
                    },
                    CapCase {
                        name: "groups pending cursor",
                        cap: groupsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("groups.pending", "cursor")],
                        probe: Arc::new(groups::conformance::conformance_pending_cursor_rejected),
                    },
                    CapCase {
                        name: "groups invite target handle",
                        cap: accountsapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("groups.invite", "target_handle")],
                        probe: Arc::new(groups::conformance::conformance_target_handle_rejected),
                    },
                    CapCase {
                        name: "cp.invoke groups input value",
                        cap: groups::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("groups"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(groups::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "groups admin bound group id",
                        cap: groups::conformance::UUID_SHAPE_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(groups::conformance::conformance_admin_group_rejected),
                    },
                    CapCase {
                        name: "groups admin promoted user id",
                        cap: groups::conformance::UUID_SHAPE_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(groups::conformance::conformance_admin_user_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                // The accounts directory IS groups' one synchronous external dependency:
                // every member/pending page hydrates its handles through it. The case drives
                // the hydrate call those pages make, discriminating on status, so a
                // capability that cannot be reached surfaces 503 and never a page of blank
                // handles. `invite` and `join` fold through the SAME
                // service::directory_unavailable but re-check the caller's role in the
                // database first, so neither is reachable without a live store. The full
                // invite path under an accounts outage is unproven by any assertion.
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "groups member page hydrate over a failing accounts directory capability",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match groups::conformance::conformance_directory_outage().await {
                                Err(error) if error.status.http() == 503 => {
                                    OutageClass::Unavailable
                                }
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(_) => OutageClass::Other(
                                    "the page hydrated with the directory capability down"
                                        .into(),
                                ),
                            }
                        })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                na("groups performs no password hashing"),
            ),
        ],
    }
}

fn gateway() -> Entry {
    Entry {
        module: "gateway",
        stances: vec![
            (
                Convention::EnvValidation,
                na("gateway topology and peer values are injected by cmd roots; its dev flags are boolean gates"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    // The front's OWN enforcement of the two credential caps, which no
                    // other case executes: accounts' and apikeys' own cases probe their
                    // module-side checks, which these spare the round-trip. Both are
                    // reached from every credentialed request on
                    // both planes AND from the `/push` handshake frame, where the values
                    // arrive from a client that cannot set headers.
                    CapCase {
                        name: "gateway presented bearer",
                        cap: accountsapi::MAX_ACCESS_TOKEN_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(gateway::conformance::conformance_session_token_rejected),
                    },
                    CapCase {
                        name: "gateway presented api key",
                        cap: apikeysapi::MAX_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(gateway::conformance::conformance_api_key_rejected),
                    },
                    // The field the gateway both NAMES and BOUNDS itself: an
                    // authenticated `/push` client picks its own group names, and each
                    // accepted one is stored per connection and per process.
                    CapCase {
                        name: "gateway push group name",
                        cap: gateway::conformance::MAX_GROUP_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(gateway::conformance::conformance_group_name_rejected),
                    },
                    // The method string of a `/push` invoke frame: the front both names and
                    // bounds it before any backend dispatch.
                    CapCase {
                        name: "gateway push invoke method",
                        cap: gateway::conformance::MAX_INVOKE_METHOD_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(gateway::conformance::conformance_invoke_method_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![
                    OutageCase {
                        name: "gateway RealKeyVerifier over a failing apikeys capability",
                        probe: Arc::new(|| {
                            Box::pin(async {
                                match gateway::conformance::conformance_key_outage().await {
                                    Err(_) => OutageClass::Unavailable,
                                    Ok(None) => OutageClass::Rejected,
                                    Ok(Some(_)) => OutageClass::Other(
                                        "lookup returned a record from a down dependency".into(),
                                    ),
                                }
                            })
                        }),
                    },
                    OutageCase {
                        name: "gateway bearer admission over a failing session verifier",
                        probe: Arc::new(|| {
                            Box::pin(async {
                                match gateway::conformance::conformance_session_outage_status()
                                    .await
                                    .as_u16()
                                {
                                    503 => OutageClass::Unavailable,
                                    401 => OutageClass::Rejected,
                                    status => OutageClass::Other(format!(
                                        "unexpected HTTP status {status}"
                                    )),
                                }
                            })
                        }),
                    },
                ])),
            ),
            (
                Convention::ArgonParity,
                na("gateway delegates credential verification and performs no password hashing"),
            ),
        ],
    }
}

fn inventory() -> Entry {
    Entry {
        module: "inventory",
        stances: vec![
            (
                Convention::EnvValidation,
                na("INVENTORY_DEV_GRANT is a boolean presence-gate, not a parsed value"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "cp.invoke inventory input value",
                        cap: inventory::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("inventory"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(inventory::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "inventory admin grant key",
                        cap: inventory::conformance::GRANT_REQUEST_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(inventory::conformance::conformance_grant_request_id_rejected),
                    },
                ])),
            ),
            (Convention::InfraOutage503, na("inventory has no bespoke credential verifier")),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn leaderboard() -> Entry {
    all_na(
        "leaderboard",
        "leaderboard parses no process environment",
        "leaderboard takes no player-supplied free-text field",
        "leaderboard has no credential verifier",
    )
}

fn lorehub() -> Entry {
    Entry {
        module: "lorehub",
        stances: vec![
            (
                Convention::EnvValidation,
                // LORE_AUDIENCE and LORE_RESOURCE_TEMPLATE configure one resource server, both or
                // neither. The harness sets one variable alone, so each case carries a VALID
                // value and executes the pair refusal, naming its own variable. A pair that
                // authzapi's ResourceServer::validate refuses (is_web_audience included) needs
                // both set, which no EnvCase can express: lorehub's init tests pin that branch
                // (modules/lorehub/src/tests.rs, a_pair_validate_refuses_fails_init).
                Stance::Applies(Fixture::EnvValidation(vec![
                    EnvCase {
                        var: "LORE_AUDIENCE",
                        bad_value: "https://lore.example.com",
                        expect: "LORE_AUDIENCE is set but LORE_RESOURCE_TEMPLATE is not",
                    },
                    EnvCase {
                        var: "LORE_RESOURCE_TEMPLATE",
                        bad_value: "https://lore.example.com/repo/{id}",
                        expect: "LORE_RESOURCE_TEMPLATE is set but LORE_AUDIENCE is not",
                    },
                    // Valid root domains set alone execute the refusal of domains without the
                    // pair; malformed domains need the pair, pinned by lorehub's init tests
                    // (root_domains_validate_refuses_fail_init).
                    EnvCase {
                        var: "LORE_ROOT_DOMAINS",
                        bad_value: "lore.example.com",
                        expect: "LORE_ROOT_DOMAINS is set but LORE_AUDIENCE and LORE_RESOURCE_TEMPLATE are not",
                    },
                    // LORE_LOGIN_AUDIENCE alone: init parses it on its own. Blank rather than
                    // empty because std::env::set_var("") REMOVES the variable on Windows. Unset
                    // fails migrate, which this boot never reaches: lorehub's tests pin that branch
                    // (an_unset_login_audience_fails_migrate).
                    EnvCase {
                        var: "LORE_LOGIN_AUDIENCE",
                        bad_value: "   ",
                        expect: "invalid LORE_LOGIN_AUDIENCE: blank",
                    },
                    EnvCase {
                        var: "LORE_LOGIN_AUDIENCE",
                        bad_value: "swarog",
                        expect: "invalid LORE_LOGIN_AUDIENCE: the Swarog audience is the game API's",
                    },
                    EnvCase {
                        var: "LORE_LOGIN_AUDIENCE",
                        bad_value: "https://lore.example.com",
                        expect: "invalid LORE_LOGIN_AUDIENCE: an http:// or https:// audience names a resource server",
                    },
                    // The bridge: each variable's own value is checked first, then the combination.
                    // One valid bridge variable alone executes the missing-LORE_AUDIENCE refusal; a
                    // partial trio and a CA file with an http URL need several variables, pinned by
                    // lorehub's bridge_config tests, as is a CA file that holds no certificate.
                    EnvCase {
                        var: "LORE_GRPC_URL",
                        bad_value: "http://lore.example.com:41337",
                        expect: "LORE_GRPC_URL is set but LORE_AUDIENCE is not",
                    },
                    EnvCase {
                        var: "LOREHUB_BRIDGE_CLIENT_ID",
                        bad_value: "lore-bridge",
                        expect: "LOREHUB_BRIDGE_CLIENT_ID is set but LORE_AUDIENCE is not",
                    },
                    EnvCase {
                        var: "LOREHUB_BRIDGE_CLIENT_SECRET",
                        bad_value: "bridge-secret",
                        expect: "LOREHUB_BRIDGE_CLIENT_SECRET is set but LORE_AUDIENCE is not",
                    },
                    EnvCase {
                        var: "LORE_GRPC_URL",
                        bad_value: "ftp://lore.example.com",
                        expect: "invalid LORE_GRPC_URL: the scheme must be http or https",
                    },
                    EnvCase {
                        var: "LOREHUB_BRIDGE_CLIENT_ID",
                        bad_value: "   ",
                        expect: "invalid LOREHUB_BRIDGE_CLIENT_ID: blank",
                    },
                    EnvCase {
                        var: "LOREHUB_BRIDGE_CLIENT_SECRET",
                        bad_value: "   ",
                        expect: "invalid LOREHUB_BRIDGE_CLIENT_SECRET: blank",
                    },
                    EnvCase {
                        var: "LORE_GRPC_CA_FILE",
                        bad_value: "no/such/lore-ca.pem",
                        expect: "invalid LORE_GRPC_CA_FILE: cannot read",
                    },
                    EnvCase {
                        var: "LOREHUB_BRIDGE_SWEEP_SECS",
                        bad_value: "0",
                        expect: "invalid LOREHUB_BRIDGE_SWEEP_SECS",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                // Each case runs the op itself (a Revisions or User op, or the admin invoke) with no
                // loreserver (a list probe with an authz that is down, a member probe with no
                // reachable database): within the cap it passes its checks and answers Unavailable
                // (Internal for a member probe), over it
                // (and, for an id of one admitted length, one byte under it) the field's own check
                // answers Invalid.
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "lorehub branch head repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.branchHead", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_branch_head_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub branch head branch",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.branchHead", "branch")],
                        probe: Arc::new(lorehub::conformance::conformance_branch_head_branch_rejected),
                    },
                    CapCase {
                        name: "lorehub default branch repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.defaultBranch", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_default_branch_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub merged heads repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.mergedHeads", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_merged_heads_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub merged heads head",
                        cap: lorehub::conformance::REVISION_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.mergedHeads", "head")],
                        probe: Arc::new(lorehub::conformance::conformance_merged_heads_head_rejected),
                    },
                    CapCase {
                        name: "lorehub merged heads stop at",
                        cap: lorehub::conformance::REVISION_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.mergedHeads", "stop_at")],
                        probe: Arc::new(lorehub::conformance::conformance_merged_heads_stop_at_rejected),
                    },
                    CapCase {
                        name: "lorehub merged heads candidate",
                        cap: lorehub::conformance::REVISION_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.mergedHeads", "candidates")],
                        probe: Arc::new(lorehub::conformance::conformance_merged_heads_candidate_rejected),
                    },
                    CapCase {
                        name: "lorehub merged heads candidate count",
                        cap: lorehub::conformance::MAX_CANDIDATES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(lorehub::conformance::conformance_merged_heads_candidate_count_rejected),
                    },
                    CapCase {
                        name: "lorehub create name",
                        cap: lorehub::conformance::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.create", "name")],
                        probe: Arc::new(lorehub::conformance::conformance_create_name_rejected),
                    },
                    CapCase {
                        name: "lorehub create description",
                        cap: lorehub::conformance::MAX_DESCRIPTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.create", "description")],
                        probe: Arc::new(lorehub::conformance::conformance_create_description_rejected),
                    },
                    CapCase {
                        name: "lorehub delete repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.delete", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_delete_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub delete confirm name",
                        cap: lorehub::conformance::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.delete", "confirm_name")],
                        probe: Arc::new(lorehub::conformance::conformance_delete_confirm_name_rejected),
                    },
                    CapCase {
                        name: "lorehub list cursor",
                        cap: lorehub::conformance::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.list", "cursor")],
                        probe: Arc::new(lorehub::conformance::conformance_list_cursor_rejected),
                    },
                    CapCase {
                        name: "lorehub public list cursor",
                        cap: lorehub::conformance::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.publicList", "cursor")],
                        probe: Arc::new(lorehub::conformance::conformance_public_list_cursor_rejected),
                    },
                    CapCase {
                        name: "lorehub members repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.members", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_members_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub add member repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.addMember", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_add_member_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub add member handle",
                        cap: lorehub::conformance::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.addMember", "handle")],
                        probe: Arc::new(lorehub::conformance::conformance_add_member_handle_rejected),
                    },
                    CapCase {
                        name: "lorehub add member role",
                        cap: lorehub::conformance::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.addMember", "role")],
                        probe: Arc::new(lorehub::conformance::conformance_add_member_role_rejected),
                    },
                    CapCase {
                        name: "lorehub change member repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.changeMember", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_change_member_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub change member user",
                        cap: lorehub::conformance::MAX_USER_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.changeMember", "user")],
                        probe: Arc::new(lorehub::conformance::conformance_change_member_user_rejected),
                    },
                    CapCase {
                        name: "lorehub change member role",
                        cap: lorehub::conformance::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.changeMember", "role")],
                        probe: Arc::new(lorehub::conformance::conformance_change_member_role_rejected),
                    },
                    CapCase {
                        name: "lorehub change member shown role",
                        cap: lorehub::conformance::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.changeMember", "shown_role")],
                        probe: Arc::new(lorehub::conformance::conformance_change_member_shown_role_rejected),
                    },
                    CapCase {
                        name: "lorehub remove member repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.removeMember", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_remove_member_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub remove member user",
                        cap: lorehub::conformance::MAX_USER_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.removeMember", "user")],
                        probe: Arc::new(lorehub::conformance::conformance_remove_member_user_rejected),
                    },
                    CapCase {
                        name: "lorehub remove member shown role",
                        cap: lorehub::conformance::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.removeMember", "shown_role")],
                        probe: Arc::new(lorehub::conformance::conformance_remove_member_shown_role_rejected),
                    },
                    CapCase {
                        name: "lorehub protect repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.protect", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_protect_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub protect branch",
                        cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.protect", "branch")],
                        probe: Arc::new(lorehub::conformance::conformance_protect_branch_rejected),
                    },
                    CapCase {
                        name: "lorehub set visibility repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.setVisibility", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_set_visibility_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub locks repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.locks", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_locks_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub locks branch",
                        cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.locks", "branch")],
                        probe: Arc::new(lorehub::conformance::conformance_locks_branch_rejected),
                    },
                    CapCase {
                        name: "lorehub locks cursor",
                        cap: lorehub::conformance::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.locks", "cursor")],
                        probe: Arc::new(lorehub::conformance::conformance_locks_cursor_rejected),
                    },
                    CapCase {
                        name: "lorehub my locks cursor",
                        cap: lorehub::conformance::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.myLocks", "cursor")],
                        probe: Arc::new(lorehub::conformance::conformance_my_locks_cursor_rejected),
                    },
                    CapCase {
                        name: "lorehub public locks repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.publicLocks", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_public_locks_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub public locks branch",
                        cap: lorehub::conformance::MAX_BRANCH_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.publicLocks", "branch")],
                        probe: Arc::new(lorehub::conformance::conformance_public_locks_branch_rejected),
                    },
                    CapCase {
                        name: "lorehub public locks cursor",
                        cap: lorehub::conformance::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.publicLocks", "cursor")],
                        probe: Arc::new(lorehub::conformance::conformance_public_locks_cursor_rejected),
                    },
                    CapCase {
                        name: "lorehub users repository",
                        cap: lorehub::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.users", "repository")],
                        probe: Arc::new(lorehub::conformance::conformance_users_repository_rejected),
                    },
                    CapCase {
                        name: "lorehub users id",
                        cap: lorehub::conformance::MAX_USER_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("lorehub.users", "ids")],
                        probe: Arc::new(lorehub::conformance::conformance_users_id_rejected),
                    },
                    CapCase {
                        name: "lorehub users id count",
                        cap: lorehub::conformance::MAX_USER_IDS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(lorehub::conformance::conformance_users_id_count_rejected),
                    },
                    CapCase {
                        name: "cp.invoke lorehub input value",
                        cap: lorehub::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("lorehub"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(lorehub::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (Convention::InfraOutage503, na("lorehub has no credential verifier")),
            (Convention::ArgonParity, na("this module performs no password hashing")),
        ],
    }
}

fn mail() -> Entry {
    Entry {
        module: "mail",
        stances: vec![
            (
                Convention::EnvValidation,
                // One case per MAIL_* variable, each set ALONE by the harness. Blank rather
                // than empty because std::env::set_var("") REMOVES the variable on Windows,
                // where the case would then assert the unset path — which is the compiled
                // default, not a failure.
                //
                // The five MAIL_SMTP_* cases carry VALID values on purpose: with one
                // variable set, MAIL_PROVIDER is never `smtp`, so what they execute is the
                // group refusal — a relay setting an operator believes is configured must
                // not boot into a channel that ignores it. Each names its own variable, so a
                // key dropped from config::SMTP_VARS turns only its own case red.
                Stance::Applies(Fixture::EnvValidation(vec![
                    EnvCase {
                        var: "MAIL_PROVIDER",
                        bad_value: "postbox",
                        expect: "invalid MAIL_PROVIDER: unknown provider",
                    },
                    // The smtp arm's own entry branch, reachable with this one variable
                    // because config::smtp_settings runs before the MAIL_FROM cross-check.
                    EnvCase {
                        var: "MAIL_PROVIDER",
                        bad_value: "smtp",
                        expect: "MAIL_PROVIDER=smtp but MAIL_SMTP_HOST is not set",
                    },
                    EnvCase {
                        var: "MAIL_FROM",
                        bad_value: "ops@",
                        expect: "invalid MAIL_FROM: is not a routable address",
                    },
                    // The cross-field rule, which no per-field parse can reach: a valid
                    // address with no provider is a channel that enqueues and never drains.
                    EnvCase {
                        var: "MAIL_FROM",
                        bad_value: "ops@example.com",
                        expect: "MAIL_FROM is set but MAIL_PROVIDER is not",
                    },
                    EnvCase {
                        var: "MAIL_SEND_TIMEOUT_MS",
                        bad_value: "   ",
                        expect: "invalid MAIL_SEND_TIMEOUT_MS: must be a whole number",
                    },
                    // The ceiling, derived from the drain's backoff cap: a send budget
                    // allowed to outlast the longest gap the retry ladder waits inverts the
                    // ladder, and the same value becomes a statement_timeout. The value is
                    // far above any plausible budget, so the case pins the bound's EXISTENCE
                    // rather than its current number.
                    EnvCase {
                        var: "MAIL_SEND_TIMEOUT_MS",
                        bad_value: "99999999999",
                        expect: "invalid MAIL_SEND_TIMEOUT_MS: must be between 1 and",
                    },
                    EnvCase {
                        var: "MAIL_MAX_ATTEMPTS",
                        bad_value: "   ",
                        expect: "invalid MAIL_MAX_ATTEMPTS: must be a whole number",
                    },
                    EnvCase {
                        var: "MAIL_MAX_ATTEMPTS",
                        bad_value: "0",
                        expect: "invalid MAIL_MAX_ATTEMPTS: must be between 1 and",
                    },
                    EnvCase {
                        var: "MAIL_RETENTION_DAYS",
                        bad_value: "   ",
                        expect: "invalid MAIL_RETENTION_DAYS: must be a whole number",
                    },
                    EnvCase {
                        var: "MAIL_RETENTION_DAYS",
                        bad_value: "99999999",
                        expect: "invalid MAIL_RETENTION_DAYS: must be between 1 and",
                    },
                    EnvCase {
                        var: "MAIL_SMTP_HOST",
                        bad_value: "relay.example.com",
                        expect: "MAIL_SMTP_HOST is set but MAIL_PROVIDER is not smtp",
                    },
                    EnvCase {
                        var: "MAIL_SMTP_PORT",
                        bad_value: "587",
                        expect: "MAIL_SMTP_PORT is set but MAIL_PROVIDER is not smtp",
                    },
                    EnvCase {
                        var: "MAIL_SMTP_USERNAME",
                        bad_value: "mailer",
                        expect: "MAIL_SMTP_USERNAME is set but MAIL_PROVIDER is not smtp",
                    },
                    EnvCase {
                        var: "MAIL_SMTP_PASSWORD",
                        bad_value: "unused",
                        expect: "MAIL_SMTP_PASSWORD is set but MAIL_PROVIDER is not smtp",
                    },
                    EnvCase {
                        var: "MAIL_SMTP_TLS",
                        bad_value: "starttls",
                        expect: "MAIL_SMTP_TLS is set but MAIL_PROVIDER is not smtp",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                // The first five drive service::validate_new, the one input policy the
                // enqueue authority runs for every caller before any statement carries the
                // value. The last three are the operator page's own: the cp.invoke input cap
                // and two shape checks driven through admin::MailAdmin::invoke against a
                // store that cannot connect, so an admitted length answers Internal and only
                // the guard's own Invalid counts as a rejection.
                //
                // The recipient case is the one that needed a non-ASCII fixture: lettre
                // applies its length limits to the PUNYCODE form while the cap counts raw
                // UTF-8, so an ASCII probe would be decided by the parser (319 bytes is the
                // longest ASCII address it accepts) rather than by the cap.
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "mail request idempotency key",
                        cap: mailevents::MAX_IDEMPOTENCY_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_idempotency_key_rejected),
                    },
                    CapCase {
                        name: "mail request recipient",
                        cap: mailevents::MAX_ADDRESS_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_recipient_rejected),
                    },
                    CapCase {
                        name: "mail request subject",
                        cap: mailevents::MAX_SUBJECT_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_subject_rejected),
                    },
                    CapCase {
                        name: "mail request body",
                        cap: mailevents::MAX_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_body_rejected),
                    },
                    CapCase {
                        name: "mail request kind",
                        cap: mailevents::MAX_KIND_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_kind_rejected),
                    },
                    CapCase {
                        name: "cp.invoke mail input value",
                        cap: mail::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("mail"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "mail admin send-test key",
                        cap: mail::conformance::TEST_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_test_key_rejected),
                    },
                    CapCase {
                        name: "mail admin bound message id",
                        cap: mail::conformance::OUTBOX_ID_SHAPE_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(mail::conformance::conformance_outbox_id_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("mail publishes no synchronous op — no #[http] route, no capability trait — so it has no request whose answer could be a 503: its ingress is a durable subscription, where infrastructure trouble propagates and the plane retries, and a relay it cannot reach is a queued retry ending in a parked row an operator requeues"),
            ),
            (
                Convention::ArgonParity,
                na("mail performs no password hashing: MAIL_SMTP_PASSWORD is a credential it PRESENTS to a relay, held in memory and sent, never a stored verifier"),
            ),
        ],
    }
}

fn match_module() -> Entry {
    Entry {
        module: "match",
        stances: vec![
            (
                Convention::EnvValidation,
                na("match parses no process environment"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "match report id",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("match.report", "ReportId")],
                        probe: Arc::new(match_module::conformance::conformance_report_id_rejected),
                    },
                    CapCase {
                        name: "match winner",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("match.report", "Winner")],
                        probe: Arc::new(match_module::conformance::conformance_winner_rejected),
                    },
                    CapCase {
                        name: "match loser",
                        cap: 128,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("match.report", "Loser")],
                        probe: Arc::new(match_module::conformance::conformance_loser_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("match has no credential verifier"),
            ),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn notifications() -> Entry {
    Entry {
        module: "notifications",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    // Only an UNSET variable takes the compiled default
                    // (notifications::projection::retention_days_from_env, the
                    // ASYNCEVENTS_HANDLER_TIMEOUT convention). A blank value is the
                    // divergence worth executing: `NOTIFICATIONS_RETENTION_DAYS=${RETENTION_DAYS}`
                    // with the outer variable unset expands to one, and audit's env_int would
                    // silently take its default here. Blank rather than empty because
                    // std::env::set_var("") REMOVES the variable on Windows, where the case
                    // would then assert nothing.
                    EnvCase {
                        var: "NOTIFICATIONS_RETENTION_DAYS",
                        bad_value: "   ",
                        expect: "NOTIFICATIONS_RETENTION_DAYS must be a whole number of days",
                    },
                    EnvCase {
                        var: "NOTIFICATIONS_RETENTION_DAYS",
                        bad_value: "0",
                        expect: "NOTIFICATIONS_RETENTION_DAYS must be between 1 and",
                    },
                    // The ceiling, which audit's twin does not have: a retention beyond the
                    // range make_interval can subtract from now() passes startup and then
                    // raises 22008 on every delivery, pausing the subscription. The value is
                    // far above any plausible ceiling so the case pins the bound's EXISTENCE
                    // rather than its current number.
                    EnvCase {
                        var: "NOTIFICATIONS_RETENTION_DAYS",
                        bad_value: "99999999",
                        expect: "NOTIFICATIONS_RETENTION_DAYS must be between 1 and",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "notifications message title",
                        cap: notificationsapi::MAX_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(notifications::conformance::conformance_title_rejected),
                    },
                    CapCase {
                        name: "notifications message body",
                        cap: notificationsapi::MAX_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(notifications::conformance::conformance_body_rejected),
                    },
                    CapCase {
                        name: "notifications message kind",
                        cap: notificationsapi::MAX_KIND_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(notifications::conformance::conformance_kind_rejected),
                    },
                    CapCase {
                        name: "notifications dedup key",
                        cap: notifications::conformance::MAX_DEDUP_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(notifications::conformance::conformance_dedup_key_rejected),
                    },
                    CapCase {
                        name: "notifications list cursor",
                        cap: notificationsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("notifications.list", "cursor")],
                        probe: Arc::new(notifications::conformance::conformance_cursor_rejected),
                    },
                    CapCase {
                        name: "notifications mark all read up_to",
                        cap: notificationsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("notifications.markAllRead", "up_to")],
                        probe: Arc::new(notifications::conformance::conformance_up_to_rejected),
                    },
                    CapCase {
                        name: "cp.invoke notifications input value",
                        cap: notifications::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("notifications"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(notifications::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("notifications has no external verifier to classify an outage of: its only dependency is the shared Postgres, where a failed read or write is a 500"),
            ),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn rating() -> Entry {
    all_na(
        "rating",
        "rating parses no process environment",
        "rating reads player ids and accepts no player-supplied free-text field",
        "rating has no external credential verifier",
    )
}

fn review() -> Entry {
    Entry {
        module: "review",
        stances: vec![
            (
                Convention::EnvValidation,
                na("review parses no process environment"),
            ),
            (
                Convention::InputByteCaps,
                // Each case runs the op itself on a service whose authz answers Unavailable and
                // whose pool cannot connect: within the cap create and list answer Unavailable,
                // an id that is not one of ours NotFound and the other ops Internal from the
                // store read, over it (and, for an id of one admitted length, one byte under it)
                // the field's own check answers Invalid.
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "review create repository",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "repository")],
                        probe: Arc::new(review::conformance::conformance_create_repository_rejected),
                    },
                    CapCase {
                        name: "review create source branch",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "source_branch")],
                        probe: Arc::new(review::conformance::conformance_create_source_branch_rejected),
                    },
                    CapCase {
                        name: "review create target branch",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "target_branch")],
                        probe: Arc::new(review::conformance::conformance_create_target_branch_rejected),
                    },
                    CapCase {
                        name: "review create title",
                        cap: reviewapi::MAX_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "title")],
                        probe: Arc::new(review::conformance::conformance_create_title_rejected),
                    },
                    CapCase {
                        name: "review create description",
                        cap: reviewapi::MAX_DESCRIPTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "description")],
                        probe: Arc::new(review::conformance::conformance_create_description_rejected),
                    },
                    CapCase {
                        name: "review create label",
                        cap: reviewapi::MAX_LABEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "labels")],
                        probe: Arc::new(review::conformance::conformance_create_label_rejected),
                    },
                    CapCase {
                        name: "review create label count",
                        cap: reviewapi::MAX_LABELS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(review::conformance::conformance_create_label_count_rejected),
                    },
                    CapCase {
                        name: "review create reviewer",
                        cap: accountsapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.create", "reviewers")],
                        probe: Arc::new(review::conformance::conformance_create_reviewer_rejected),
                    },
                    CapCase {
                        name: "review create reviewer count",
                        cap: reviewapi::MAX_REVIEWERS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(review::conformance::conformance_create_reviewer_count_rejected),
                    },
                    CapCase {
                        name: "review list repository",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.list", "repository")],
                        probe: Arc::new(review::conformance::conformance_list_repository_rejected),
                    },
                    CapCase {
                        name: "review rules repository",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.rules", "repository")],
                        probe: Arc::new(review::conformance::conformance_rules_repository_rejected),
                    },
                    CapCase {
                        name: "review set rules repository",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.setRules", "repository")],
                        probe: Arc::new(review::conformance::conformance_set_rules_repository_rejected),
                    },
                    CapCase {
                        name: "review open counts repository",
                        cap: review::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.openCounts", "repositories")],
                        probe: Arc::new(review::conformance::conformance_open_counts_repository_rejected),
                    },
                    CapCase {
                        name: "review open counts repository count",
                        cap: reviewapi::MAX_COUNTED_REPOSITORIES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(review::conformance::conformance_open_counts_repository_count_rejected),
                    },
                    CapCase {
                        name: "review list author id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.list", "author_id")],
                        probe: Arc::new(review::conformance::conformance_list_author_id_rejected),
                    },
                    CapCase {
                        name: "review list reviewer id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.list", "reviewer_id")],
                        probe: Arc::new(review::conformance::conformance_list_reviewer_id_rejected),
                    },
                    CapCase {
                        name: "review list cursor",
                        cap: reviewapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.list", "cursor")],
                        probe: Arc::new(review::conformance::conformance_list_cursor_rejected),
                    },
                    CapCase {
                        name: "review get merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.get", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_get_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review get cursor",
                        cap: reviewapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.get", "cursor")],
                        probe: Arc::new(review::conformance::conformance_get_cursor_rejected),
                    },
                    CapCase {
                        name: "review comment merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.comment", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_comment_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review comment body",
                        cap: reviewapi::MAX_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.comment", "body")],
                        probe: Arc::new(review::conformance::conformance_comment_body_rejected),
                    },
                    CapCase {
                        name: "review comment file",
                        cap: reviewapi::MAX_FILE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.comment", "file")],
                        probe: Arc::new(review::conformance::conformance_comment_file_rejected),
                    },
                    CapCase {
                        name: "review comment revision",
                        cap: reviewapi::REVISION_LEN,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.comment", "revision")],
                        probe: Arc::new(review::conformance::conformance_comment_revision_rejected),
                    },
                    CapCase {
                        name: "review comment thread root",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.comment", "thread_root")],
                        probe: Arc::new(review::conformance::conformance_comment_thread_root_rejected),
                    },
                    CapCase {
                        name: "review resolve merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.resolve", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_resolve_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review resolve comment id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.resolve", "comment_id")],
                        probe: Arc::new(review::conformance::conformance_resolve_comment_id_rejected),
                    },
                    CapCase {
                        name: "review review merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.review", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_review_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review review head",
                        cap: reviewapi::REVISION_LEN,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.review", "head")],
                        probe: Arc::new(review::conformance::conformance_review_head_rejected),
                    },
                    CapCase {
                        name: "review review body",
                        cap: reviewapi::MAX_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.review", "body")],
                        probe: Arc::new(review::conformance::conformance_review_body_rejected),
                    },
                    CapCase {
                        name: "review viewed merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.viewed", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_viewed_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review viewed file",
                        cap: reviewapi::MAX_FILE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.viewed", "file")],
                        probe: Arc::new(review::conformance::conformance_viewed_file_rejected),
                    },
                    CapCase {
                        name: "review viewed revision",
                        cap: reviewapi::REVISION_LEN,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.viewed", "revision")],
                        probe: Arc::new(review::conformance::conformance_viewed_revision_rejected),
                    },
                    CapCase {
                        name: "review viewed files merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.viewedFiles", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_viewed_files_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review viewed files cursor",
                        cap: reviewapi::MAX_VIEWED_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.viewedFiles", "cursor")],
                        probe: Arc::new(review::conformance::conformance_viewed_files_cursor_rejected),
                    },
                    CapCase {
                        name: "review ready merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.ready", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_ready_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review set reviewers merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.setReviewers", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_set_reviewers_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review set reviewers reviewer",
                        cap: accountsapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.setReviewers", "reviewers")],
                        probe: Arc::new(review::conformance::conformance_set_reviewers_reviewer_rejected),
                    },
                    CapCase {
                        name: "review set reviewers reviewer count",
                        cap: reviewapi::MAX_REVIEWERS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(review::conformance::conformance_set_reviewers_reviewer_count_rejected),
                    },
                    CapCase {
                        name: "review close merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.close", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_close_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review reopen merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.reopen", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_reopen_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review edit merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.edit", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_edit_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review edit title",
                        cap: reviewapi::MAX_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.edit", "title")],
                        probe: Arc::new(review::conformance::conformance_edit_title_rejected),
                    },
                    CapCase {
                        name: "review edit description",
                        cap: reviewapi::MAX_DESCRIPTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.edit", "description")],
                        probe: Arc::new(review::conformance::conformance_edit_description_rejected),
                    },
                    CapCase {
                        name: "review override merge request id",
                        cap: reviewapi::MAX_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.overrideReview", "merge_request_id")],
                        probe: Arc::new(review::conformance::conformance_override_merge_request_id_rejected),
                    },
                    CapCase {
                        name: "review override head",
                        cap: reviewapi::REVISION_LEN,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("review.overrideReview", "head")],
                        probe: Arc::new(review::conformance::conformance_override_head_rejected),
                    },
                    CapCase {
                        name: "review override reason",
                        cap: reviewapi::MAX_OVERRIDE_REASON_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("review.overrideReview", "reason")],
                        probe: Arc::new(review::conformance::conformance_override_reason_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                // authz answers every op's read check; an unreachable authz is Unavailable,
                // never an allow and never a NotFound that hides the outage.
                Stance::Applies(Fixture::InfraOutage503(vec![
                    OutageCase {
                        name: "review list over an unreachable authz",
                        probe: Arc::new(|| {
                            Box::pin(async {
                                match review::conformance::conformance_authz_outage().await {
                                    Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                    Err(error) => OutageClass::Other(format!(
                                        "unexpected error status {:?}: {}",
                                        error.status, error.msg
                                    )),
                                    Ok(()) => OutageClass::Other("list succeeded with authz down".into()),
                                }
                            })
                        }),
                    },
                    OutageCase {
                        name: "review cross-repository list over an unreachable authz",
                        probe: Arc::new(|| {
                            Box::pin(async {
                                match review::conformance::conformance_authz_outage_cross_list().await {
                                    Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                    Err(error) => OutageClass::Other(format!(
                                        "unexpected error status {:?}: {}",
                                        error.status, error.msg
                                    )),
                                    Ok(()) => OutageClass::Other("list succeeded with authz down".into()),
                                }
                            })
                        }),
                    },
                ])),
            ),
            (
                Convention::ArgonParity,
                na("review performs no password hashing"),
            ),
        ],
    }
}

fn scheduler() -> Entry {
    Entry {
        module: "scheduler",
        stances: vec![
            (
                Convention::EnvValidation,
                na("SCHEDULER_ENABLED is a boolean gate and intervals are database data"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![CapCase {
                    name: "cp.invoke scheduler input value",
                    cap: scheduler::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                    exact: false,
                    writer: Some("scheduler"),
                    credential: None,
                    proves: &[],
                    probe: Arc::new(scheduler::conformance::conformance_cp_invoke_input_rejected),
                }])),
            ),
            (Convention::InfraOutage503, na("scheduler has no credential verifier")),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn party() -> Entry {
    Entry {
        module: "party",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    // Only an UNSET variable takes the compiled default
                    // (party::lease_secs_from_env); a blank value fails startup.
                    EnvCase {
                        var: "PARTY_LEASE_SECS",
                        bad_value: "   ",
                        expect: "PARTY_LEASE_SECS must be a whole number of seconds",
                    },
                    EnvCase {
                        var: "PARTY_LEASE_SECS",
                        bad_value: "abc",
                        expect: "PARTY_LEASE_SECS must be a whole number of seconds",
                    },
                    EnvCase {
                        var: "PARTY_LEASE_SECS",
                        bad_value: "9",
                        expect: "PARTY_LEASE_SECS must be between 10 and 600",
                    },
                    EnvCase {
                        var: "PARTY_LEASE_SECS",
                        bad_value: "601",
                        expect: "PARTY_LEASE_SECS must be between 10 and 600",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![CapCase {
                    name: "party invite target handle",
                    cap: accountsapi::MAX_HANDLE_BYTES,
                    exact: false,
                    writer: None,
                    credential: None,
                    proves: &[("party.invite", "target_handle")],
                    probe: Arc::new(party::conformance::conformance_target_handle_rejected),
                }])),
            ),
            (
                Convention::InfraOutage503,
                // The accounts directory IS party's one synchronous external dependency. The
                // case drives Service::resolve_target, the directory step `invite` takes once
                // the caller's leadership is confirmed; `invite` itself reads leadership from
                // the database first, so it is unreachable without a live store. This
                // zero-I/O case does not cover the full invite path; the live-DB unit test
                // `invite_target_rules` (modules/party/src/service_tests.rs) asserts
                // `User::invite` returns Unavailable on a failing `find_by_handle`.
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "party invite target resolution over a failing accounts directory capability",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match party::conformance::conformance_directory_outage().await {
                                Err(error) if error.status.http() == 503 => {
                                    OutageClass::Unavailable
                                }
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(_) => OutageClass::Other(
                                    "the target resolved with the directory capability down"
                                        .into(),
                                ),
                            }
                        })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                na("party performs no password hashing"),
            ),
        ],
    }
}

fn storage() -> Entry {
    Entry {
        module: "storage",
        stances: vec![
            (
                Convention::EnvValidation,
                na("storage parses no process environment: its caps are contract consts, its retention is none (a save must not evaporate) and its only handle is the shared pool app::run injects"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "storage put collection",
                        cap: storageapi::MAX_COLLECTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.put", "collection")],
                        probe: Arc::new(storage::conformance::conformance_collection_rejected),
                    },
                    CapCase {
                        name: "storage put key",
                        cap: storageapi::MAX_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.put", "key")],
                        probe: Arc::new(storage::conformance::conformance_key_rejected),
                    },
                    CapCase {
                        name: "storage put value",
                        cap: storageapi::MAX_VALUE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.put", "value")],
                        probe: Arc::new(storage::conformance::conformance_value_rejected),
                    },
                    CapCase {
                        name: "storage get collection",
                        cap: storageapi::MAX_COLLECTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.get", "collection")],
                        probe: Arc::new(storage::conformance::conformance_get_collection_rejected),
                    },
                    CapCase {
                        name: "storage get key",
                        cap: storageapi::MAX_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.get", "key")],
                        probe: Arc::new(storage::conformance::conformance_get_key_rejected),
                    },
                    CapCase {
                        name: "storage delete collection",
                        cap: storageapi::MAX_COLLECTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.delete", "collection")],
                        probe: Arc::new(storage::conformance::conformance_delete_collection_rejected),
                    },
                    CapCase {
                        name: "storage delete key",
                        cap: storageapi::MAX_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.delete", "key")],
                        probe: Arc::new(storage::conformance::conformance_delete_key_rejected),
                    },
                    CapCase {
                        name: "storage list collection",
                        cap: storageapi::MAX_COLLECTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.list", "collection")],
                        probe: Arc::new(storage::conformance::conformance_list_collection_rejected),
                    },
                    CapCase {
                        name: "storage list cursor",
                        cap: storageapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("storage.list", "cursor")],
                        probe: Arc::new(storage::conformance::conformance_cursor_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("storage declares no requires() and holds no capability handle — the owner id is the caller's own identity, resolved at the front door — so it has no external dependency whose outage could be classified; its only dependency is the shared Postgres, where a failed read or write is a 500"),
            ),
            (
                Convention::ArgonParity,
                na("storage performs no password hashing"),
            ),
        ],
    }
}

fn tracker() -> Entry {
    Entry {
        module: "tracker",
        stances: vec![
            (
                Convention::EnvValidation,
                na("tracker parses no process environment"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "tracker create key",
                        cap: trackerapi::MAX_KEY_LEN,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.create", "key")],
                        probe: Arc::new(tracker::conformance::conformance_create_key_rejected),
                    },
                    CapCase {
                        name: "tracker create name",
                        cap: trackerapi::MAX_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.create", "name")],
                        probe: Arc::new(tracker::conformance::conformance_create_name_rejected),
                    },
                    CapCase {
                        name: "tracker create description",
                        cap: trackerapi::MAX_DESCRIPTION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.create", "description")],
                        probe: Arc::new(tracker::conformance::conformance_create_description_rejected),
                    },
                    CapCase {
                        name: "tracker list cursor",
                        cap: trackerapi::MAX_KEY_LEN,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.list", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_list_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public projects cursor",
                        cap: trackerapi::MAX_KEY_LEN,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicProjects", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_projects_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public items query",
                        cap: trackerapi::MAX_QUERY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicItems", "query")],
                        probe: Arc::new(tracker::conformance::conformance_public_items_query_rejected),
                    },
                    CapCase {
                        name: "tracker public items cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicItems", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_items_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker list items query",
                        cap: trackerapi::MAX_QUERY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.listItems", "query")],
                        probe: Arc::new(tracker::conformance::conformance_list_items_query_rejected),
                    },
                    CapCase {
                        name: "tracker list items cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.listItems", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_list_items_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker create item claim token",
                        cap: trackerapi::MAX_CLAIM_TOKEN_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "claim_token")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_claim_token_rejected),
                    },
                    CapCase {
                        name: "tracker claim claimed for",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.claim", "claimed_for")],
                        probe: Arc::new(tracker::conformance::conformance_claim_claimed_for_rejected),
                    },
                    CapCase {
                        name: "tracker claim model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.claim", "model")],
                        probe: Arc::new(tracker::conformance::conformance_claim_model_rejected),
                    },
                    CapCase {
                        name: "tracker renew token",
                        cap: trackerapi::MAX_CLAIM_TOKEN_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.renew", "token")],
                        probe: Arc::new(tracker::conformance::conformance_renew_token_rejected),
                    },
                    CapCase {
                        name: "tracker unclaim token",
                        cap: trackerapi::MAX_CLAIM_TOKEN_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.unclaim", "token")],
                        probe: Arc::new(tracker::conformance::conformance_unclaim_token_rejected),
                    },
                    CapCase {
                        name: "tracker my claims cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.myClaims", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_my_claims_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker commits model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.commits", "model")],
                        probe: Arc::new(tracker::conformance::conformance_commits_model_rejected),
                    },
                    CapCase {
                        name: "tracker commits agent type",
                        cap: trackerapi::MAX_TRAILER_VALUE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.commits", "agent_type")],
                        probe: Arc::new(tracker::conformance::conformance_commits_agent_type_rejected),
                    },
                    CapCase {
                        name: "tracker commits kind",
                        cap: trackerapi::MAX_TRAILER_VALUE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.commits", "kind")],
                        probe: Arc::new(tracker::conformance::conformance_commits_kind_rejected),
                    },
                    CapCase {
                        name: "tracker commits cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.commits", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_commits_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker commits plan",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.commits", "plan")],
                        probe: Arc::new(tracker::conformance::conformance_commits_plan_rejected),
                    },
                    CapCase {
                        name: "tracker get document slug",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.getDocument", "slug")],
                        probe: Arc::new(tracker::conformance::conformance_get_document_slug_rejected),
                    },
                    CapCase {
                        name: "tracker list documents doc type",
                        cap: trackerapi::MAX_DOC_TYPE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.listDocuments", "doc_type")],
                        probe: Arc::new(tracker::conformance::conformance_list_documents_doc_type_rejected),
                    },
                    CapCase {
                        name: "tracker list documents query",
                        cap: trackerapi::MAX_QUERY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.listDocuments", "query")],
                        probe: Arc::new(tracker::conformance::conformance_list_documents_query_rejected),
                    },
                    CapCase {
                        name: "tracker list documents cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.listDocuments", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_list_documents_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker document revisions slug",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentRevisions", "slug")],
                        probe: Arc::new(tracker::conformance::conformance_document_revisions_slug_rejected),
                    },
                    CapCase {
                        name: "tracker document revisions cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentRevisions", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_document_revisions_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker sync document slug",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.syncDocument", "slug")],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_slug_rejected),
                    },
                    CapCase {
                        name: "tracker sync document title",
                        cap: trackerapi::MAX_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.syncDocument", "title")],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_title_rejected),
                    },
                    CapCase {
                        name: "tracker sync document body",
                        cap: trackerapi::MAX_DOC_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.syncDocument", "body")],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_body_rejected),
                    },
                    CapCase {
                        name: "tracker sync document model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.syncDocument", "model")],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_model_rejected),
                    },
                    CapCase {
                        name: "tracker sync document on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.syncDocument", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker sync document step title",
                        cap: trackerapi::MAX_TITLE_BYTES - 3,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.syncDocument", "steps.title")],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_step_title_rejected),
                    },
                    CapCase {
                        name: "tracker sync document steps",
                        cap: trackerapi::MAX_DOC_STEPS,
                        exact: false,
                        writer: None,
                        credential: None,
                        // A step count is no string input, so the inventory has no row for it to prove.
                        proves: &[],
                        probe: Arc::new(tracker::conformance::conformance_sync_document_steps_rejected),
                    },
                    CapCase {
                        name: "tracker record decision what",
                        cap: trackerapi::MAX_DECISION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.recordDecision", "what")],
                        probe: Arc::new(tracker::conformance::conformance_record_decision_what_rejected),
                    },
                    CapCase {
                        name: "tracker record decision quote",
                        cap: trackerapi::MAX_DECISION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.recordDecision", "quote")],
                        probe: Arc::new(tracker::conformance::conformance_record_decision_quote_rejected),
                    },
                    CapCase {
                        name: "tracker record decision decided by",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.recordDecision", "decided_by")],
                        probe: Arc::new(tracker::conformance::conformance_record_decision_decided_by_rejected),
                    },
                    CapCase {
                        name: "tracker record decision on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.recordDecision", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_record_decision_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker record decision model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.recordDecision", "model")],
                        probe: Arc::new(tracker::conformance::conformance_record_decision_model_rejected),
                    },
                    CapCase {
                        name: "tracker document decision decided by",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentDecision", "decided_by")],
                        probe: Arc::new(tracker::conformance::conformance_document_decision_decided_by_rejected),
                    },
                    CapCase {
                        name: "tracker document decision model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentDecision", "model")],
                        probe: Arc::new(tracker::conformance::conformance_document_decision_model_rejected),
                    },
                    CapCase {
                        name: "tracker document decision on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentDecision", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_document_decision_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker document decision quote",
                        cap: trackerapi::MAX_DECISION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentDecision", "quote")],
                        probe: Arc::new(tracker::conformance::conformance_document_decision_quote_rejected),
                    },
                    CapCase {
                        name: "tracker document decision slug",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentDecision", "slug")],
                        probe: Arc::new(tracker::conformance::conformance_document_decision_slug_rejected),
                    },
                    CapCase {
                        name: "tracker document decision what",
                        cap: trackerapi::MAX_DECISION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.documentDecision", "what")],
                        probe: Arc::new(tracker::conformance::conformance_document_decision_what_rejected),
                    },
                    CapCase {
                        name: "tracker set state what",
                        cap: trackerapi::MAX_DECISION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setState", "what")],
                        probe: Arc::new(tracker::conformance::conformance_set_state_what_rejected),
                    },
                    CapCase {
                        name: "tracker set state quote",
                        cap: trackerapi::MAX_DECISION_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setState", "quote")],
                        probe: Arc::new(tracker::conformance::conformance_set_state_quote_rejected),
                    },
                    CapCase {
                        name: "tracker set state decided by",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setState", "decided_by")],
                        probe: Arc::new(tracker::conformance::conformance_set_state_decided_by_rejected),
                    },
                    CapCase {
                        name: "tracker decisions query",
                        cap: trackerapi::MAX_QUERY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.decisions", "query")],
                        probe: Arc::new(tracker::conformance::conformance_decisions_query_rejected),
                    },
                    CapCase {
                        name: "tracker decisions cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.decisions", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_decisions_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker project by repository repository",
                        cap: tracker::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.projectByRepository", "repository")],
                        probe: Arc::new(tracker::conformance::conformance_project_by_repository_repository_rejected),
                    },
                    CapCase {
                        name: "tracker item history cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.itemHistory", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_item_history_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker item comments cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.itemComments", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_item_comments_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker item links cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.itemLinks", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_item_links_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public project by repository repository",
                        cap: tracker::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicProjectByRepository", "repository")],
                        probe: Arc::new(tracker::conformance::conformance_public_project_by_repository_repository_rejected),
                    },
                    CapCase {
                        name: "tracker public decisions query",
                        cap: trackerapi::MAX_QUERY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDecisions", "query")],
                        probe: Arc::new(tracker::conformance::conformance_public_decisions_query_rejected),
                    },
                    CapCase {
                        name: "tracker public decisions cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDecisions", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_decisions_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public commits model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicCommits", "model")],
                        probe: Arc::new(tracker::conformance::conformance_public_commits_model_rejected),
                    },
                    CapCase {
                        name: "tracker public commits agent type",
                        cap: trackerapi::MAX_TRAILER_VALUE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicCommits", "agent_type")],
                        probe: Arc::new(tracker::conformance::conformance_public_commits_agent_type_rejected),
                    },
                    CapCase {
                        name: "tracker public commits kind",
                        cap: trackerapi::MAX_TRAILER_VALUE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicCommits", "kind")],
                        probe: Arc::new(tracker::conformance::conformance_public_commits_kind_rejected),
                    },
                    CapCase {
                        name: "tracker public commits plan",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicCommits", "plan")],
                        probe: Arc::new(tracker::conformance::conformance_public_commits_plan_rejected),
                    },
                    CapCase {
                        name: "tracker public commits cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicCommits", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_commits_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public item history cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicItemHistory", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_item_history_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public item comments cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicItemComments", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_item_comments_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public item links cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicItemLinks", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_item_links_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public document slug",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDocument", "slug")],
                        probe: Arc::new(tracker::conformance::conformance_public_document_slug_rejected),
                    },
                    CapCase {
                        name: "tracker public documents doc type",
                        cap: trackerapi::MAX_DOC_TYPE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDocuments", "doc_type")],
                        probe: Arc::new(tracker::conformance::conformance_public_documents_doc_type_rejected),
                    },
                    CapCase {
                        name: "tracker public documents query",
                        cap: trackerapi::MAX_QUERY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDocuments", "query")],
                        probe: Arc::new(tracker::conformance::conformance_public_documents_query_rejected),
                    },
                    CapCase {
                        name: "tracker public documents cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDocuments", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_documents_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker public document revisions slug",
                        cap: trackerapi::MAX_SLUG_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDocumentRevisions", "slug")],
                        probe: Arc::new(tracker::conformance::conformance_public_document_revisions_slug_rejected),
                    },
                    CapCase {
                        name: "tracker public document revisions cursor",
                        cap: trackerapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.publicDocumentRevisions", "cursor")],
                        probe: Arc::new(tracker::conformance::conformance_public_document_revisions_cursor_rejected),
                    },
                    CapCase {
                        name: "tracker add member handle",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.addMember", "handle")],
                        probe: Arc::new(tracker::conformance::conformance_add_member_handle_rejected),
                    },
                    CapCase {
                        name: "tracker add member role",
                        cap: trackerapi::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.addMember", "role")],
                        probe: Arc::new(tracker::conformance::conformance_add_member_role_rejected),
                    },
                    CapCase {
                        name: "tracker change member role",
                        cap: trackerapi::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.changeMember", "role")],
                        probe: Arc::new(tracker::conformance::conformance_change_member_role_rejected),
                    },
                    CapCase {
                        name: "tracker change member shown role",
                        cap: trackerapi::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.changeMember", "shown_role")],
                        probe: Arc::new(tracker::conformance::conformance_change_member_shown_role_rejected),
                    },
                    CapCase {
                        name: "tracker change member user",
                        cap: trackerapi::MAX_USER_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.changeMember", "user")],
                        probe: Arc::new(tracker::conformance::conformance_change_member_user_rejected),
                    },
                    CapCase {
                        name: "tracker remove member shown role",
                        cap: trackerapi::MAX_ROLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.removeMember", "shown_role")],
                        probe: Arc::new(tracker::conformance::conformance_remove_member_shown_role_rejected),
                    },
                    CapCase {
                        name: "tracker remove member user",
                        cap: trackerapi::MAX_USER_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.removeMember", "user")],
                        probe: Arc::new(tracker::conformance::conformance_remove_member_user_rejected),
                    },
                    CapCase {
                        name: "tracker add area name",
                        cap: trackerapi::MAX_AREA_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.addArea", "name")],
                        probe: Arc::new(tracker::conformance::conformance_add_area_name_rejected),
                    },
                    CapCase {
                        name: "tracker rename area name",
                        cap: trackerapi::MAX_AREA_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.renameArea", "name")],
                        probe: Arc::new(tracker::conformance::conformance_rename_area_name_rejected),
                    },
                    CapCase {
                        name: "tracker set repository repository",
                        cap: tracker::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setRepository", "repository")],
                        probe: Arc::new(tracker::conformance::conformance_set_repository_repository_rejected),
                    },
                    CapCase {
                        name: "tracker set repository shown repository",
                        cap: tracker::conformance::ID_HEX_BYTES,
                        exact: true,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setRepository", "shown_repository")],
                        probe: Arc::new(tracker::conformance::conformance_set_repository_shown_repository_rejected),
                    },
                    CapCase {
                        name: "tracker create item title",
                        cap: trackerapi::MAX_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "title")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_title_rejected),
                    },
                    CapCase {
                        name: "tracker create item body",
                        cap: trackerapi::MAX_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "body")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_body_rejected),
                    },
                    CapCase {
                        name: "tracker create item model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "model")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_model_rejected),
                    },
                    CapCase {
                        name: "tracker create item flags",
                        cap: trackerapi::MAX_FLAGS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "flags")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_flags_rejected),
                    },
                    CapCase {
                        name: "tracker create item owner",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "owner")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_owner_rejected),
                    },
                    CapCase {
                        name: "tracker create item delegate",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "delegate")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_delegate_rejected),
                    },
                    CapCase {
                        name: "tracker create item on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker create item distinct because",
                        cap: trackerapi::MAX_REASON_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.createItem", "distinct_because")],
                        probe: Arc::new(tracker::conformance::conformance_create_item_distinct_because_rejected),
                    },
                    CapCase {
                        name: "tracker set fields title",
                        cap: trackerapi::MAX_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "title")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_title_rejected),
                    },
                    CapCase {
                        name: "tracker set fields body",
                        cap: trackerapi::MAX_BODY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "body")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_body_rejected),
                    },
                    CapCase {
                        name: "tracker set fields model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "model")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_model_rejected),
                    },
                    CapCase {
                        name: "tracker set fields flags",
                        cap: trackerapi::MAX_FLAGS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "flags")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_flags_rejected),
                    },
                    CapCase {
                        name: "tracker set fields owner",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "owner")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_owner_rejected),
                    },
                    CapCase {
                        name: "tracker set fields delegate",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "delegate")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_delegate_rejected),
                    },
                    CapCase {
                        name: "tracker set fields on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setFields", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_set_fields_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker set state subject",
                        cap: trackerapi::MAX_SUBJECT_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setState", "subject")],
                        probe: Arc::new(tracker::conformance::conformance_set_state_subject_rejected),
                    },
                    CapCase {
                        name: "tracker set state model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setState", "model")],
                        probe: Arc::new(tracker::conformance::conformance_set_state_model_rejected),
                    },
                    CapCase {
                        name: "tracker set state on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.setState", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_set_state_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker comment body",
                        cap: trackerapi::MAX_COMMENT_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.comment", "body")],
                        probe: Arc::new(tracker::conformance::conformance_comment_body_rejected),
                    },
                    CapCase {
                        name: "tracker comment model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.comment", "model")],
                        probe: Arc::new(tracker::conformance::conformance_comment_model_rejected),
                    },
                    CapCase {
                        name: "tracker comment on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.comment", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_comment_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker link to",
                        cap: trackerapi::MAX_REF_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.link", "to")],
                        probe: Arc::new(tracker::conformance::conformance_link_to_rejected),
                    },
                    CapCase {
                        name: "tracker link model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.link", "model")],
                        probe: Arc::new(tracker::conformance::conformance_link_model_rejected),
                    },
                    CapCase {
                        name: "tracker link on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.link", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_link_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "tracker unlink to",
                        cap: trackerapi::MAX_REF_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.unlink", "to")],
                        probe: Arc::new(tracker::conformance::conformance_unlink_to_rejected),
                    },
                    CapCase {
                        name: "tracker unlink model",
                        cap: trackerapi::MAX_MODEL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.unlink", "model")],
                        probe: Arc::new(tracker::conformance::conformance_unlink_model_rejected),
                    },
                    CapCase {
                        name: "tracker unlink on behalf of",
                        cap: trackerapi::MAX_HANDLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("tracker.unlink", "on_behalf_of")],
                        probe: Arc::new(tracker::conformance::conformance_unlink_on_behalf_of_rejected),
                    },
                    CapCase {
                        name: "cp.invoke tracker input value",
                        cap: tracker::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("tracker"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(tracker::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "cp.invoke tracker input value before the action",
                        cap: tracker::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("tracker"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(tracker::conformance::conformance_cp_invoke_input_before_action_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                // The tracker has two synchronous external dependencies. authz: every op asks it
                // what the caller may do before any write, and `tracker::service::authz` passes
                // its Unavailable through, never an allow. The accounts directory: the member ops
                // resolve handles (`find_by_handle`) and hydrate holders (`users_by_id`) through
                // it, and its Unavailable must pass through too, never a default that answers
                // UNKNOWN_HANDLE or blank handles. The member ops ask authz first, so the second
                // case drives the hydrate (`Projects::handles`) directly; it proves only that
                // helper. The `find_by_handle` lookup and the callers of `handles` have no case
                // yet (docs/todo/tracker.md).
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "tracker create over an unreachable authz capability",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match tracker::conformance::conformance_authz_outage().await {
                                Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(()) => OutageClass::Other(
                                    "create succeeded with the authz capability down".into(),
                                ),
                            }
                        })
                    }),
                },
                OutageCase {
                    name: "tracker member handles over an unreachable accounts directory capability",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match tracker::conformance::conformance_directory_outage().await {
                                Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(()) => OutageClass::Other(
                                    "the handles resolved with the directory capability down".into(),
                                ),
                            }
                        })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                na("tracker performs no password hashing"),
            ),
        ],
    }
}

fn wallet() -> Entry {
    Entry {
        module: "wallet",
        stances: vec![
            (
                Convention::EnvValidation,
                na("WALLET_DEV_SEED is a boolean presence-gate, not a parsed value"),
            ),
            (
                Convention::InputByteCaps,
                // Covers the three movement fields validate_movement enforces before ledger
                // SQL (idempotency_key/currency/reason — user_id is Opaque, an unvalidated
                // UUID), each through credit and debit on its own, the portal writer's input
                // cap and grant key, and the create form's Code, Name and Kind caps.
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "wallet credit idempotency key",
                        cap: walletapi::MAX_IDEMPOTENCY_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("wallet.credit", "movement.idempotency_key")],
                        probe: Arc::new(wallet::conformance::conformance_credit_idempotency_key_rejected),
                    },
                    CapCase {
                        name: "wallet credit currency",
                        cap: walletapi::MAX_CURRENCY_CODE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("wallet.credit", "movement.currency")],
                        probe: Arc::new(wallet::conformance::conformance_credit_currency_code_rejected),
                    },
                    CapCase {
                        name: "wallet credit reason",
                        cap: walletapi::MAX_REASON_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("wallet.credit", "movement.reason")],
                        probe: Arc::new(wallet::conformance::conformance_credit_reason_rejected),
                    },
                    CapCase {
                        name: "wallet debit idempotency key",
                        cap: walletapi::MAX_IDEMPOTENCY_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("wallet.debit", "movement.idempotency_key")],
                        probe: Arc::new(wallet::conformance::conformance_debit_idempotency_key_rejected),
                    },
                    CapCase {
                        name: "wallet debit currency",
                        cap: walletapi::MAX_CURRENCY_CODE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("wallet.debit", "movement.currency")],
                        probe: Arc::new(wallet::conformance::conformance_debit_currency_code_rejected),
                    },
                    CapCase {
                        name: "wallet debit reason",
                        cap: walletapi::MAX_REASON_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("wallet.debit", "movement.reason")],
                        probe: Arc::new(wallet::conformance::conformance_debit_reason_rejected),
                    },
                    CapCase {
                        name: "cp.invoke wallet input value",
                        cap: wallet::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("wallet"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(wallet::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "wallet admin grant key",
                        cap: walletapi::MAX_IDEMPOTENCY_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(wallet::conformance::conformance_admin_key_rejected),
                    },
                    CapCase {
                        name: "wallet admin create code",
                        cap: walletapi::MAX_CURRENCY_CODE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(wallet::conformance::conformance_create_code_rejected),
                    },
                    CapCase {
                        name: "wallet admin create name",
                        cap: wallet::conformance::CREATE_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(wallet::conformance::conformance_create_name_rejected),
                    },
                    CapCase {
                        name: "wallet admin create kind",
                        cap: wallet::conformance::CREATE_KIND_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(wallet::conformance::conformance_create_kind_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                na("wallet has no external credential verifier"),
            ),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

fn all_na(
    module: &'static str,
    env_why: &'static str,
    caps_why: &'static str,
    outage_why: &'static str,
) -> Entry {
    Entry {
        module,
        stances: vec![
            (Convention::EnvValidation, na(env_why)),
            (Convention::InputByteCaps, na(caps_why)),
            (Convention::InfraOutage503, na(outage_why)),
            (
                Convention::ArgonParity,
                na("this module performs no password hashing"),
            ),
        ],
    }
}

