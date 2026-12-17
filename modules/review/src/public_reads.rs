use futures::{StreamExt, TryStreamExt};
use opsapi::Error;
use reviewapi::{
    MergeRequest, MergeRequestPage, MergeRequestView, Reviewer, TimelinePage, MAX_ID_BYTES, STATE_CLOSED, STATE_DRAFT,
    STATE_MERGED, STATE_OPEN, MAX_REVIEWERS, TIMELINE_REVIEWERS,
};

use crate::checks::{
    check_lore_id, check_text, check_timeline_limit, decode_cursor, is_uuid_text, merge_request_id, page,
    resolve_limit, NO_REPOSITORY,
};
use crate::internal;
use crate::rules::{approvals_at_head, merge_blockers, UNKNOWN_USER};
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::ListFilter;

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
        let (items, next_cursor) = page(rows, limit);
        Ok(MergeRequestPage { items, next_cursor, counts })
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
        let (reviewers, rules, rows, (override_head, override_by, override_reason)) = futures::try_join!(
            self.store.reviewers(&id),
            self.store.rules(&merge_request.repository),
            self.store.comments(&id, after.as_ref(), limit + 1),
            self.store.override_of(&id),
        )
        .map_err(internal)?;
        let counting = self.counting_reviewers(&merge_request.repository, &reviewers).await?;
        let approvals = approvals_at_head(&counting);
        let merge_blockers = merge_blockers(&merge_request, &counting, &rules, &override_head);
        let (comments, next_cursor) = page(rows, limit);
        Ok(MergeRequestView {
            merge_request,
            reviewers,
            approvals,
            comments,
            next_cursor,
            merge_allowed: merge_blockers.is_empty(),
            merge_blockers,
            override_head,
            override_reason,
            override_by,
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
        let rows = self.store.list_timeline(&id, after.as_ref(), limit + 1).await.map_err(internal)?;
        let (items, next_cursor) = page(rows, limit);
        Ok(TimelinePage { items, next_cursor })
    }

    /// The rows of `reviewers` whose user may review on `repository` now: only their verdicts and
    /// rounds count toward the merge gate.
    async fn counting_reviewers(&self, repository: &str, reviewers: &[Reviewer]) -> Result<Vec<Reviewer>, Error> {
        let checks: Vec<_> = reviewers.iter().map(|reviewer| self.may_review(&reviewer.user_id, repository)).collect();
        let may_review: Vec<bool> = futures::stream::iter(checks).buffered(MAX_REVIEWERS).try_collect().await?;
        Ok(reviewers.iter().zip(may_review).filter(|(_, may)| *may).map(|(reviewer, _)| reviewer.clone()).collect())
    }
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

impl WithoutUserIds for MergeRequestPage {
    fn without_user_ids(mut self) -> Self {
        self.items = self.items.into_iter().map(WithoutUserIds::without_user_ids).collect();
        self
    }
}

impl WithoutUserIds for MergeRequestView {
    fn without_user_ids(mut self) -> Self {
        self.merge_request = self.merge_request.without_user_ids();
        self.reviewers.iter_mut().for_each(|reviewer| reviewer.user_id.clear());
        self.comments.iter_mut().for_each(|comment| comment.author_id.clear());
        self.override_by.clear();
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
