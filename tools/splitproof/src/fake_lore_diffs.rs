//! The fake loreserver's `ThinClientService`: `RevisionDiff` between two revisions of a repository, header first as
//! loreserver answers it. lorehub reads it for review, which asks which code owner rules a merge request touches
//! ([RV22]).

use std::collections::HashMap;

use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::thin_client_service_server::{
    ThinClientService, ThinClientServiceServer, SERVICE_NAME,
};
use lore_wire::lore::thin_client::v1::*;
use tonic::{Request, Response, Status as GrpcStatus};

use crate::lorehub_bridge_checks::{Answer, Boxed, FakeLore};

/// The answers of one repository, by the `(from, to)` signatures.
pub(super) type Diffs = HashMap<(Vec<u8>, Vec<u8>), Diff>;

/// What changed between two revisions.
#[derive(Clone, Default)]
pub(super) struct Diff {
    /// The merge base, when both sides moved since it.
    pub(super) base: Option<Vec<u8>>,
    /// The files that changed.
    pub(super) paths: Vec<&'static str>,
}

pub(super) fn router(fake: &FakeLore) -> axum::Router {
    axum::Router::new().route_service(
        &format!("/{SERVICE_NAME}/{{*method}}"),
        ThinClientServiceServer::new(fake.clone()),
    )
}

#[tonic::async_trait]
impl ThinClientService for FakeLore {
    type ContentDiffStream = Boxed<ContentDiffResponse>;

    async fn content_diff(&self, _: Request<ContentDiffRequest>) -> Answer<Self::ContentDiffStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_info(&self, _: Request<RevisionInfoRequest>) -> Answer<RevisionInfoResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type RevisionDiffStream = Boxed<RevisionDiffResponse>;

    /// NOT_FOUND for two revisions the partition's repository has no diff of.
    async fn revision_diff(&self, request: Request<RevisionDiffRequest>) -> Answer<Self::RevisionDiffStream> {
        let partition = self.record("RevisionDiff", &request);
        let request = request.into_inner();
        let (
            Some(revision_diff_request::QueryFrom::SignatureFrom(from)),
            Some(revision_diff_request::QueryTo::SignatureTo(to)),
        ) = (request.query_from, request.query_to)
        else {
            return Err(GrpcStatus::unimplemented("fake: RevisionDiff by signature only"));
        };
        let mut diffs = self.repo(partition.as_deref()).diffs;
        let diff = diffs
            .remove(&(from.to_vec(), to.to_vec()))
            .ok_or_else(|| GrpcStatus::not_found("fake: no such revision"))?;
        let header = Payload::Header(RevisionDiffHeader {
            signature_from: from,
            signature_to: to,
            signature_base: diff.base.map(Into::into),
            ..Default::default()
        });
        let changes = diff.paths.into_iter().map(|path| {
            Payload::Change(DiffChange {
                path: path.to_string(),
                action: Action::Add as i32,
                node_type: NodeType::File as i32,
                ..Default::default()
            })
        });
        let messages: Vec<_> = std::iter::once(header)
            .chain(changes)
            .map(|payload| Ok(RevisionDiffResponse { payload: Some(payload) }))
            .collect();
        Ok(Response::new(Box::pin(futures::stream::iter(messages))))
    }

    type RevisionTreeStream = Boxed<RevisionTreeResponse>;

    async fn revision_tree(&self, _: Request<RevisionTreeRequest>) -> Answer<Self::RevisionTreeStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[cfg(test)]
#[path = "fake_lore_diffs_tests.rs"]
mod tests;
