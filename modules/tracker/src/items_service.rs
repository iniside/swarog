//! `trackerapi::Items` served by [`Projects`]: each op checks the identity and hands its arguments to its body in
//! the file of its topic.

#![allow(clippy::too_many_arguments)]

use async_trait::async_trait;
use opsapi::{Error, Identity};
use trackerapi::{
    Claim, Comment, CommentPage, CommitPage, CreateResult, Decision, DecisionPage, DocSection, DocStep, DocumentDetail,
    DocumentPage, DocumentStatusChange, DocumentSynced, Item, ItemDetail, ItemHistoryPage, ItemPage, Items, Link,
    LinkPage, LinkedItems, RevisionPage,
};

use crate::commits::CommitFilter;
use crate::decisions::{DocumentDecision, ListDecisions, RecordDecision};
use crate::dedupe_pairs::ResolvePair;
use crate::document_reads::ListDocuments;
use crate::document_status::SetDocumentStatus;
use crate::documents::SyncDocument;
use crate::item_list::ListItems;
use crate::item_writes::{SetFields, SetState};
use crate::items::CreateItem;
use crate::links::LinkWrite;
use crate::milestones::SetItemMilestone;
use crate::service::{user, Projects};

/// The answer of an F2 op (tracker-f2-milestones) not served yet; steps 3 to 7 (SWG-344 to SWG-349) replace
/// each placeholder body with the op.
pub(crate) fn f2_pending() -> Error {
    Error::unavailable("not served yet")
}

#[async_trait]
impl Items for Projects {
    async fn set_item_milestone(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        milestone: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error> {
        let set = SetItemMilestone {
            key,
            expected_version,
            milestone,
            on_behalf_of,
            model,
        };
        self.item_milestone_set(user(&identity)?, set).await
    }

    async fn duplicate_pairs(
        &self,
        identity: Identity,
        project: String,
        cursor: String,
        limit: i64,
    ) -> Result<trackerapi::DuplicatePairs, Error> {
        self.pairs_page(user(&identity)?, project, cursor, limit).await
    }

    async fn resolve_pair(
        &self,
        identity: Identity,
        project: String,
        pair: String,
        action: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::DuplicatePair, Error> {
        let resolve = ResolvePair {
            project,
            pair,
            action,
            on_behalf_of,
            model,
        };
        self.pair_resolve(user(&identity)?, resolve).await
    }

    // The placeholder body of the F2 merge op: step 7 (SWG-349) replaces it.

    async fn merge_items(
        &self,
        _identity: Identity,
        _from: String,
        _into: String,
        _expected_from_version: i64,
        _expected_into_version: i64,
        _on_behalf_of: String,
        _model: String,
    ) -> Result<trackerapi::Merged, Error> {
        Err(f2_pending())
    }

    async fn create_item(
        &self,
        identity: Identity,
        project: String,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        on_behalf_of: String,
        model: String,
        distinct_because: String,
        claim_token: String,
    ) -> Result<CreateResult, Error> {
        let new = CreateItem {
            project,
            title,
            body,
            item_type,
            priority,
            flags,
            area,
            owner,
            delegate,
            on_behalf_of,
            model,
            distinct_because,
            claim_token,
        };
        self.item_create(user(&identity)?, new).await
    }

    async fn get_item(&self, identity: Identity, key: String) -> Result<ItemDetail, Error> {
        self.item_get(Some(&user(&identity)?), key).await
    }

    async fn public_item(&self, key: String) -> Result<ItemDetail, Error> {
        self.item_get(None, key).await
    }

    async fn item_history(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<ItemHistoryPage, Error> {
        self.item_history_page(Some(&user(&identity)?), key, cursor, limit)
            .await
    }

    async fn public_item_history(&self, key: String, cursor: String, limit: i64) -> Result<ItemHistoryPage, Error> {
        self.item_history_page(None, key, cursor, limit).await
    }

    async fn item_comments(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommentPage, Error> {
        self.item_comments_page(Some(&user(&identity)?), key, cursor, limit)
            .await
    }

    async fn public_item_comments(&self, key: String, cursor: String, limit: i64) -> Result<CommentPage, Error> {
        self.item_comments_page(None, key, cursor, limit).await
    }

    async fn item_links(&self, identity: Identity, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error> {
        self.item_links_page(Some(&user(&identity)?), key, cursor, limit).await
    }

    async fn public_item_links(&self, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error> {
        self.item_links_page(None, key, cursor, limit).await
    }

    async fn items_linked_to(
        &self,
        identity: Identity,
        project: String,
        to_kind: String,
        to: String,
    ) -> Result<LinkedItems, Error> {
        self.linked_items(Some(&user(&identity)?), project, to_kind, to).await
    }

    async fn public_items_linked_to(&self, project: String, to_kind: String, to: String) -> Result<LinkedItems, Error> {
        self.linked_items(None, project, to_kind, to).await
    }

    async fn list_items(
        &self,
        identity: Identity,
        project: String,
        query: String,
        fields: Vec<String>,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error> {
        self.item_list(
            Some(&user(&identity)?),
            ListItems {
                project,
                query,
                fields,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn public_items(
        &self,
        project: String,
        query: String,
        fields: Vec<String>,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error> {
        self.item_list(
            None,
            ListItems {
                project,
                query,
                fields,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn comment(
        &self,
        identity: Identity,
        key: String,
        body: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Comment, Error> {
        self.item_comment(user(&identity)?, key, body, on_behalf_of, model)
            .await
    }

    async fn record_decision(
        &self,
        identity: Identity,
        key: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Decision, Error> {
        let write = RecordDecision {
            key,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        };
        self.item_record_decision(user(&identity)?, write).await
    }

    async fn document_decision(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Decision, Error> {
        let write = DocumentDecision {
            project,
            slug,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        };
        self.doc_record_decision(user(&identity)?, write).await
    }

    async fn set_document_status(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        from_status: String,
        status: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<DocumentStatusChange, Error> {
        let write = SetDocumentStatus {
            project,
            slug,
            from_status,
            status,
            on_behalf_of,
            model,
        };
        self.doc_set_status(user(&identity)?, write).await
    }

    async fn decisions(
        &self,
        identity: Identity,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error> {
        self.item_decisions(
            Some(&user(&identity)?),
            ListDecisions {
                project,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn public_decisions(
        &self,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error> {
        self.item_decisions(
            None,
            ListDecisions {
                project,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn link(
        &self,
        identity: Identity,
        key: String,
        kind: String,
        to_kind: String,
        to: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Link, Error> {
        self.item_link(
            user(&identity)?,
            LinkWrite {
                key,
                kind,
                to_kind,
                to,
                on_behalf_of,
                model,
            },
        )
        .await
    }

    async fn unlink(
        &self,
        identity: Identity,
        key: String,
        kind: String,
        to_kind: String,
        to: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error> {
        self.item_unlink(
            user(&identity)?,
            LinkWrite {
                key,
                kind,
                to_kind,
                to,
                on_behalf_of,
                model,
            },
        )
        .await
    }

    async fn set_fields(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        clear: Vec<String>,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error> {
        let write = SetFields {
            key,
            expected_version,
            title,
            body,
            item_type,
            priority,
            flags,
            area,
            owner,
            delegate,
            clear,
            on_behalf_of,
            model,
        };
        self.item_set_fields(user(&identity)?, write).await
    }

    async fn set_state(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        state: String,
        subject: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error> {
        let write = SetState {
            key,
            expected_version,
            state,
            subject,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        };
        self.item_set_state(user(&identity)?, write).await
    }

    async fn ready(&self, identity: Identity, project: String, limit: i64) -> Result<ItemPage, Error> {
        self.item_ready(user(&identity)?, project, limit).await
    }

    async fn claim(
        &self,
        identity: Identity,
        key: String,
        claimed_for: String,
        model: String,
        ttl_secs: i64,
    ) -> Result<Claim, Error> {
        self.item_claim(user(&identity)?, key, claimed_for, model, ttl_secs)
            .await
    }

    async fn renew(&self, identity: Identity, key: String, token: String, ttl_secs: i64) -> Result<Item, Error> {
        self.item_renew(user(&identity)?, key, token, ttl_secs).await
    }

    async fn unclaim(&self, identity: Identity, key: String, token: String) -> Result<Item, Error> {
        self.item_unclaim(user(&identity)?, key, token).await
    }

    async fn my_claims(&self, identity: Identity, cursor: String, limit: i64) -> Result<ItemPage, Error> {
        self.item_my_claims(user(&identity)?, cursor, limit).await
    }

    async fn commits(
        &self,
        identity: Identity,
        project: String,
        pushed_by: String,
        model: String,
        agent_type: String,
        kind: String,
        task: String,
        item: String,
        repository: String,
        plan: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommitPage, Error> {
        let filter = CommitFilter {
            pushed_by,
            model,
            agent_type,
            kind,
            task,
            item,
            repository,
            plan,
        };
        self.commit_page(Some(&user(&identity)?), project, filter, cursor, limit)
            .await
    }

    async fn public_commits(
        &self,
        project: String,
        pushed_by: String,
        model: String,
        agent_type: String,
        kind: String,
        task: String,
        item: String,
        repository: String,
        plan: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommitPage, Error> {
        let filter = CommitFilter {
            pushed_by,
            model,
            agent_type,
            kind,
            task,
            item,
            repository,
            plan,
        };
        self.commit_page(None, project, filter, cursor, limit).await
    }

    async fn sync_document(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        doc_type: String,
        // Ignored: a sync never writes a document's status.
        _status: String,
        title: String,
        body: String,
        steps: Vec<DocStep>,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
        priority: String,
        area: String,
        sections: Vec<DocSection>,
    ) -> Result<DocumentSynced, Error> {
        let sync = SyncDocument {
            project,
            slug,
            doc_type,
            title,
            body,
            steps,
            expected_version,
            on_behalf_of,
            model,
            priority,
            area,
            sections,
        };
        self.document_sync(user(&identity)?, sync).await
    }

    async fn get_document(&self, identity: Identity, project: String, slug: String) -> Result<DocumentDetail, Error> {
        self.document_get(Some(&user(&identity)?), project, slug).await
    }

    async fn public_document(&self, project: String, slug: String) -> Result<DocumentDetail, Error> {
        self.document_get(None, project, slug).await
    }

    async fn list_documents(
        &self,
        identity: Identity,
        project: String,
        doc_type: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DocumentPage, Error> {
        self.document_list(
            Some(&user(&identity)?),
            ListDocuments {
                project,
                doc_type,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn public_documents(
        &self,
        project: String,
        doc_type: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DocumentPage, Error> {
        self.document_list(
            None,
            ListDocuments {
                project,
                doc_type,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn document_revisions(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error> {
        self.revision_page(Some(&user(&identity)?), project, slug, cursor, limit)
            .await
    }

    async fn public_document_revisions(
        &self,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error> {
        self.revision_page(None, project, slug, cursor, limit).await
    }
}
