use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::thin_client_service_client::ThinClientServiceClient;
use lore_wire::lore::thin_client::v1::{revision_diff_request, RevisionDiffRequest};
use tonic::metadata::BinaryMetadataValue;
use tonic::{Code, Request};

use super::{Diff, Diffs};
use crate::lorehub_bridge_checks::{id, FakeLore, Repo, PARTITION_KEY};

fn ask(repository: &[u8], from: &[u8], to: &[u8]) -> Request<RevisionDiffRequest> {
    let mut request = Request::new(RevisionDiffRequest {
        autoresolve: false,
        query_from: Some(revision_diff_request::QueryFrom::SignatureFrom(from.to_vec().into())),
        query_to: Some(revision_diff_request::QueryTo::SignatureTo(to.to_vec().into())),
    });
    let partition = BinaryMetadataValue::from_bytes(repository);
    request.metadata_mut().insert_bin(PARTITION_KEY, partition);
    request
}

#[tokio::test]
async fn a_diff_is_answered_header_first_and_only_for_the_repository_that_has_it() {
    let fake = FakeLore::default();
    let (repository, base, target, source) = (id("diffs"), vec![1; 32], vec![2; 32], vec![3; 32]);
    let moved = Diff {
        base: Some(base.clone()),
        paths: Vec::new(),
    };
    let changed = Diff {
        base: None,
        paths: vec!["a/one.umap"],
    };
    let diffs = Diffs::from([
        ((target.clone(), source.clone()), moved),
        ((base.clone(), source.clone()), changed),
    ]);
    fake.set(
        &repository,
        Repo {
            diffs,
            ..Default::default()
        },
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = fake.router();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut client = ThinClientServiceClient::connect(url).await.unwrap();
    for (from, wanted_base, wanted_paths) in [(&target, Some(base.clone()), vec![]), (&base, None, vec!["a/one.umap"])]
    {
        let answer = client.revision_diff(ask(&repository, from, &source)).await.unwrap();
        let mut stream = answer.into_inner();
        let first = stream.message().await.unwrap().unwrap().payload;
        let Some(Payload::Header(header)) = first else {
            panic!("the header comes first: {first:?}");
        };
        assert_eq!(header.signature_base.map(|b| b.to_vec()), wanted_base);
        let mut paths = Vec::new();
        while let Some(message) = stream.message().await.unwrap() {
            match message.payload {
                Some(Payload::Change(change)) => paths.push(change.path),
                other => panic!("only changes follow: {other:?}"),
            }
        }
        assert_eq!(paths, wanted_paths);
    }
    let unknown = client.revision_diff(ask(&id("another"), &base, &source)).await;
    assert_eq!(unknown.unwrap_err().code(), Code::NotFound);
    assert_eq!(fake.seen(&repository).len(), 2);
    server.abort();
}
