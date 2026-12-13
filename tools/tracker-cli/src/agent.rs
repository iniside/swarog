//! `tracker agent create|list|session|disable|enable|delete`: the caller's agent accounts,
//! through the `accounts.*Agent` ops. accounts refuses an agent caller itself.
//!
//! `agent session <agent> --profile <p>` writes the minted session into profile `<p>`, never the
//! caller's: there `--profile` names the target, and the caller is `--from`, else
//! `TRACKER_PROFILE`, else the default profile. A target that already holds tokens is refused
//! unless `--replace`.

use std::collections::BTreeMap;
use std::io::Write;

use serde::Deserialize;
use serde_json::json;

use crate::args::{self, Args};
use crate::auth::{self, Tokens};
use crate::config::{self, Profile, Store};
use crate::http::{parse, Session};
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// `accountsapi::AgentSummary` as sent.
#[derive(Debug, Clone, Deserialize)]
struct Agent {
    id: String,
    handle: String,
    display_name: String,
    #[serde(default)]
    suspended: bool,
    #[serde(default)]
    suspended_by: SuspendedBy,
}

/// `accountsapi::SuspendedBy` as sent: who holds the agent's own suspension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SuspendedBy {
    #[default]
    None,
    Parent,
    Operator,
}

/// `accountsapi::Session` as sent.
#[derive(Debug, Deserialize)]
struct AgentSession {
    user_id: String,
    token: String,
    #[serde(default)]
    refresh_token: String,
    access_expires_in_secs: i64,
}

fn line(agent: &Agent) -> String {
    let state = match (agent.suspended, agent.suspended_by) {
        (_, SuspendedBy::Operator) => "  (suspended by an operator)",
        (_, SuspendedBy::Parent) => "  (disabled)",
        (true, SuspendedBy::None) => "  (suspended)",
        (false, SuspendedBy::None) => "",
    };
    format!("{}  {}  {}{state}", agent.id, agent.handle, agent.display_name)
}

/// The agent's id: `agent` itself, or for a `Name#1234` handle the id of the caller's agent with it.
fn agent_id(session: &Session, agent: &str) -> Result<String, Fail> {
    if !agent.contains('#') {
        return Ok(agent.to_string());
    }
    let agents: Vec<Agent> = parse(session.call(route("accounts.listAgents"), &[], None)?, "agent list")?;
    agents
        .into_iter()
        .find(|known| known.handle == agent)
        .map(|known| known.id)
        .ok_or_else(|| Fail::failed(format!("no agent `{agent}` among yours: see `tracker agent list`")))
}

pub fn create(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let name = args::one_word(rest, "the agent's display name (its role)")?;
    let session = Session::open(ctx)?;
    let answer = session.call(route("accounts.createAgent"), &[], Some(&json!({ "displayName": name })))?;
    let agent: Agent = parse(answer.clone(), "agent")?;
    emit(ctx, out, &format!("agent {} created: {}", agent.handle, agent.id), &answer)
}

pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let answer = session.call(route("accounts.listAgents"), &[], None)?;
    let agents: Vec<Agent> = parse(answer.clone(), "agent list")?;
    let text = if agents.is_empty() { "no agents: run `tracker agent create <role>`".to_string() } else { agents.iter().map(line).collect::<Vec<_>>().join("\n") };
    emit(ctx, out, &text, &json!({ "agents": answer }))
}

/// `disable`, `enable` or `delete`.
pub fn change(ctx: &Ctx, args: &Args, verb: &str, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let agent = args::one_word(rest, "an agent id or handle")?;
    let session = Session::open(ctx)?;
    let id = agent_id(&session, agent)?;
    let wire = match verb {
        "disable" => "accounts.disableAgent",
        "enable" => "accounts.enableAgent",
        _ => "accounts.deleteAgent",
    };
    let answer = session.call(route(wire), &[], Some(&json!({ "agentId": id })))?;
    if verb == "delete" {
        return emit(ctx, out, &format!("agent {agent} deleted"), &json!({ "deleted": id }));
    }
    let summary: Agent = parse(answer.clone(), "agent")?;
    emit(ctx, out, &format!("{}d: {}", verb, line(&summary)), &answer)
}

pub fn session(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["from", "client-id", "replace"])?;
    let agent = args::one_word(rest, "an agent id or handle")?;
    let target = args.require("profile")?.to_string();
    config::valid_name(&target)?;
    let caller_ctx = Ctx { env: ctx.env, json: ctx.json, profile: args.value("from")?.map(str::to_string) };
    let session = Session::open(&caller_ctx)?;
    if session.name() == target {
        return Err(Fail::usage(format!(
            "`--profile {target}` is the calling profile: the agent's session goes into another profile (pick the caller with `--from`)"
        )));
    }
    let store = Store::open(ctx.env)?;
    let existing = store.profile(&target)?;
    let profile = match &existing {
        Some(profile) => {
            if args.value("client-id")?.is_some_and(|id| id != profile.client_id) {
                return Err(Fail::usage(format!("profile `{target}` exists with client id `{}`", profile.client_id)));
            }
            if profile.gateway != session.profile().gateway {
                return Err(Fail::failed(format!(
                    "profile `{target}` names gateway {}, the calling profile `{}` {}",
                    profile.gateway,
                    session.name(),
                    session.profile().gateway
                )));
            }
            profile.clone()
        }
        None => Profile {
            gateway: session.profile().gateway.clone(),
            api_key: session.profile().api_key.clone(),
            // The caller's client: on a deployed host it has a generated id, not the dev default.
            client_id: args.value("client-id")?.unwrap_or(&session.profile().client_id).to_string(),
            project: session.profile().project.clone(),
            projects: BTreeMap::new(),
            on_behalf_of: None,
        },
    };
    // Re-minting over a live session needs `--replace`; the old refresh family is left to expire.
    if existing.is_some() && !args.has("replace") && auth::load(&store, &target)?.is_some() {
        return Err(Fail::failed(format!(
            "profile `{target}` already holds a session: pass `--replace` to replace it, or pick another `--profile`"
        )));
    }
    let id = agent_id(&session, agent)?;
    let answer = session.call(route("accounts.issueAgentSession"), &[], Some(&json!({ "agentId": id, "clientId": profile.client_id })))?;
    let minted: AgentSession = parse(answer, "agent session")?;
    if existing.is_none() {
        store.save_profile(&target, &profile)?;
    }
    let tokens = Tokens {
        access_token: minted.token,
        refresh_token: Some(minted.refresh_token).filter(|token| !token.is_empty()),
        expires_at: auth::now_secs() + u64::try_from(minted.access_expires_in_secs).unwrap_or(0),
    };
    auth::replace(&store, &target, Some(&tokens))?;
    let text = format!("profile `{target}` now holds a session of agent {agent}{}", if existing.is_none() { " (profile created)" } else { "" });
    emit(ctx, out, &text, &json!({ "profile": target, "agent": minted.user_id, "profile_created": existing.is_none() }))
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod agent_tests;
