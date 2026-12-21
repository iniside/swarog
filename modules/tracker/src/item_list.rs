//! The item list (`trackerapi::Items::list_items`): the query, the fields and the cursor's cap are
//! checked before any I/O, then the project is read (NotFound when unreadable), the cursor is held to
//! it, the handles, milestone titles and plan slugs the query names resolve, and one statement (`tracker.list_items`) reads the page.
//! A summary shows its users as [`item_of`] does, deleted users included.

use std::collections::HashMap;

use authzapi::Principal;
use opsapi::Error;
use trackerapi::{Item, ItemPage, ItemSummary};

use crate::document_store;

use crate::item_store::{self, ListFilter, ListPage, Listed};
use crate::items::item_of;
use crate::link_store::Scope;
use crate::milestone_store;
use crate::query::{self, check_cursor_cap, decode_list_cursor, encode_list_cursor, page_limit, Filters};
use crate::service::{internal, Projects, REGISTRATION_PENDING};

/// Plan slugs the refusal of an unknown `plan:` names at most.
const MAX_NAMED_PLANS: usize = 20;

/// The arguments of [`trackerapi::Items::list_items`] after the identity.
pub(crate) struct ListItems {
    pub(crate) project: String,
    pub(crate) query: String,
    pub(crate) fields: Vec<String>,
    pub(crate) cursor: String,
    pub(crate) limit: i64,
}

/// The `fields` of `item` but its plan, which an [`Item`] does not carry.
pub(crate) fn summary_of(item: Item, fields: &[&str]) -> ItemSummary {
    let has = |field: &str| fields.contains(&field);
    ItemSummary {
        id: has("id").then_some(item.id),
        title: has("title").then_some(item.title),
        body: has("body").then_some(item.body),
        item_type: has("item_type").then_some(item.item_type),
        priority: has("priority").then_some(item.priority),
        flags: has("flags").then_some(item.flags),
        area: has("area").then_some(item.area),
        state: has("state").then_some(item.state),
        decision_subject: has("decision_subject").then_some(item.decision_subject),
        owner: has("owner").then_some(item.owner),
        delegate: has("delegate").then_some(item.delegate),
        version: has("version").then_some(item.version),
        created_by: has("created_by").then_some(item.created_by),
        on_behalf_of: has("on_behalf_of").then_some(item.on_behalf_of),
        model: has("model").then_some(item.model),
        created_at: has("created_at").then_some(item.created_at),
        updated_at: has("updated_at").then_some(item.updated_at),
        claimed_by: has("claimed_by").then_some(item.claimed_by),
        claimed_for: has("claimed_for").then_some(item.claimed_for),
        claim_model: has("claim_model").then_some(item.claim_model),
        claim_expires_at: has("claim_expires_at").then_some(item.claim_expires_at),
        milestone: has("milestone").then(|| item.milestone.unwrap_or_default()),
        plan: None,
        key: item.key,
    }
}

fn named(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    }
}

impl Projects {
    /// The ids of `handles`, named for `field`; a handle no user has is Invalid naming it.
    pub(crate) async fn user_ids(&self, field: &str, handles: Vec<String>) -> Result<Vec<String>, Error> {
        let mut ids = Vec::with_capacity(handles.len());
        for handle in handles {
            match self.users.find_by_handle(handle.clone()).await? {
                Some(found) => ids.push(found.user_id),
                None => return Err(Error::invalid(format!("{field}: no user has the handle {handle}"))),
            }
        }
        Ok(ids)
    }

    /// `filters` with its handles as user ids, its milestones as titles of `project` and its plans checked to be slugs of
    /// its plan documents; a name that resolves to nothing is Invalid naming it.
    async fn resolved(&self, project: &str, filters: Filters) -> Result<Filters, Error> {
        let mut milestones = Vec::with_capacity(filters.milestones.len());
        if !filters.milestones.is_empty() {
            let known = milestone_store::titles(&self.pipe, project).await?;
            for wanted in &filters.milestones {
                match known.iter().find(|title| title.to_lowercase() == wanted.to_lowercase()) {
                    Some(title) => milestones.push(title.clone()),
                    None => {
                        return Err(Error::invalid(format!(
                            "milestone: no milestone titled {wanted}; the project's milestones: {}",
                            named(&known)
                        )))
                    }
                }
            }
        }
        if !filters.plans.is_empty() {
            let known = document_store::plan_slugs(&self.pipe, project).await?;
            if let Some(wanted) = filters.plans.iter().find(|slug| !known.contains(slug)) {
                return Err(Error::invalid(format!(
                    "plan: no plan with the slug {wanted}; the project's plans: {}",
                    named(&known[..known.len().min(MAX_NAMED_PLANS)])
                )));
            }
        }
        Ok(Filters {
            milestones,
            owners: self.user_ids("owner", filters.owners).await?,
            delegates: self.user_ids("delegate", filters.delegates).await?,
            claimed_for: self.user_ids("claimed_for", filters.claimed_for).await?,
            on_behalf_of: self.user_ids("on_behalf_of", filters.on_behalf_of).await?,
            ..filters
        })
    }

    /// One page of `list` as `caller` reads it; `None` is the anonymous caller.
    pub(crate) async fn item_list(&self, caller: Option<&Principal>, list: ListItems) -> Result<ItemPage, Error> {
        let parsed = query::parse(&list.query)?;
        let fields = query::selected(&list.fields)?;
        check_cursor_cap(&list.cursor)?;
        let limit = page_limit(list.limit)?;
        let (row, held) = self.visible_to(caller, &list.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let sort = parsed.sort.unwrap_or_default();
        let after = decode_list_cursor(&list.cursor, &row.id, sort)?;
        let (linked_keys, linked_ns): (Vec<String>, Vec<i64>) = parsed.linked.into_iter().unzip();
        let scope = if linked_keys.is_empty() {
            Scope::default()
        } else {
            self.read_scope_to(caller, &held, &row.id).await?
        };
        let filter = ListFilter {
            keep: self.resolved(&row.id, parsed.keep).await?,
            exclude: self.resolved(&row.id, parsed.exclude).await?,
            has: parsed.has,
            no: parsed.no,
            linked_keys,
            linked_ns,
            words: parsed.words.join(" "),
        };
        let page = ListPage {
            sort,
            after,
            limit: limit + 1,
            with_body: fields.contains(&"body"),
        };
        let mut rows = item_store::list(&self.pipe, &row, &filter, &scope, page)
            .await
            .map_err(internal)?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last()
                .map(|last| encode_list_cursor(&row.id, sort, last.at))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let users = [
            "owner",
            "delegate",
            "created_by",
            "on_behalf_of",
            "claimed_by",
            "claimed_for",
        ];
        let handles = if users.iter().any(|field| fields.contains(field)) {
            let mut ids: Vec<String> = rows
                .iter()
                .flat_map(|Listed { item, .. }| {
                    [
                        &item.owner,
                        &item.delegate,
                        &item.created_by,
                        &item.on_behalf_of,
                        &item.claimed_by,
                        &item.claimed_for,
                    ]
                })
                .flatten()
                .cloned()
                .collect();
            ids.sort();
            ids.dedup();
            self.handles(ids).await?
        } else {
            HashMap::new()
        };
        let items = rows
            .into_iter()
            .map(|listed| ItemSummary {
                plan: fields.contains(&"plan").then(|| listed.plan.unwrap_or_default()),
                ..summary_of(item_of(listed.item, &handles), &fields)
            })
            .collect();
        Ok(ItemPage { items, next })
    }
}
