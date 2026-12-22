//! A review of a merge request: a reviewer's verdict or none, a body, and the drafts sent with it.

use std::collections::HashSet;
use std::time::Duration;

use opsapi::Error;
use reviewapi::{
    DraftComment, Reviewer, MAX_BODY_BYTES, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED, TIMELINE_REVIEWED,
    VERDICT_APPROVE, VERDICT_COMMENT, VERDICT_REQUEST_CHANGES,
};
use sqlx::PgConnection;

use crate::checks::{
    check_provenance, check_revision, check_text, draft_ids as draft_ids_of, merge_request_id as merge_request_id_of,
    DRAFTS_MOVED, HEAD_MOVED, MENTIONS_UNREAD, NOTHING_TO_SEND, NOT_REVIEWER,
};
use crate::internal;
use crate::publish::{Announced, Provenance};
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store::{NewComment, ReviewerVerdict};
use crate::webhook_source;

/// How long looking up the mentions of one review may take together.
const MENTIONS_BUDGET: Duration = Duration::from_secs(8);

/// What a review recorded before its comments. `draft` and `reviewer_ids` are the merge request's; both are empty
/// for a verdict sent without drafts, whose event names no reviewers.
struct Recorded {
    review_id: String,
    reviewer: Reviewer,
    draft: i64,
    reviewer_ids: Vec<String>,
}

impl Service {
    /// `User::review`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_verdict(
        &self,
        caller: String,
        merge_request_id: String,
        verdict: String,
        body: String,
        head: String,
        model: String,
        agent_type: String,
        draft_ids: Vec<String>,
    ) -> Result<Reviewer, Error> {
        let id = merge_request_id_of(&merge_request_id)?;
        let state = match verdict.as_str() {
            VERDICT_APPROVE => Some(REVIEWER_APPROVED),
            VERDICT_REQUEST_CHANGES => Some(REVIEWER_CHANGES_REQUESTED),
            VERDICT_COMMENT => None,
            _ => return Err(Error::invalid("verdict must be approve, request_changes or comment")),
        };
        check_text("body", &body, MAX_BODY_BYTES, false)?;
        check_provenance(&model, &agent_type)?;
        if !head.is_empty() {
            check_revision(&head)?;
        }
        let draft_ids = draft_ids_of(&draft_ids)?;
        if state.is_none() && body.is_empty() && draft_ids.is_empty() {
            return Err(Error::invalid(NOTHING_TO_SEND));
        }
        let merge_request = self.readable(Reader::User(&caller), &id).await?;
        if state.is_some() {
            if merge_request.author_id.eq_ignore_ascii_case(&caller) {
                return Err(Error::invalid("the author cannot review their own merge request"));
            }
            if !self.may_review(&caller, &merge_request.repository).await? {
                return Err(Error::forbidden(NOT_REVIEWER));
            }
        }
        let drafts = self.named_drafts(&id, &caller, &draft_ids).await?;
        let actor_handle = self.handle_of(&caller).await?;
        let texts: Vec<&str> = std::iter::once(body.as_str())
            .chain(drafts.iter().map(|d| d.body.as_str()))
            .collect();
        let mut mentions = self
            .review_mentions(&caller, &merge_request.repository, &texts, MENTIONS_BUDGET)
            .await?;
        let mut seen = HashSet::new();
        let mentioned_ids: Vec<String> = mentions
            .iter()
            .flatten()
            .filter(|id| seen.insert(id.to_ascii_lowercase()))
            .cloned()
            .collect();
        let draft_mentions = mentions.split_off(1);

        let provenance = Provenance {
            model: &model,
            agent_type: &agent_type,
        };
        let new = NewComment {
            merge_request_id: &id,
            author_id: &caller,
            author_handle: &actor_handle,
            body: &body,
            file: "",
            line: 0,
            side: "",
            revision: "",
            thread_root: None,
        };
        let mut tx = self.begin_write(&merge_request, Some(&caller), &[]).await?;
        let recorded = match state {
            Some(state) => {
                let entry = ReviewerVerdict {
                    merge_request_id: &id,
                    user_id: &caller,
                    handle: &actor_handle,
                    state,
                    head: &head,
                    verdict_comment: &body,
                };
                self.record_state(&mut tx, &entry, &verdict, provenance, !drafts.is_empty())
                    .await?
            }
            None => self.record_nothing(&mut tx, &id, &head, &caller, &actor_handle).await?,
        };
        let comment_id = if body.is_empty() {
            String::new()
        } else {
            self.write_comment(&mut tx, &new, provenance).await?.id
        };
        if !drafts.is_empty() {
            let taken = self
                .store
                .take_drafts_tx(&mut tx, &id, &caller, &draft_ids)
                .await
                .map_err(internal)?;
            // An edit since the read would send mentions nobody resolved.
            if taken != drafts {
                return Err(Error::conflict(DRAFTS_MOVED));
            }
        }
        for (draft, mentioned_ids) in drafts.iter().zip(draft_mentions) {
            let new = NewComment {
                body: &draft.body,
                file: &draft.file,
                line: draft.line,
                side: &draft.side,
                revision: &draft.revision,
                thread_root: Some(draft.thread_root.as_str()).filter(|root| !root.is_empty()),
                ..new
            };
            let announced = Announced {
                merge_request: &merge_request,
                draft: recorded.draft,
                reviewer_ids: &recorded.reviewer_ids,
                mentioned_ids,
                review_id: &recorded.review_id,
            };
            self.publish_comment(&mut tx, &new, provenance, announced).await?;
        }
        let event = reviewevents::Reviewed {
            merge_request_id: id,
            repository: merge_request.repository,
            number: merge_request.number,
            title: merge_request.title,
            author_id: merge_request.author_id,
            actor_id: caller,
            actor_handle,
            verdict,
            body,
            comment_id,
            mentioned_ids,
            review_id: recorded.review_id,
            comment_count: drafts.len() as i64,
            reviewer_ids: if recorded.draft == 0 {
                recorded.reviewer_ids
            } else {
                Vec::new()
            },
        };
        webhook_source::emit(&self.bus, &mut tx, &reviewevents::REVIEWED, &event)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(recorded.reviewer)
    }

    /// The caller's drafts `draft_ids` names, oldest first; [`DRAFTS_MOVED`] unless each of them is there.
    async fn named_drafts(&self, id: &str, caller: &str, draft_ids: &[String]) -> Result<Vec<DraftComment>, Error> {
        if draft_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut drafts = self.store.drafts(id, caller).await.map_err(internal)?;
        drafts.retain(|draft| draft_ids.contains(&draft.id));
        if drafts.len() != draft_ids.len() {
            return Err(Error::conflict(DRAFTS_MOVED));
        }
        Ok(drafts)
    }

    /// [`Service::resolve_all_mentions`], Unavailable when it takes longer than `budget`.
    pub(crate) async fn review_mentions(
        &self,
        caller: &str,
        repository: &str,
        texts: &[&str],
        budget: Duration,
    ) -> Result<Vec<Vec<String>>, Error> {
        match tokio::time::timeout(budget, self.resolve_all_mentions(caller, repository, texts)).await {
            Ok(resolved) => resolved,
            Err(_) => {
                tracing::warn!(repository, "review: looking up the mentions of a review took too long");
                Err(Error::unavailable(MENTIONS_UNREAD))
            }
        }
    }

    /// Writes the verdict; the merge request's draft flag and reviewers are read only `with_drafts`.
    async fn record_state(
        &self,
        conn: &mut PgConnection,
        entry: &ReviewerVerdict<'_>,
        verdict: &str,
        provenance: Provenance<'_>,
        with_drafts: bool,
    ) -> Result<Recorded, Error> {
        let (id, caller) = (entry.merge_request_id, entry.user_id);
        // The timeline row and its provenance go first: the reviewer row read back joins them. A
        // moved head rolls both back with the transaction.
        let review_id = self
            .store
            .insert_timeline_tx(conn, id, TIMELINE_REVIEWED, Some(caller), entry.handle, verdict)
            .await
            .map_err(internal)?;
        self.store
            .insert_verdict_provenance_tx(conn, &review_id, provenance.model, provenance.agent_type)
            .await
            .map_err(internal)?;
        let reviewer = self
            .store
            .set_reviewer_state_tx(conn, entry)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(HEAD_MOVED))?;
        let (draft, reviewer_ids) = if with_drafts {
            self.store.draft_and_reviewer_ids_tx(conn, id).await.map_err(internal)?
        } else {
            Default::default()
        };
        Ok(Recorded {
            review_id,
            reviewer,
            draft,
            reviewer_ids,
        })
    }

    /// The verdict `comment` writes no row of its own: the stored reviewer is answered as it is, and a caller who
    /// is none with an empty state.
    async fn record_nothing(
        &self,
        conn: &mut PgConnection,
        id: &str,
        head: &str,
        caller: &str,
        handle: &str,
    ) -> Result<Recorded, Error> {
        let (draft, review_id) = self
            .store
            .verdictless_tx(conn, id, head)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(HEAD_MOVED))?;
        let reviewers = self.store.reviewers_tx(conn, id).await.map_err(internal)?;
        let reviewer_ids = reviewers.iter().map(|r| r.user_id.clone()).collect();
        let reviewer = reviewers
            .into_iter()
            .find(|r| r.user_id.eq_ignore_ascii_case(caller))
            .unwrap_or_else(|| Reviewer {
                user_id: caller.to_string(),
                handle: handle.to_string(),
                ..Reviewer::default()
            });
        Ok(Recorded {
            review_id,
            reviewer,
            draft,
            reviewer_ids,
        })
    }
}
