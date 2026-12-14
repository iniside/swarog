//! `lore.user.v1` for the Lore server's `user_url` and the Lore client: `UserService` and
//! `RepositoryRegistryService`, mounted on the process router under their two service paths.
//!
//! Every RPC reads `authorization: Bearer <token>` and has accounts' `TokenVerifier` check it
//! for the accepted audiences: the login clients' (`LORE_LOGIN_AUDIENCE`, shared by the Lore CLI and
//! the Lore portal) and, when lorehub declares a resource server, that server's. A missing, empty or
//! refused token is UNAUTHENTICATED. The verified subject is the caller, a user or a service
//! client. The registry RPCs are the `Service` methods, authorized there by authz; a token's
//! `resources` are never consulted. `UserGet` and `UserFind` answer any verified caller through accounts' `Directory`.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;

use accountsapi::{Directory, UserSummary, SubjectKind, TokenVerifier};
use authzapi::{Principal, PrincipalKind};
use axum::Router;
use futures::Stream;
use lore_wire::lore::user::v1::{
    repository_registry_service_server::{self, RepositoryRegistryService, RepositoryRegistryServiceServer},
    user_find_request::Query,
    user_service_server::{self, UserService, UserServiceServer},
    RepositoryListRequest, RepositoryListResponse, RepositoryRegisterRequest, RepositoryRegisterResponse,
    RepositoryRenameRequest, RepositoryRenameResponse, RepositoryUnregisterRequest, RepositoryUnregisterResponse,
    UserFindRequest, UserFindResponse, UserGetRequest, UserGetResponse,
};
use opsapi::{Error, Status};
use tonic::metadata::MetadataMap;
use tonic::{Request, Response};

use crate::service::{Listed, Service, MAX_PAGE_LIMIT};

/// The answer to a request without a usable bearer token.
pub(crate) const NO_TOKEN: &str = "lorehub: no bearer token";
/// The answer to a token the verifier refused.
pub(crate) const REFUSED_TOKEN: &str = "lorehub: token refused";
/// The answer to a `UserFind` naming no query.
pub(crate) const NO_QUERY: &str = "lorehub: no user query";

/// The `RepositoryList` response stream.
type ListStream = Pin<Box<dyn Stream<Item = Result<RepositoryListResponse, tonic::Status>> + Send>>;

/// Both services over the registry, the token verifier and the user directory.
#[derive(Clone)]
pub(crate) struct Api {
    svc: Arc<Service>,
    verifier: Arc<dyn TokenVerifier>,
    directory: Arc<dyn Directory>,
    audiences: Arc<[String]>,
}

impl Api {
    /// `audiences` empty accepts no token; `migrate` refuses a boot without the login audience.
    pub(crate) fn new(
        svc: Arc<Service>,
        verifier: Arc<dyn TokenVerifier>,
        directory: Arc<dyn Directory>,
        audiences: Vec<String>,
    ) -> Api {
        Api {
            svc,
            verifier,
            directory,
            audiences: audiences.into(),
        }
    }

    /// The caller `request`'s bearer token speaks for.
    async fn caller<T>(&self, request: &Request<T>) -> Result<Principal, tonic::Status> {
        let token = bearer(request.metadata()).ok_or_else(|| tonic::Status::unauthenticated(NO_TOKEN))?;
        if self.audiences.is_empty() {
            return Err(tonic::Status::unauthenticated(REFUSED_TOKEN));
        }
        let subject = self
            .verifier
            .verify_access_token(token.into(), self.audiences.to_vec())
            .await
            .map_err(verifier_status)?
            .ok_or_else(|| tonic::Status::unauthenticated(REFUSED_TOKEN))?;
        let kind = match subject.kind {
            SubjectKind::User => PrincipalKind::User,
            SubjectKind::Client => PrincipalKind::Client,
        };
        Ok(Principal { kind, id: subject.id })
    }
}

/// The routes of both services, each under its `/<package>.<Service>/` path.
pub(crate) fn router(api: Api) -> Router {
    let users = format!("/{}/{{*method}}", user_service_server::SERVICE_NAME);
    let registry = format!("/{}/{{*method}}", repository_registry_service_server::SERVICE_NAME);
    Router::new()
        .route_service(&users, UserServiceServer::new(api.clone()))
        .route_service(&registry, RepositoryRegistryServiceServer::new(api))
}

#[tonic::async_trait]
impl UserService for Api {
    /// The users `id` names; an id naming no user is left out.
    async fn user_get(&self, request: Request<UserGetRequest>) -> Result<Response<UserGetResponse>, tonic::Status> {
        self.caller(&request).await?;
        let ids = request.into_inner().id;
        if ids.is_empty() {
            return Ok(Response::new(UserGetResponse { user: Vec::new() }));
        }
        let found = self.directory.users_by_id(ids).await.map_err(status)?;
        Ok(Response::new(UserGetResponse {
            user: found.into_iter().map(user).collect(),
        }))
    }

    /// The user whose handle is the username; a display name, which is not unique, finds nobody.
    async fn user_find(&self, request: Request<UserFindRequest>) -> Result<Response<UserFindResponse>, tonic::Status> {
        self.caller(&request).await?;
        let found = match request.into_inner().query {
            Some(Query::Username(handle)) => self.directory.find_by_handle(handle).await.map_err(status)?,
            Some(Query::DisplayName(_)) => None,
            None => return Err(tonic::Status::invalid_argument(NO_QUERY)),
        };
        Ok(Response::new(UserFindResponse {
            user: found.into_iter().map(user).collect(),
        }))
    }
}

#[tonic::async_trait]
impl RepositoryRegistryService for Api {
    type RepositoryListStream = ListStream;

    /// Every page of `Service::list`, one repository per message. The first page is read before
    /// the answer, so its error is the call's status; a later page's error ends the stream.
    async fn repository_list(
        &self,
        request: Request<RepositoryListRequest>,
    ) -> Result<Response<ListStream>, tonic::Status> {
        let caller = self.caller(&request).await?;
        let first = self.svc.list(caller.clone(), None, MAX_PAGE_LIMIT).await.map_err(status)?;
        let pages = Pages {
            svc: self.svc.clone(),
            caller,
            ready: first.repositories.into(),
            next: first.next,
        };
        Ok(Response::new(Box::pin(futures::stream::unfold(pages, Pages::step))))
    }

    async fn repository_register(
        &self,
        request: Request<RepositoryRegisterRequest>,
    ) -> Result<Response<RepositoryRegisterResponse>, tonic::Status> {
        let caller = self.caller(&request).await?;
        let RepositoryRegisterRequest { id, name } = request.into_inner();
        self.svc.register(caller, id.to_vec(), name).await.map_err(status)?;
        Ok(Response::new(RepositoryRegisterResponse {}))
    }

    async fn repository_unregister(
        &self,
        request: Request<RepositoryUnregisterRequest>,
    ) -> Result<Response<RepositoryUnregisterResponse>, tonic::Status> {
        let caller = self.caller(&request).await?;
        let id = request.into_inner().id;
        self.svc.unregister(caller, id.to_vec()).await.map_err(status)?;
        Ok(Response::new(RepositoryUnregisterResponse {}))
    }

    async fn repository_rename(
        &self,
        request: Request<RepositoryRenameRequest>,
    ) -> Result<Response<RepositoryRenameResponse>, tonic::Status> {
        let caller = self.caller(&request).await?;
        let RepositoryRenameRequest { id, name } = request.into_inner();
        self.svc.rename(caller, id.to_vec(), name).await.map_err(status)?;
        Ok(Response::new(RepositoryRenameResponse {}))
    }
}

/// The `RepositoryList` stream's state: the listed repositories not sent yet and the cursor of
/// the page after them.
struct Pages {
    svc: Arc<Service>,
    caller: Principal,
    ready: VecDeque<Listed>,
    next: Option<String>,
}

impl Pages {
    /// The next message, reading pages until one lists a repository or the last is read.
    async fn step(mut self) -> Option<(Result<RepositoryListResponse, tonic::Status>, Pages)> {
        loop {
            if let Some(listed) = self.ready.pop_front() {
                let message = RepositoryListResponse {
                    id: listed.id.to_vec().into(),
                    permission: listed.permissions,
                };
                return Some((Ok(message), self));
            }
            let cursor = self.next.take()?;
            match self.svc.list(self.caller.clone(), Some(cursor), MAX_PAGE_LIMIT).await {
                Ok(page) => {
                    self.ready = page.repositories.into();
                    self.next = page.next;
                }
                Err(e) => return Some((Err(status(e)), self)),
            }
        }
    }
}

/// The token of an `authorization` value `Bearer <token>`, the scheme in any case; `None` when
/// it is absent, not ASCII, another scheme or empty.
fn bearer(metadata: &MetadataMap) -> Option<&str> {
    let value = metadata.get("authorization")?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// The Lore CLI shows `display_name`, so it carries the unique handle, never the free-form name.
fn user(summary: UserSummary) -> lore_wire::lore::user::v1::User {
    lore_wire::lore::user::v1::User {
        id: summary.user_id,
        display_name: summary.handle.clone(),
        username: summary.handle,
    }
}

/// The gRPC status of a registry or directory error.
pub(crate) fn status(e: Error) -> tonic::Status {
    match e.status {
        Status::Forbidden => tonic::Status::permission_denied(e.msg),
        Status::Conflict => tonic::Status::already_exists(e.msg),
        Status::Unavailable => tonic::Status::unavailable(e.msg),
        Status::Invalid => tonic::Status::invalid_argument(e.msg),
        Status::NotFound => tonic::Status::not_found(e.msg),
        Status::Unauthorized => tonic::Status::unauthenticated(e.msg),
        Status::Internal | Status::Ok => tonic::Status::internal(e.msg),
    }
}

/// The gRPC status of a verifier error: Unavailable stays UNAVAILABLE; anything else is lorehub's
/// request or accounts' answer gone wrong, never the caller's, so INTERNAL.
fn verifier_status(e: Error) -> tonic::Status {
    if e.status == Status::Unavailable {
        return tonic::Status::unavailable(e.msg);
    }
    tracing::warn!(status = ?e.status, err = %e.msg, "lorehub: the token verifier failed");
    tonic::Status::internal("lorehub: token verification failed")
}
