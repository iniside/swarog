//! The branch a Files or History page reads: `?branch=<name>`, the default branch without it, and the switcher that
//! links the same page on each branch.

use axum::http::StatusCode;
use axum::response::Response;

use crate::browse_pages::{failed, open, page, signed_in, Opened};
use crate::lore::browse::BrowseError;
use crate::lore::BranchQuery;
use crate::merge_request_pages::query_value;
use crate::pages::{self, BranchLink, RepoView};
use crate::session::Session;
use crate::Portal;

/// Why a page on a named branch did not open.
pub(crate) enum Opening {
    Failed(BrowseError),
    /// The repository has no branch of that name: the link to the page on its default branch.
    UnknownBranch(BranchLink),
}

impl From<BrowseError> for Opening {
    fn from(error: BrowseError) -> Self {
        Opening::Failed(error)
    }
}

/// Repository `id` opened on branch `name`, the default branch when none or an empty one is given. The branch is read
/// by name, so one past a cut listing opens too; an unknown one links `fallback` (a route of the repository, as
/// [`RepoView::link`] takes) on the default branch.
pub(crate) async fn open_on<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
    name: Option<&str>,
    fallback: &str,
) -> Result<Opened<'a>, Opening> {
    let mut opened = open(portal, session, id).await?;
    let Some(name) = name.filter(|name| !name.is_empty() && *name != opened.default_branch.name) else {
        return Ok(opened);
    };
    match opened.repo.branch(BranchQuery::Name(name.to_string())).await {
        Ok(branch) => {
            opened.branch = branch;
            Ok(opened)
        }
        Err(BrowseError::NotFound) => {
            tracing::info!("the branch {name:?} asked for is not in the repository");
            let default = &opened.default_branch.name;
            let href = format!("{}{fallback}", opened.view(portal).href);
            Err(Opening::UnknownBranch(BranchLink {
                name: default.clone(),
                href,
                current: false,
                default: true,
            }))
        }
        Err(error) => Err(error.into()),
    }
}

/// The response of a page that did not open: the state page of its error, or the unknown branch's page.
pub(crate) async fn refused(portal: &Portal, session: Option<&Session>, opening: Opening) -> Response {
    let default = match opening {
        Opening::Failed(error) => return failed(portal, session, &error).await,
        Opening::UnknownBranch(default) => default,
    };
    let mut response = page(
        portal,
        "state.html",
        &pages::unknown_branch(signed_in(portal, session).await, default),
    );
    if response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::NOT_FOUND;
    }
    response
}

/// The header of the page at `route` of `opened` (with a query of its own or none), with the switcher: the default
/// branch first, then the listed ones, then the page's branch when the listing does not hold it.
pub(crate) fn view_at(opened: &Opened<'_>, portal: &Portal, route: &str) -> RepoView {
    let mut view = opened.view(portal);
    let default = opened.default_branch.name.as_str();
    let mut names = vec![default];
    names.extend(
        opened
            .branches
            .entries
            .iter()
            .map(|b| b.name.as_str())
            .filter(|name| *name != default),
    );
    if !names.contains(&opened.branch.name.as_str()) {
        names.push(&opened.branch.name);
    }
    let separator = if route.contains('?') { '&' } else { '?' };
    view.switch = names
        .into_iter()
        .map(|name| BranchLink {
            href: if name == default {
                format!("{}{route}", view.href)
            } else {
                format!("{}{route}{separator}branch={}", view.href, query_value(name))
            },
            current: name == opened.branch.name,
            default: name == default,
            name: name.to_string(),
        })
        .collect();
    view
}
