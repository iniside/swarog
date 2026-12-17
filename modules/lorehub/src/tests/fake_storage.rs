//! The fake loreserver's `StorageService`: `Get` reads the whole request stream, then answers its
//! addresses in reverse order, as loreserver may answer out of order. An address the fake holds no
//! blob for answers a per-item `NOT_FOUND`; one listed in `item_errors` answers that code. The
//! `unanswered`, `unasked` and `break_after` knobs leave addresses out, answer addresses no
//! request asked for, and break the stream.

use super::fake_lore::FakeLore;
use super::*;
use futures::Stream;
use lore_wire::lore::model::v1::{Address, Fragment, ItemStatus};
use lore_wire::lore::storage::v1::storage_service_server::StorageService;
use lore_wire::lore::storage::v1::*;
use tonic::{Request, Response, Status as GrpcStatus};

type Answer<T> = Result<Response<T>, GrpcStatus>;
type Boxed<T> = Pin<Box<dyn Stream<Item = Result<T, GrpcStatus>> + Send>>;

/// A blob `Get` answers: its fragment and its stored payload.
pub(super) type Blob = (Fragment, Vec<u8>);

fn item_status(code: Code) -> Option<ItemStatus> {
    Some(ItemStatus {
        code: code as u32,
        message: format!("the fake answers {code:?}"),
    })
}

#[tonic::async_trait]
impl StorageService for FakeLore {
    type GetStream = Boxed<GetResponse>;

    async fn get(&self, request: Request<tonic::Streaming<Address>>) -> Answer<Self::GetStream> {
        self.check("Get", &request)?;
        let mut addresses = request.into_inner();
        let mut asked = Vec::new();
        while let Some(address) = addresses.message().await? {
            asked.push(address);
        }
        let mut state = self.state.lock().unwrap();
        state.got.extend(asked.iter().cloned());
        let unasked = state.unasked.iter().map(|hash| Address {
            hash: hash.clone().into(),
            context: Default::default(),
        });
        let mut answers: Vec<_> = unasked
            .chain(asked.into_iter().rev())
            .filter(|address| !state.unanswered.iter().any(|hash| *hash == address.hash.to_vec()))
            .map(|address| {
                let hash = address.hash.to_vec();
                let mut answer = GetResponse {
                    address: Some(address),
                    ..Default::default()
                };
                if let Some((_, code)) = state.item_errors.iter().find(|(listed, _)| *listed == hash) {
                    answer.status = item_status(*code);
                } else if let Some((fragment, payload)) = state.blobs.get(&hash) {
                    answer.fragment = Some(*fragment);
                    answer.payload = payload.clone().into();
                    answer.status = item_status(Code::Ok);
                } else {
                    answer.status = item_status(Code::NotFound);
                }
                Ok(answer)
            })
            .collect();
        if let Some(count) = state.break_after {
            answers.truncate(count);
            answers.push(Err(GrpcStatus::unavailable("the fake breaks the stream")));
        }
        Ok(Response::new(Box::pin(futures::stream::iter(answers))))
    }

    type GetMetadataStream = Boxed<GetResponse>;

    async fn get_metadata(&self, _: Request<tonic::Streaming<Address>>) -> Answer<Self::GetMetadataStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type GetResolvedStream = Boxed<GetResolvedResponse>;

    async fn get_resolved(&self, _: Request<tonic::Streaming<GetResolvedRequest>>) -> Answer<Self::GetResolvedStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type PutResolvedStream = Boxed<PutResolvedResponse>;

    async fn put_resolved(&self, _: Request<tonic::Streaming<PutResolvedRequest>>) -> Answer<Self::PutResolvedStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type PutStream = Boxed<PutResponse>;

    async fn put(&self, _: Request<tonic::Streaming<PutRequest>>) -> Answer<Self::PutStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn query(&self, _: Request<QueryRequest>) -> Answer<QueryResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn verify(&self, _: Request<VerifyRequest>) -> Answer<VerifyResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type CopyStream = Boxed<CopyResponse>;

    async fn copy(&self, _: Request<tonic::Streaming<CopyRequest>>) -> Answer<Self::CopyStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn mutable_load(&self, _: Request<MutableLoadRequest>) -> Answer<MutableLoadResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn mutable_store(&self, _: Request<MutableStoreRequest>) -> Answer<MutableStoreResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn mutable_compare_and_swap(
        &self,
        _: Request<MutableCompareAndSwapRequest>,
    ) -> Answer<MutableCompareAndSwapResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}
