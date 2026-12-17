//! `lore.user.v1` for the Lore server's `user_url` and the Lore client: `UserService` and
//! `RepositoryRegistryService`, mounted on the process router under their two service paths.
//!
//! Every RPC reads `authorization: Bearer <token>` and has accounts' `TokenVerifier` check it
//! for the accepted audiences: the login clients' (`LORE_LOGIN_AUDIENCE`, shared by the Lore CLI and
//! the Lore portal) and, when lorehub declares a resource server, that server's. A missing, empty or
//! refused token is UNAUTHENTICATED. The verified subject is the caller, a user or a service
//! client. The registry RPCs are the `Service` methods, authorized there by authz; a token's
//! `resources` are never consulted. `UserGet` and `UserFind` answer through accounts' `Directory`,
//! scoped by the request's `partition`: a 16-byte repository id answers any user to a caller that
//! reads that granted repository, or to any caller when the repository is public (the anonymous
//! client reads it), else PERMISSION_DENIED; an empty or all-zero partition answers only the caller's
//! own user, so a service client gets nobody; any other length is INVALID_ARGUMENT. A service client
//! is checked by authz as itself, and an authz error passes through.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;

use accountsapi::{Directory, SubjectKind, TokenVerifier, UserSummary};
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

use crate::locks::{anonymous, reads_granted};
use crate::revisions::PublicAccess;
use crate::service::{to_hex, Listed, Service, MAX_PAGE_LIMIT};
use crate::store::RepositoryId;

/// The answer to a request without a usable bearer token.
pub(crate) const NO_TOKEN: &str = "lorehub: no bearer token";
/// The answer to a token the verifier refused.
pub(crate) const REFUSED_TOKEN: &str = "lorehub: token refused";
/// The answer to a `UserFind` naming no query.
pub(crate) const NO_QUERY: &str = "lorehub: no user query";
/// The answer to a partition that is neither empty nor a 16-byte repository id.
pub(crate) const MALFORMED_PARTITION: &str = "lorehub: a partition is empty or a 16-byte repository id";
/// The answer to a partition naming a repository the caller may not read.
pub(crate) const MAY_NOT_READ_PARTITION: &str = "lorehub: may not read the partition's repository";

/// The `RepositoryList` response stream.
type ListStream = Pin<Box<dyn Stream<Item = Result<RepositoryListResponse, tonic::Status>> + Send>>;

/// Whose users a lookup answers.
enum Scope {
    /// Only the caller's own user.
    Own,
    /// Any user: the caller may read the partition's repository.
    Repository,
}

/// Both services over the registry, the token verifier, the user directory and what decides a
/// lookup's partition.
#[derive(Clone)]
pub(crate) struct Api {
    svc: Arc<Service>,
    access: Arc<PublicAccess>,
    verifier: Arc<dyn TokenVerifier>,
    directory: Arc<dyn Directory>,
    audiences: Arc<[String]>,
}

impl Api {
    /// `audiences` empty accepts no token; `migrate` refuses a boot without the login audience.
    pub(crate) fn new(
        svc: Arc<Service>,
        access: PublicAccess,
        verifier: Arc<dyn TokenVerifier>,
        directory: Arc<dyn Directory>,
        audiences: Vec<String>,
    ) -> Api {
        Api {
            svc,
            access: Arc::new(access),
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

    /// The scope `partition` gives `caller`: empty or all zero is the caller's own user; a
    /// repository id is any user when the caller, or the anonymous client, reads that granted
    /// repository, else PERMISSION_DENIED.
    async fn scope(&self, caller: &Principal, partition: &[u8]) -> Result<Scope, tonic::Status> {
        if partition.is_empty() {
            return Ok(Scope::Own);
        }
        let id: RepositoryId = partition
            .try_into()
            .map_err(|_| tonic::Status::invalid_argument(MALFORMED_PARTITION))?;
        if id == RepositoryId::default() {
            return Ok(Scope::Own);
        }
        let (access, repository) = (&*self.access, to_hex(&id));
        let (store, query) = (&access.store, &*access.query);
        if reads_granted(store, query, Some(caller.clone()), &id, repository.clone())
            .await
            .map_err(status)?
        {
            return Ok(Scope::Repository);
        }
        let public = anonymous(access.public_client.as_ref());
        if reads_granted(store, query, public, &id, repository)
            .await
            .map_err(status)?
        {
            return Ok(Scope::Repository);
        }
        Err(tonic::Status::permission_denied(MAY_NOT_READ_PARTITION))
    }
}

/// Whether `user_id` is `caller`'s own user; a service client has none.
fn is_caller(caller: &Principal, user_id: &str) -> bool {
    matches!(caller.kind, PrincipalKind::User) && caller.id == user_id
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
    /// The users `id` names in the partition's scope; an id naming no user is left out.
    async fn user_get(&self, request: Request<UserGetRequest>) -> Result<Response<UserGetResponse>, tonic::Status> {
        let caller = self.caller(&request).await?;
        let UserGetRequest { partition, id: ids } = request.into_inner();
        let ids = match self.scope(&caller, &partition).await? {
            Scope::Repository => ids,
            Scope::Own => ids.into_iter().filter(|id| is_caller(&caller, id)).collect(),
        };
        if ids.is_empty() {
            return Ok(Response::new(UserGetResponse { user: Vec::new() }));
        }
        let found = self.directory.users_by_id(ids).await.map_err(status)?;
        Ok(Response::new(UserGetResponse {
            user: found.into_iter().map(user).collect(),
        }))
    }

    /// The user whose handle is the username, in the partition's scope; a display name, which is not
    /// unique, finds nobody.
    async fn user_find(&self, request: Request<UserFindRequest>) -> Result<Response<UserFindResponse>, tonic::Status> {
        let caller = self.caller(&request).await?;
        let UserFindRequest { partition, query } = request.into_inner();
        let scope = self.scope(&caller, &partition).await?;
        let found = match query {
            Some(Query::Username(handle)) => self.directory.find_by_handle(handle).await.map_err(status)?,
            Some(Query::DisplayName(_)) => None,
            None => return Err(tonic::Status::invalid_argument(NO_QUERY)),
        };
        let found = found.filter(|found| matches!(scope, Scope::Repository) || is_caller(&caller, &found.user_id));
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
        let first = self
            .svc
            .list(caller.clone(), None, MAX_PAGE_LIMIT)
            .await
            .map_err(status)?;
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
        // Lore gets no email: the directory's address is not Lore's to see.
        email: None,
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
