//! The actor labels an activity feed shows: one pure rule over accounts' two answers for a page,
//! shared by every module with a feed so they label the same actor the same way.

use std::collections::{BTreeSet, HashMap};

use crate::AgentParent;

/// The prefix of a service client actor, which accounts' user lookups never name.
pub const CLIENT_ACTOR_PREFIX: &str = "client:";

/// What accounts says an actor is; each feed's contract names its own wire string for each kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorKind {
    /// A user accounts names as an agent, shown with its owner.
    Agent,
    /// A user that is not an agent; set only when both lookups answered.
    Person,
    /// No actor, a service client, no longer a user, or a lookup failed.
    Unknown,
}

/// How a feed shows one actor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorLabel {
    pub kind: ActorKind,
    /// The handle accounts answered, whatever the kind.
    pub handle: Option<String>,
    /// The owner's handle; `None` unless `kind` is [`ActorKind::Agent`].
    pub agent_of_handle: Option<String>,
}

fn is_user(actor: &str) -> bool {
    !actor.starts_with(CLIENT_ACTOR_PREFIX)
}

/// The ids among `actors` that [`Agents::parents_of`](crate::Agents::parents_of) is asked about:
/// sorted, without repeats or service clients.
pub fn user_actors<'a>(actors: impl IntoIterator<Item = Option<&'a str>>) -> Vec<String> {
    actors
        .into_iter()
        .flatten()
        .filter(|a| is_user(a))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// The ids [`Directory::users_by_id`](crate::Directory::users_by_id) is asked about: `users`
/// (from [`user_actors`]) and the parents `parents` names, sorted, without repeats.
pub fn handle_ids(users: &[String], parents: Option<&[AgentParent]>) -> Vec<String> {
    let parents = parents.unwrap_or_default().iter().map(|p| p.parent_id.as_str());
    users
        .iter()
        .map(String::as_str)
        .chain(parents)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// One label per entry of `actors`, in order. `parents` is the
/// [`Agents::parents_of`](crate::Agents::parents_of) answer and `handles` the user id to handle
/// map of [`Directory::users_by_id`](crate::Directory::users_by_id), each `None` when that lookup
/// failed. An actor is a person or an agent only when both answered and accounts still names it.
pub fn actor_labels(
    actors: &[Option<&str>],
    parents: Option<&[AgentParent]>,
    handles: Option<&HashMap<String, String>>,
) -> Vec<ActorLabel> {
    let parents: Option<HashMap<&str, &str>> = parents.map(|found| {
        found
            .iter()
            .map(|p| (p.agent_id.as_str(), p.parent_id.as_str()))
            .collect()
    });
    actors
        .iter()
        .map(|actor| label(*actor, parents.as_ref(), handles))
        .collect()
}

fn label(
    actor: Option<&str>,
    parents: Option<&HashMap<&str, &str>>,
    handles: Option<&HashMap<String, String>>,
) -> ActorLabel {
    let unknown = |handle| ActorLabel {
        kind: ActorKind::Unknown,
        handle,
        agent_of_handle: None,
    };
    let Some(actor) = actor.filter(|a| is_user(a)) else {
        return unknown(None);
    };
    let handle = handles.and_then(|h| h.get(actor).cloned());
    let (Some(parents), Some(handles), Some(_)) = (parents, handles, &handle) else {
        return unknown(handle);
    };
    match parents.get(actor) {
        Some(parent) => ActorLabel {
            kind: ActorKind::Agent,
            handle,
            agent_of_handle: handles.get(*parent).cloned(),
        },
        None => ActorLabel {
            kind: ActorKind::Person,
            handle,
            agent_of_handle: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parent(agent: &str, parent: &str) -> AgentParent {
        AgentParent {
            agent_id: agent.to_string(),
            parent_id: parent.to_string(),
        }
    }

    fn handles(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(id, h)| (id.to_string(), h.to_string())).collect()
    }

    fn one(
        actor: Option<&str>,
        parents: Option<&[AgentParent]>,
        handles: Option<&HashMap<String, String>>,
    ) -> ActorLabel {
        actor_labels(&[actor], parents, handles).remove(0)
    }

    fn labelled(kind: ActorKind, handle: Option<&str>, owner: Option<&str>) -> ActorLabel {
        ActorLabel {
            kind,
            handle: handle.map(str::to_string),
            agent_of_handle: owner.map(str::to_string),
        }
    }

    #[test]
    fn client_prefix() {
        assert_eq!(CLIENT_ACTOR_PREFIX, "client:");
    }

    #[test]
    fn agent_names_its_owner() {
        let parents = [parent("bot", "owner")];
        let known = handles(&[("bot", "Bot#0001"), ("owner", "Owner#0002")]);
        assert_eq!(
            one(Some("bot"), Some(&parents), Some(&known)),
            labelled(ActorKind::Agent, Some("Bot#0001"), Some("Owner#0002"))
        );
    }

    #[test]
    fn agent_whose_owner_is_gone_has_no_owner_handle() {
        let parents = [parent("bot", "owner")];
        let known = handles(&[("bot", "Bot#0001")]);
        assert_eq!(
            one(Some("bot"), Some(&parents), Some(&known)),
            labelled(ActorKind::Agent, Some("Bot#0001"), None)
        );
    }

    #[test]
    fn person_is_a_user_with_no_parent() {
        let known = handles(&[("ann", "Ann#0001")]);
        assert_eq!(
            one(Some("ann"), Some(&[]), Some(&known)),
            labelled(ActorKind::Person, Some("Ann#0001"), None)
        );
    }

    #[test]
    fn deleted_user_is_unknown() {
        assert_eq!(
            one(Some("gone"), Some(&[]), Some(&handles(&[]))),
            labelled(ActorKind::Unknown, None, None)
        );
    }

    #[test]
    fn client_and_missing_actor_are_unknown() {
        let known = handles(&[("client:ci", "Ci#0001")]);
        assert_eq!(
            one(Some("client:ci"), Some(&[]), Some(&known)),
            labelled(ActorKind::Unknown, None, None)
        );
        assert_eq!(
            one(None, Some(&[]), Some(&known)),
            labelled(ActorKind::Unknown, None, None)
        );
    }

    #[test]
    fn parents_lookup_down_keeps_the_handle_but_no_kind() {
        let known = handles(&[("bot", "Bot#0001"), ("owner", "Owner#0002")]);
        assert_eq!(
            one(Some("bot"), None, Some(&known)),
            labelled(ActorKind::Unknown, Some("Bot#0001"), None)
        );
    }

    #[test]
    fn users_lookup_down_is_unknown() {
        let parents = [parent("bot", "owner")];
        assert_eq!(
            one(Some("bot"), Some(&parents), None),
            labelled(ActorKind::Unknown, None, None)
        );
        assert_eq!(
            one(Some("ann"), Some(&[]), None),
            labelled(ActorKind::Unknown, None, None)
        );
    }

    #[test]
    fn one_label_per_actor_in_order() {
        let known = handles(&[("ann", "Ann#0001")]);
        let kinds: Vec<_> = actor_labels(&[Some("ann"), None, Some("ann")], Some(&[]), Some(&known))
            .iter()
            .map(|l| l.kind)
            .collect();
        assert_eq!(kinds, [ActorKind::Person, ActorKind::Unknown, ActorKind::Person]);
    }

    #[test]
    fn lookup_ids_skip_clients_and_repeats_and_add_parents() {
        let users = user_actors([Some("b"), Some("client:ci"), None, Some("a"), Some("b")]);
        assert_eq!(users, ["a", "b"]);
        assert_eq!(
            handle_ids(&users, Some(&[parent("b", "p"), parent("a", "b")])),
            ["a", "b", "p"]
        );
        assert_eq!(handle_ids(&users, None), ["a", "b"]);
    }
}
