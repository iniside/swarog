//! The shell's counts on every signed-in page: the open merge requests the user is asked to review, their own open
//! merge requests and the locks they hold, the sidebar's Review requested, Mine and My locks badges. The three calls
//! run together under [`COUNT_BUDGET`]; [`counting`] starts them when a signed-in GET arrives, so they run beside the
//! page's own calls. A count past [`COUNT_CAP`] shows "100+"; one whose call fails or misses the budget is left out,
//! never a wrong number.

use std::future::Future;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use futures::future::{BoxFuture, Either, Shared};
use futures::FutureExt as _;
use serde::Serialize;

use crate::browse_pages::COUNT_BUDGET;
use crate::gateway::review::ListFilter;
use crate::gateway::OpError;
use crate::request_id;
use crate::session::Session;
use crate::Portal;

/// The most a shell count shows as a number; past it the badge reads "100+".
pub(crate) const COUNT_CAP: usize = 100;

/// The sidebar's counts; none hides a badge.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct ShellCounts {
    /// Open merge requests the user is asked to review (`review.list` with `reviewer_id`).
    pub(crate) review: Option<String>,
    /// The user's own open merge requests (`review.list` with `author_id`).
    pub(crate) mine: Option<String>,
    /// The locks the user holds (`lore.myLocks`).
    pub(crate) locks: Option<String>,
}

type Counting = Shared<BoxFuture<'static, ShellCounts>>;

tokio::task_local! {
    /// The counts [`counting`] started for the request this task serves.
    static COUNTING: Counting;
}

/// `count` as a badge: "100+" past [`COUNT_CAP`].
fn capped(count: usize) -> String {
    if count > COUNT_CAP { format!("{COUNT_CAP}+") } else { count.to_string() }
}

/// What `call` answers within [`COUNT_BUDGET`]; none when it fails or runs late, which marks the page partial
/// ([`request_id::left_out`]), so it shows the stale banner.
async fn within<T>(what: &str, call: impl Future<Output = Result<T, OpError>>) -> Option<T> {
    match tokio::time::timeout(COUNT_BUDGET, call).await {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(error)) => {
            tracing::warn!("the shell's {what} count could not be read: {error}");
            request_id::left_out();
            None
        }
        Err(_) => {
            tracing::warn!("the shell's {what} count was not read within {COUNT_BUDGET:?}");
            request_id::left_out();
            None
        }
    }
}

/// The three counts of `session`'s user, read together.
async fn read(portal: &Portal, session: &Session) -> ShellCounts {
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let me = session.user_id.as_str();
    let asked = ListFilter { state: "open", reviewer_id: me, ..ListFilter::default() };
    let mine = ListFilter { state: "open", author_id: me, ..ListFilter::default() };
    // One row of each list: its counts carry the total. One page of locks: a next cursor says there are more.
    let (asked, mine, locks) = tokio::join!(
        within("review requested", review.list(&asked, "", 1)),
        within("mine", review.list(&mine, "", 1)),
        within("my locks", portal.gateway.my_locks(&token, "", COUNT_CAP as u32)),
    );
    let open = |page: crate::gateway::review::MergeRequestPage| capped(usize::try_from(page.counts.open).unwrap_or(0));
    let locks = locks.and_then(|page| held(page.locks.len(), !page.next.is_empty()));
    ShellCounts { review: asked.map(open), mine: mine.map(open), locks }
}

/// The My locks badge of one page of `count` locks, `more` when lore holds more past it: "3", "3+", "100+"; none for an
/// empty page, which holds no count to show even with more past it.
fn held(count: usize, more: bool) -> Option<String> {
    match (more, count) {
        (_, 0) => None,
        (false, held) => Some(capped(held)),
        (true, held) if held >= COUNT_CAP => Some(capped(COUNT_CAP + 1)),
        (true, held) => Some(format!("{held}+")),
    }
}

/// The shell counts of `session`'s user: the ones [`counting`] started for this request, else read now.
pub(crate) async fn counts(portal: &Portal, session: &Session) -> ShellCounts {
    match COUNTING.try_with(Clone::clone) {
        Ok(started) => started.await,
        Err(_) => read(portal, session).await,
    }
}

/// Starts the shell counts of a signed-in GET as the request arrives and polls them beside the page's handler, so
/// the page's own calls and the counts run at once; the handler's [`counts`] awaits them. A page that answers first
/// (a redirect) drops them. Layered inside the session layer, whose session it reads.
pub(crate) async fn counting(State(portal): State<Arc<Portal>>, request: Request, next: Next) -> Response {
    let session = request.extensions().get::<Option<Arc<Session>>>().cloned().flatten();
    let Some(session) = session.filter(|_| request.method() == Method::GET) else {
        return next.run(request).await;
    };
    let started: Counting = async move { read(&portal, &session).await }.boxed().shared();
    let page = std::pin::pin!(COUNTING.scope(started.clone(), next.run(request)));
    match futures::future::select(page, started).await {
        Either::Left((response, _)) => response,
        Either::Right((_, page)) => page.await,
    }
}

#[cfg(test)]
mod tests {
    use super::{held, COUNT_CAP};

    #[test]
    fn the_my_locks_badge_counts_a_page_and_hides_an_empty_one() {
        assert_eq!(held(3, false).as_deref(), Some("3"));
        assert_eq!(held(3, true).as_deref(), Some("3+"));
        assert_eq!(held(COUNT_CAP, true).as_deref(), Some("100+"));
        assert_eq!(held(COUNT_CAP + 1, false).as_deref(), Some("100+"));
        assert_eq!(held(0, false), None);
        assert_eq!(held(0, true), None, "an empty page with a next cursor is no count");
    }
}
