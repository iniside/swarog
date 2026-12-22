use std::collections::{BTreeSet, HashMap};

use futures::{StreamExt, TryStreamExt};
use opsapi::Error;
use reviewapi::{
    ListReviewState, MergeRequest, MergeRequestPage, MergeRequestView, RepositoryRules, Reviewer, RevisionStatus,
    TimelinePage, MAX_ID_BYTES, MAX_REVIEWERS, STATE_CLOSED, STATE_DRAFT, STATE_MERGED, STATE_OPEN, TIMELINE_REVIEWERS,
};

use crate::checks::{
    check_lore_id, check_text, check_timeline_limit, decode_cursor, is_uuid_text, merge_request_id, page,
    resolve_limit, NO_REPOSITORY,
};
use crate::internal;
use crate::rules::{approvals_at_head, merge_blockers, MergeBlockers, UNKNOWN_USER};
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::ListFilter;
use crate::store_statuses::States;

impl Service {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn list_as(
        &self,
        reader: Reader<'_>,
        repository: String,
        state: String,
        author_id: String,
        reviewer_id: String,
        cursor: String,
        limit: i64,
        with_review_state: bool,
    ) -> Result<MergeRequestPage, Error> {
        if !repository.is_empty() {
            check_lore_id("repository", &repository)?;
        }
        let state = match state.as_str() {
            "" => None,
            STATE_OPEN | STATE_DRAFT | STATE_CLOSED | STATE_MERGED => Some(state.as_str()),
            _ => return Err(Error::invalid("state must be open, draft, closed, merged or empty")),
        };
        check_text("author_id", &author_id, MAX_ID_BYTES, false)?;
        check_text("reviewer_id", &reviewer_id, MAX_ID_BYTES, false)?;
        let before = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let repositories = if !repository.is_empty() {
            if !self.reader_may_read(reader, &repository).await? {
                return Err(Error::not_found(NO_REPOSITORY));
            }
            Some(vec![repository])
        } else {
            let Reader::User(caller) = reader else {
                return Err(Error::invalid("repository is required"));
            };
            match self.readable_repositories(caller).await? {
                Some(readable) if readable.is_empty() => return Ok(MergeRequestPage::default()),
                readable => readable,
            }
        };
        let filter = ListFilter {
            repositories: repositories.as_deref(),
            author_id: Some(author_id.as_str()).filter(|id| !id.is_empty()),
            reviewer_id: Some(reviewer_id.as_str()).filter(|id| !id.is_empty()),
        };
        let (rows, counts) = futures::try_join!(
            self.store.list(&filter, state, before.as_ref(), limit + 1),
            self.store.counts(&filter),
        )
        .map_err(internal)?;
        let (rows, next_cursor) = page(rows, limit);
        let (items, override_heads): (Vec<MergeRequest>, Vec<String>) = rows.into_iter().unzip();
        let review_states = if with_review_state {
            self.list_review_states(&items, &override_heads).await?
        } else {
            Vec::new()
        };
        Ok(MergeRequestPage {
            items,
            next_cursor,
            counts,
            review_states,
        })
    }

    /// [`MergeRequestPage::review_states`] of `items`: one reviewer read and one read of the required
    /// checks' states for the page beside the rules of its repositories, then [`Service::gates`].
    async fn list_review_states(
        &self,
        items: &[MergeRequest],
        override_heads: &[String],
    ) -> Result<Vec<ListReviewState>, Error> {
        let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
        let heads: Vec<(&str, &str)> = items
            .iter()
            .map(|item| (item.repository.as_str(), item.source_head.as_str()))
            .collect();
        let (mut reviewers, rules, states) = futures::try_join!(
            async { self.store.reviewers_of(&ids).await.map_err(internal) },
            self.rules_of(items.iter().map(|item| item.repository.as_str())),
            async { self.store.required_states(&heads).await.map_err(internal) },
        )?;
        let reviewers: Vec<Vec<Reviewer>> = ids.iter().map(|id| reviewers.remove(id).unwrap_or_default()).collect();
        let gated: Vec<Gated<'_>> = items
            .iter()
            .zip(&reviewers)
            .zip(override_heads)
            .zip(&rules)
            .map(|(((merge_request, reviewers), override_head), rules)| Gated {
                merge_request,
                reviewers,
                override_head,
                rules,
                states: states
                    .get(&(merge_request.repository.clone(), merge_request.source_head.clone()))
                    .map_or(&[], Vec::as_slice),
            })
            .collect();
        let gates = self.gates(&gated).await?;
        Ok(items
            .iter()
            .zip(reviewers)
            .zip(gates)
            .map(|((item, reviewers), gate)| ListReviewState {
                merge_request_id: item.id.clone(),
                reviewers,
                approvals: gate.approvals,
                merge_allowed: gate.blockers.lines.is_empty(),
            })
            .collect())
    }

    pub(crate) async fn get_as(
        &self,
        reader: Reader<'_>,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestView, Error> {
        let id = self::merge_request_id(&merge_request_id)?;
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let merge_request = self.readable(reader, &id).await?;
        let (reviewers, rules, rows, (override_head, override_by, override_reason), statuses) = futures::try_join!(
            self.store.reviewers(&id),
            self.store.rules(&merge_request.repository),
            self.store.comments(&id, after.as_ref(), limit + 1),
            self.store.override_of(&id),
            self.store
                .statuses(&merge_request.repository, &merge_request.source_head),
        )
        .map_err(internal)?;
        let states: States = statuses
            .iter()
            .map(|status| (status.context.clone(), status.state.clone()))
            .collect();
        let Gate { approvals, blockers } = {
            let gated = Gated {
                merge_request: &merge_request,
                reviewers: &reviewers,
                override_head: &override_head,
                rules: &rules,
                states: &states,
            };
            self.gates(std::slice::from_ref(&gated)).await?.remove(0)
        };
        let (comments, next_cursor) = page(rows, limit);
        Ok(MergeRequestView {
            merge_request,
            reviewers,
            approvals,
            comments,
            next_cursor,
            merge_allowed: blockers.lines.is_empty(),
            merge_blockers: blockers.lines,
            override_head,
            override_reason,
            override_by,
            review_blocked: blockers.review,
            required_checks: rules.required_checks.contexts,
            statuses,
            approvals_required: blockers.approvals_required,
        })
    }

    pub(crate) async fn timeline_as(
        &self,
        reader: Reader<'_>,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<TimelinePage, Error> {
        let id = self::merge_request_id(&merge_request_id)?;
        let after = decode_cursor(&cursor)?;
        let limit = check_timeline_limit(limit)?;
        self.readable(reader, &id).await?;
        let rows = self
            .store
            .list_timeline(&id, after.as_ref(), limit + 1)
            .await
            .map_err(internal)?;
        let (items, next_cursor) = page(rows, limit);
        Ok(TimelinePage { items, next_cursor })
    }

    /// The rules of each of `repositories`, in order: one read per distinct repository, [`MAX_REVIEWERS`] at a
    /// time.
    async fn rules_of<'a>(&self, repositories: impl Iterator<Item = &'a str>) -> Result<Vec<RepositoryRules>, Error> {
        let repositories: Vec<&str> = repositories.collect();
        let distinct: BTreeSet<&str> = repositories.iter().copied().collect();
        let reads: Vec<_> = distinct
            .iter()
            .map(|&repository| self.store.rules(repository))
            .collect();
        let rules: Vec<RepositoryRules> = futures::stream::iter(reads)
            .buffered(MAX_REVIEWERS)
            .try_collect()
            .await
            .map_err(internal)?;
        let rules: HashMap<&str, RepositoryRules> = distinct.into_iter().zip(rules).collect();
        Ok(repositories
            .iter()
            .map(|repository| rules[repository].clone())
            .collect())
    }

    /// The merge gate of each of `merge_requests`, in order, the one both `get` and `list` answer, each under
    /// its own repository's rules (the callers read them beside their own reads). Only the reviewers who may review on the repository now count:
    /// `may_review` is asked once per (reviewer, repository), [`MAX_REVIEWERS`] at a time.
    async fn gates(&self, merge_requests: &[Gated<'_>]) -> Result<Vec<Gate>, Error> {
        let pairs: BTreeSet<(&str, &str)> = merge_requests
            .iter()
            .flat_map(|m| {
                m.reviewers
                    .iter()
                    .map(|r| (r.user_id.as_str(), m.merge_request.repository.as_str()))
            })
            .collect();
        let checks: Vec<_> = pairs
            .iter()
            .map(|(user, repository)| self.may_review(user, repository))
            .collect();
        let may_review: Vec<bool> = futures::stream::iter(checks)
            .buffered(MAX_REVIEWERS)
            .try_collect()
            .await?;
        let may_review: HashMap<(&str, &str), bool> = pairs.into_iter().zip(may_review).collect();
        Ok(merge_requests
            .iter()
            .map(|m| {
                let repository = m.merge_request.repository.as_str();
                let counting: Vec<Reviewer> = m
                    .reviewers
                    .iter()
                    .filter(|r| may_review[&(r.user_id.as_str(), repository)])
                    .cloned()
                    .collect();
                Gate {
                    approvals: approvals_at_head(&counting),
                    blockers: merge_blockers(m.merge_request, &counting, m.rules, m.override_head, m.states),
                }
            })
            .collect())
    }
}

/// A merge request with its reviewers, its override head, its repository's rules and the states at least of the
/// required checks at its source head, as [`Service::gates`] takes it.
struct Gated<'a> {
    merge_request: &'a MergeRequest,
    reviewers: &'a [Reviewer],
    override_head: &'a str,
    rules: &'a RepositoryRules,
    states: &'a [(String, String)],
}

/// The approvals that count at the current head and why the merge is not allowed.
struct Gate {
    approvals: i64,
    blockers: MergeBlockers,
}

/// Public answers carry no user id.
pub(crate) trait WithoutUserIds {
    fn without_user_ids(self) -> Self;
}

impl WithoutUserIds for MergeRequest {
    fn without_user_ids(mut self) -> Self {
        self.author_id.clear();
        self
    }
}

/// The review state goes too: its reviewers carry user ids, and a public list never answers one.
impl WithoutUserIds for MergeRequestPage {
    fn without_user_ids(mut self) -> Self {
        self.items = self.items.into_iter().map(WithoutUserIds::without_user_ids).collect();
        self.review_states.clear();
        self
    }
}

impl WithoutUserIds for MergeRequestView {
    fn without_user_ids(mut self) -> Self {
        self.merge_request = self.merge_request.without_user_ids();
        self.reviewers.iter_mut().for_each(|reviewer| reviewer.user_id.clear());
        self.comments.iter_mut().for_each(|comment| comment.author_id.clear());
        self.override_by.clear();
        self.statuses = self
            .statuses
            .into_iter()
            .map(WithoutUserIds::without_user_ids)
            .collect();
        self
    }
}

/// A description or an address can name an internal machine, so a public answer keeps neither.
impl WithoutUserIds for RevisionStatus {
    fn without_user_ids(mut self) -> Self {
        self.description.clear();
        self.url.clear();
        self.reporter_handle.clear();
        self
    }
}

impl WithoutUserIds for TimelinePage {
    fn without_user_ids(mut self) -> Self {
        for event in &mut self.items {
            event.actor_id.clear();
            if event.kind == TIMELINE_REVIEWERS {
                event.detail = reviewers_detail_without_ids(&event.detail);
            }
        }
        self
    }
}

/// A removed reviewer whose handle was cleared is stored as `-<user id>`.
fn reviewers_detail_without_ids(detail: &str) -> String {
    detail
        .split(',')
        .map(|token| {
            let label = token.trim_start_matches(['+', '-']);
            if is_uuid_text(label) {
                format!("{}{UNKNOWN_USER}", &token[..token.len() - label.len()])
            } else {
                token.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}
