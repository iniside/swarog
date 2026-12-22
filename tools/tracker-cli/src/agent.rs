//! `tracker agent create|list|session|disable|enable|delete`: the caller's agent accounts,
//! through the `accounts.*Agent` ops. accounts refuses an agent caller itself.
//!
//! `agent session <agent> --profile <p>` writes the minted session into profile `<p>`, never the
//! caller's: there `--profile` names the target, and the caller is `--from`, else
//! `TRACKER_PROFILE`, else the default profile. A target that already holds tokens is refused
//! unless `--replace`. `--lore-client <client-id>` also mints the agent a session for that client
//! into the profile's Lore token slot and records the client id as the profile's `lore_client_id`.

use std::collections::BTreeMap;
use std::io::Write;

use serde::Deserialize;
use serde_json::json;

use crate::args::{self, Args};
use crate::auth::{self, Slot, Tokens};
use crate::config::{self, Profile};
use crate::http::{parse, Session};
use crate::output;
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

impl AgentSession {
    fn tokens(self) -> Tokens {
        Tokens {
            access_token: self.token,
            refresh_token: Some(self.refresh_token).filter(|token| !token.is_empty()),
            expires_at: auth::now_secs() + u64::try_from(self.access_expires_in_secs).unwrap_or(0),
        }
    }
}

fn line(agent: &Agent) -> String {
    let state = match (agent.suspended, agent.suspended_by) {
        (_, SuspendedBy::Operator) => "  (suspended by an operator)",
        (_, SuspendedBy::Parent) => "  (disabled)",
        (true, SuspendedBy::None) => "  (suspended)",
        (false, SuspendedBy::None) => "",
    };
    format!(
        "{}  {}  {}{state}",
        agent.id,
        output::line(&agent.handle),
        output::line(&agent.display_name)
    )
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
    let answer = session.call(
        route("accounts.createAgent"),
        &[],
        Some(&json!({ "displayName": name })),
    )?;
    let agent: Agent = parse(answer.clone(), "agent")?;
    emit(
        ctx,
        out,
        &format!("agent {} created: {}", output::line(&agent.handle), agent.id),
        &answer,
    )
}

pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let answer = session.call(route("accounts.listAgents"), &[], None)?;
    let agents: Vec<Agent> = parse(answer.clone(), "agent list")?;
    let text = if agents.is_empty() {
        "no agents: run `tracker agent create <role>`".to_string()
    } else {
        agents.iter().map(line).collect::<Vec<_>>().join("\n")
    };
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
    args.only(&["from", "client-id", "lore-client", "replace"])?;
    let agent = args::one_word(rest, "an agent id or handle")?;
    let target = args.require("profile")?.to_string();
    config::valid_name(&target)?;
    let lore_client = args.value("lore-client")?.map(str::to_string);
    if lore_client.as_deref() == Some("") {
        return Err(Fail::usage("`--lore-client` needs a client id"));
    }
    let caller_ctx = Ctx {
        env: ctx.env,
        json: ctx.json,
        profile: args.value("from")?.map(str::to_string),
        session: ctx.session.clone(),
        config_dir: ctx.config_dir.clone(),
    };
    let session = Session::open(&caller_ctx)?;
    if session.name() == target {
        return Err(Fail::usage(format!(
            "`--profile {target}` is the calling profile: the agent's session goes into another profile (pick the caller with `--from`)"
        )));
    }
    let store = ctx.store()?;
    let existing = store.profile(&target)?;
    let mut profile = match &existing {
        Some(profile) => {
            if args.value("client-id")?.is_some_and(|id| id != profile.client_id) {
                return Err(Fail::usage(format!(
                    "profile `{target}` exists with client id `{}`",
                    profile.client_id
                )));
            }
            if lore_client
                .as_ref()
                .is_some_and(|id| !profile.lore_client_id.is_empty() && *id != profile.lore_client_id)
            {
                return Err(Fail::usage(format!(
                    "profile `{target}` exists with Lore client id `{}`",
                    profile.lore_client_id
                )));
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
            client_id: args
                .value("client-id")?
                .unwrap_or(&session.profile().client_id)
                .to_string(),
            project: session.profile().project.clone(),
            projects: BTreeMap::new(),
            on_behalf_of: None,
            lore_client_id: String::new(),
            api_key_inherited: true,
        },
    };
    // Re-minting over a live session needs `--replace`; the old refresh family is left to expire.
    let held = |slot| auth::load(&store, &target, slot).map(|tokens| tokens.is_some());
    if existing.is_some() && !args.has("replace") && (held(Slot::Main)? || held(Slot::Lore)?) {
        return Err(Fail::failed(format!(
            "profile `{target}` already holds a session: pass `--replace` to replace it, or pick another `--profile`"
        )));
    }
    let id = agent_id(&session, agent)?;
    let answer = session.call(
        route("accounts.issueAgentSession"),
        &[],
        Some(&json!({ "agentId": id, "clientId": profile.client_id })),
    )?;
    let minted: AgentSession = parse(answer, "agent session")?;
    // Both sessions are minted before anything is written, so a refused Lore mint leaves the profile as it was.
    let lore = match &lore_client {
        Some(client) => {
            let answer = session.call(
                route("accounts.issueAgentSession"),
                &[],
                Some(&json!({ "agentId": id, "clientId": client })),
            )?;
            let minted: AgentSession = parse(answer, "agent Lore session")?;
            profile.lore_client_id = client.clone();
            Some(minted.tokens())
        }
        None => {
            // A re-mint without a Lore client drops the previous agent's Lore session.
            profile.lore_client_id = String::new();
            None
        }
    };
    if existing.as_ref() != Some(&profile) {
        store.save_profile(&target, &profile)?;
    }
    let user_id = minted.user_id.clone();
    auth::replace_all(
        &store,
        &target,
        &[(Slot::Main, Some(&minted.tokens())), (Slot::Lore, lore.as_ref())],
    )?;
    let text = format!(
        "profile `{target}` now holds a session{} of agent {agent}{}",
        if lore.is_some() { " and a Lore session" } else { "" },
        if existing.is_none() { " (profile created)" } else { "" }
    );
    let mut shown = json!({ "profile": target, "agent": user_id, "profile_created": existing.is_none() });
    if let Some(client) = &lore_client {
        shown["lore_client_id"] = json!(client);
    }
    emit(ctx, out, &text, &shown)
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod agent_tests;
