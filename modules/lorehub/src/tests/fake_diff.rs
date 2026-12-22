//! The fake loreserver's `ThinClientService`: `RevisionDiff` answers the stream scripted for the pair of
//! revisions asked, header first as loreserver does, and `NOT_FOUND` for any other pair.

use super::fake_lore::FakeLore;
use super::*;
use futures::{Stream, StreamExt};
use lore_wire::lore::model::v1::RevisionIdentifier;
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::thin_client_service_server::{ThinClientService, ThinClientServiceServer};
use lore_wire::lore::thin_client::v1::*;
use tonic::{Request, Response, Status as GrpcStatus};

type Answer<T> = Result<Response<T>, GrpcStatus>;
type Boxed<T> = Pin<Box<dyn Stream<Item = Result<T, GrpcStatus>> + Send>>;

/// How a scripted stream ends after its messages.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum End {
    #[default]
    Ok,
    /// With this status.
    Status(Code),
    /// Never: nothing more is sent.
    Stall,
    /// Closed without a status, as by a proxy that gave up on it.
    Cut,
}

#[derive(Clone, Default)]
pub(super) struct FakeDiff {
    pub(super) messages: Vec<RevisionDiffResponse>,
    pub(super) end: End,
    /// The wait before the response headers.
    pub(super) wait: Duration,
}

/// The `(from, to)` of a `RevisionDiff`.
pub(super) type Pair = (Vec<u8>, Vec<u8>);

pub(super) fn message(payload: Payload) -> RevisionDiffResponse {
    RevisionDiffResponse { payload: Some(payload) }
}

/// A side of a header: the branch id's byte, the revision's number and its signature.
pub(super) type Side<'a> = (u8, u64, &'a [u8]);

/// The header loreserver sends first; `base` when both sides moved since it.
pub(super) fn header(from: Side, to: Side, base: Option<&[u8]>) -> RevisionDiffResponse {
    let identifier = |(branch, number, _): Side| {
        Some(RevisionIdentifier {
            branch_id: vec![branch; 16].into(),
            number,
        })
    };
    message(Payload::Header(RevisionDiffHeader {
        identifier_from: identifier(from),
        signature_from: from.2.to_vec().into(),
        identifier_to: identifier(to),
        signature_to: to.2.to_vec().into(),
        identifier_base: base.and_then(|base| identifier((from.0, 1, base))),
        signature_base: base.map(|base| base.to_vec().into()),
    }))
}

/// A change of this repository at `path`.
pub(super) fn change(action: Action, node: NodeType, path: &str) -> DiffChange {
    DiffChange {
        path: path.into(),
        action: action as i32,
        node_type: node as i32,
        ..Default::default()
    }
}

/// The answers of the fake's thin client under their path, one ending in [`End::Cut`] without its trailers.
pub(super) fn router(fake: &FakeLore) -> axum::Router {
    use lore_wire::lore::thin_client::v1::thin_client_service_server::SERVICE_NAME;
    let cut = fake.clone();
    axum::Router::new()
        .route_service(
            &format!("/{SERVICE_NAME}/{{*method}}"),
            ThinClientServiceServer::new(fake.clone()),
        )
        .layer(axum::middleware::map_response(
            move |response: axum::response::Response| {
                let cut = cut.state.lock().unwrap().cut_diffs;
                async move {
                    if cut {
                        response.map(|body| axum::body::Body::from_stream(body.into_data_stream()))
                    } else {
                        response
                    }
                }
            },
        ))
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

    async fn revision_diff(&self, request: Request<RevisionDiffRequest>) -> Answer<Self::RevisionDiffStream> {
        self.check("RevisionDiff", &request)?;
        let request = request.into_inner();
        let (
            Some(revision_diff_request::QueryFrom::SignatureFrom(from)),
            Some(revision_diff_request::QueryTo::SignatureTo(to)),
        ) = (request.query_from, request.query_to)
        else {
            return Err(GrpcStatus::invalid_argument("the fake diffs two signatures"));
        };
        let diff = {
            let mut state = self.state.lock().unwrap();
            let pair = (from.to_vec(), to.to_vec());
            let diff = state.diffs.get(&pair).cloned();
            state.cut_diffs = diff.as_ref().is_some_and(|diff| diff.end == End::Cut);
            state.diffed.push(pair);
            diff.ok_or_else(|| GrpcStatus::not_found("the fake knows no such revision"))?
        };
        tokio::time::sleep(diff.wait).await;
        let messages = futures::stream::iter(diff.messages.into_iter().map(Ok));
        Ok(Response::new(match diff.end {
            End::Ok | End::Cut => Box::pin(messages),
            End::Status(code) => {
                let broken = GrpcStatus::new(code, "the fake breaks the stream");
                Box::pin(messages.chain(futures::stream::iter([Err(broken)])))
            }
            End::Stall => Box::pin(messages.chain(futures::stream::pending())),
        }))
    }

    type RevisionTreeStream = Boxed<RevisionTreeResponse>;

    async fn revision_tree(&self, _: Request<RevisionTreeRequest>) -> Answer<Self::RevisionTreeStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}
