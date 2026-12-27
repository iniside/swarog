use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use opsapi::Error;
use reviewapi::{
    CodeOwnersGate, ListReviewState, MergeRequest, MergeRequestPage, MergeRequestView, RepositoryRules, Reviewer,
    RevisionStatus, TimelinePage, MAX_ID_BYTES, MAX_REVIEWERS, STATE_CLOSED, STATE_DRAFT, STATE_MERGED, STATE_OPEN,
    TIMELINE_REVIEWERS,
};
use tokio::time::Instant;

use crate::checks::{
    check_lore_id, check_text, check_timeline_limit, decode_cursor, is_uuid_text, merge_request_id, page,
    resolve_limit, NO_REPOSITORY,
};
use crate::internal;
use crate::owner_gate::{OwnersAnswer, Rights};
use crate::rules::{
    approvals_at_head, asks_who_else_reviews, lifted_by, merge_blockers, Lifts, MergeBlockers, UNKNOWN_USER,
};
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::ListFilter;
use crate::store_owner_reads::OwnersTouched;
use crate::store_path_owners::StoredOwners;
use crate::store_statuses::States;
use crate::suggestions::applicable;

/// How long `get` waits for the rights of the owners it names, and `get` and `list` for who else may review; what is not read by
/// then is answered as unread.
const RIGHTS_BUDGET: Duration = Duration::from_secs(3);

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

    /// [`MergeRequestPage::review_states`] of `items`: one read each of the reviewers, of the
    /// required checks' states and of the touched code owner rules for the page beside the rules of its repositories, then [`Service::gates`].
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
        let (mut reviewers, rules, states, touched) = futures::try_join!(
            async { self.store.reviewers_of(&ids).await.map_err(internal) },
            self.rules_of(items.iter().map(|item| item.repository.as_str())),
            async {
                self.store
                    .required_states(&self.store.pool, &heads)
                    .await
                    .map_err(internal)
            },
            async {
                self.store
                    .owners_touched(&self.store.pool, &ids)
                    .await
                    .map_err(internal)
            },
        )?;
        let reviewers: Vec<Vec<Reviewer>> = ids.iter().map(|id| reviewers.remove(id).unwrap_or_default()).collect();
        let gated: Vec<Gated<'_>> = items
            .iter()
            .zip(&reviewers)
            .zip(override_heads)
            .zip(&rules)
            .map(|(((merge_request, reviewers), override_head), (rules, owners))| Gated {
                merge_request,
                reviewers,
                override_head,
                rules,
                owners,
                touched: touched.get(&merge_request.id),
                states: states
                    .get(&(merge_request.repository.clone(), merge_request.source_head.clone()))
                    .map_or(&[], Vec::as_slice),
            })
            .collect();
        let gates = self.gates(&gated, false).await?;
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
        let ids = [id.clone()];
        let (
            reviewers,
            (rules, owners),
            touched,
            rows,
            (override_head, override_by, override_reason),
            statuses,
            merges,
        ) = futures::try_join!(
            self.store.reviewers(&id),
            self.store.rules_and_owners(&merge_request.repository),
            self.store.owners_touched(&self.store.pool, &ids),
            self.store.comments(&id, after.as_ref(), limit + 1),
            self.store.override_of(&id),
            self.store
                .statuses(&merge_request.repository, &merge_request.source_head),
            self.store.merge_standing(&merge_request),
        )
        .map_err(internal)?;
        let states: States = statuses
            .iter()
            .map(|status| (status.context.clone(), status.state.clone()))
            .collect();
        let Gate {
            approvals,
            blockers,
            code_owners,
        } = {
            let gated = Gated {
                merge_request: &merge_request,
                reviewers: &reviewers,
                override_head: &override_head,
                rules: &rules,
                owners: &owners,
                touched: touched.get(&id),
                states: &states,
            };
            let name_owners = matches!(reader, Reader::User(_));
            self.gates(std::slice::from_ref(&gated), name_owners).await?.remove(0)
        };
        let (comments, next_cursor) = page(rows, limit);
        let applicable_suggestions = applicable(&merge_request, merges.running.is_some(), &comments);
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
            approvals_waived: blockers.approvals_waived,
            code_owners,
            running_merge: merges.running,
            last_refusal: merges.refusal,
            merged_kind: merges.merged_kind,
            applicable_suggestions,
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

    /// The rules and code owners of each of `repositories`, in order: one read per distinct repository, [`MAX_REVIEWERS`] at a
    /// time.
    async fn rules_of<'a>(
        &self,
        repositories: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<(RepositoryRules, StoredOwners)>, Error> {
        let repositories: Vec<&str> = repositories.collect();
        let distinct: BTreeSet<&str> = repositories.iter().copied().collect();
        let reads: Vec<_> = distinct
            .iter()
            .map(|&repository| self.store.rules_and_owners(repository))
            .collect();
        let rules: Vec<(RepositoryRules, StoredOwners)> = futures::stream::iter(reads)
            .buffered(MAX_REVIEWERS)
            .try_collect()
            .await
            .map_err(internal)?;
        let rules: HashMap<&str, (RepositoryRules, StoredOwners)> = distinct.into_iter().zip(rules).collect();
        Ok(repositories
            .iter()
            .map(|repository| rules[repository].clone())
            .collect())
    }

    /// The merge gate of each of `merge_requests`, in order, the one both `get` and `list` answer, each under
    /// its own repository's rules (the callers read them beside their own reads). Only the reviewers who may review on the repository now count:
    /// `may_review` is asked once per (reviewer, repository), [`MAX_REVIEWERS`] at a time. With
    /// `name_owners` the answer names the code owners, and the rights of those an unmet rule waits for are read too.
    async fn gates(&self, merge_requests: &[Gated<'_>], name_owners: bool) -> Result<Vec<Gate>, Error> {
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
        let counting: Vec<Vec<Reviewer>> = merge_requests
            .iter()
            .map(|m| {
                let repository = m.merge_request.repository.as_str();
                let counts = |r: &&Reviewer| may_review[&(r.user_id.as_str(), repository)];
                m.reviewers.iter().filter(counts).cloned().collect()
            })
            .collect();
        let alone = self.authors_alone(merge_requests, &counting).await;
        let mut gates = Vec::with_capacity(merge_requests.len());
        for (m, counting) in merge_requests.iter().zip(counting) {
            let repository = m.merge_request.repository.as_str();
            let counts = |r: &Reviewer| may_review[&(r.user_id.as_str(), repository)];
            let owners = OwnersAnswer::of(m.merge_request, m.owners, m.touched, &counting);
            let lifted = lifted_by(m.merge_request, &counting, m.rules, m.override_head);
            let mut rights = Rights::new();
            if name_owners && lifted.is_empty() {
                let mut unasked = Vec::new();
                for owner in owners.unmet().flat_map(|rule| &rule.owners) {
                    match m
                        .reviewers
                        .iter()
                        .find(|r| r.user_id.eq_ignore_ascii_case(&owner.user_id))
                    {
                        Some(reviewer) => {
                            rights.insert(owner.user_id.clone(), Some(counts(reviewer)));
                        }
                        None => unasked.push(owner.user_id.as_str()),
                    }
                }
                rights.extend(self.rights_of(repository, unasked.into_iter(), RIGHTS_BUDGET).await);
            }
            let blockers = merge_blockers(
                m.merge_request,
                &counting,
                m.rules,
                Lifts {
                    override_head: m.override_head,
                    nobody_else: alone.contains(&(repository, m.merge_request.author_id.as_str())),
                },
                m.states,
                &owners,
                name_owners.then_some(&rights),
            );
            gates.push(Gate {
                approvals: approvals_at_head(&counting),
                code_owners: owners.view(
                    m.merge_request,
                    (m.reviewers, &counting),
                    &rights,
                    (blockers.owners, lifted),
                ),
                blockers,
            });
        }
        Ok(gates)
    }

    /// The (repository, author) pairs of `merge_requests` where nobody but the author may review, asked once each
    /// and only where the gate depends on it, [`MAX_REVIEWERS`] at a time; `counting` holds the reviewers that count.
    async fn authors_alone<'a>(
        &self,
        merge_requests: &[Gated<'a>],
        counting: &[Vec<Reviewer>],
    ) -> BTreeSet<(&'a str, &'a str)> {
        let until = Instant::now() + RIGHTS_BUDGET;
        let asked: BTreeSet<(&str, &str)> = merge_requests
            .iter()
            .zip(counting)
            .filter(|(m, counting)| asks_who_else_reviews(m.merge_request, counting, m.rules, m.override_head))
            .map(|(m, _)| (m.merge_request.repository.as_str(), m.merge_request.author_id.as_str()))
            .collect();
        let answers: Vec<_> = asked
            .iter()
            .map(|(repository, author)| self.nobody_else_reviews(repository, author, until))
            .collect();
        let answers: Vec<bool> = futures::stream::iter(answers).buffered(MAX_REVIEWERS).collect().await;
        asked
            .into_iter()
            .zip(answers)
            .filter_map(|(pair, alone)| alone.then_some(pair))
            .collect()
    }
}

/// A merge request with its reviewers, its override head, its repository's rules and code owners, what is stored of
/// the rules it touches and the states at least of the required checks at its source head, as [`Service::gates`] takes it.
struct Gated<'a> {
    merge_request: &'a MergeRequest,
    reviewers: &'a [Reviewer],
    override_head: &'a str,
    rules: &'a RepositoryRules,
    owners: &'a StoredOwners,
    touched: Option<&'a OwnersTouched>,
    states: &'a [(String, String)],
}

/// The approvals that count at the current head, why the merge is not allowed and what the code owners have to do.
struct Gate {
    approvals: i64,
    blockers: MergeBlockers,
    code_owners: CodeOwnersGate,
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

/// The touched rules go too: a rule names its owners and a changed path. So do the merges asked for and the
/// suggestions to apply, which are about who may write.
impl WithoutUserIds for MergeRequestView {
    fn without_user_ids(mut self) -> Self {
        self.code_owners.rules.clear();
        self.running_merge = None;
        self.last_refusal = None;
        self.applicable_suggestions.clear();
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
