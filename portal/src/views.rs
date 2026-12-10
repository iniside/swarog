//! The page templates: one minijinja environment, HTML autoescape on every template, and
//! the shell (sidebar, top bar, main area) taken from the portal mockups' common frame.

use std::collections::{BTreeSet, HashMap};

use minijinja::{context, AutoEscape, Environment, UndefinedBehavior, Value};
use serde::Serialize;

use crate::config::Config;
use crate::gateway::Gateway;
use crate::lore::RepositoryId;

/// The signed-in user as the shell shows them, with the CSRF token its sign-out form posts.
#[derive(Serialize)]
pub(crate) struct User {
    pub(crate) handle: String,
    pub(crate) initials: String,
    pub(crate) csrf: String,
    /// The inbox's unread count for the shell's bell; none when it could not be read. 0 and none draw no badge.
    pub(crate) unread: Option<i64>,
}

impl User {
    /// The user `handle` is, with the CSRF token their sign-out form posts.
    pub(crate) fn new(handle: &str, csrf: &str) -> Self {
        User { handle: handle.to_string(), initials: initials(handle), csrf: csrf.to_string(), unread: None }
    }

    /// The user with the inbox's unread count `unread` (none: unknown).
    pub(crate) fn with_unread(mut self, unread: Option<i64>) -> Self {
        self.unread = unread;
        self
    }
}

/// The first letter of each of `name`'s first two runs of letters, upper case.
pub(crate) fn initials(name: &str) -> String {
    name.split(|c: char| !c.is_alphabetic())
        .filter_map(|run| run.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

/// The most ids one `lore.users` call names, the op's own bound: an id past it shows as its prefix.
pub(crate) const USERS_CAP: usize = 256;

/// How many leading characters of a player id stand for an account `lore.users` did not name.
const ID_PREFIX: usize = 8;

/// Where one page reads the account names of the player ids it shows: `lore.users` on `repository`, as the user
/// whose access token is `bearer`. None when the page was opened with the anonymous client's token: the op takes a
/// player's token, so no call is made.
pub(crate) struct Accounts<'a> {
    pub(crate) gateway: &'a Gateway,
    pub(crate) bearer: Option<String>,
    pub(crate) repository: RepositoryId,
}

impl Accounts<'_> {
    /// The names of `ids`: one `lore.users` call for their distinct non-empty ones, the first [`USERS_CAP`]. With no
    /// bearer or no id there is no call; a failed call is logged and names no one, never failing the page.
    pub(crate) async fn names<'i>(&self, ids: impl IntoIterator<Item = &'i str>) -> Names {
        let ids: BTreeSet<&str> = ids.into_iter().filter(|id| !id.is_empty()).collect();
        let Some(bearer) = self.bearer.as_deref().filter(|_| !ids.is_empty()) else {
            return Names::default();
        };
        let ids: Vec<&str> = ids.into_iter().take(USERS_CAP).collect();
        match self.gateway.users(bearer, &self.repository, &ids).await {
            Ok(accounts) => Names(accounts.into_iter().map(|account| (account.id, account.handle)).collect()),
            Err(error) => {
                tracing::warn!("the account names of repository {} could not be read: {error}", self.repository.hex());
                Names::default()
            }
        }
    }
}

/// Account handles by player id, as one `lore.users` call answered.
#[derive(Default)]
pub(crate) struct Names(HashMap<String, String>);

impl Names {
    /// The handle of the player `id`, else the first [`ID_PREFIX`] characters of `id`.
    pub(crate) fn of(&self, id: &str) -> String {
        match self.0.get(id) {
            Some(handle) if !handle.is_empty() => handle.clone(),
            _ => id.chars().take(ID_PREFIX).collect(),
        }
    }
}

/// The compiled templates.
pub(crate) struct Views {
    env: Environment<'static>,
}

impl Views {
    /// Compiles every template; a template that does not compile fails startup. Every template
    /// sees `deployment`, the configured deployment name or none (rendered "—").
    pub(crate) fn new(deployment: Option<&str>) -> Result<Self, minijinja::Error> {
        let mut env = Environment::new();
        env.add_global("deployment", Value::from(deployment.map(str::to_string)));
        env.set_auto_escape_callback(|_| AutoEscape::Html);
        env.set_undefined_behavior(UndefinedBehavior::SemiStrict);
        env.add_template("shell.html", include_str!("templates/shell.html"))?;
        env.add_template("sign-in.html", include_str!("templates/sign-in.html"))?;
        for (name, source) in crate::pages::TEMPLATES {
            env.add_template(name, source)?;
        }
        Ok(Views { env })
    }

    /// The template `name` rendered over `page`, a serializable view model.
    pub(crate) fn render(&self, name: &str, page: &impl Serialize) -> Result<String, minijinja::Error> {
        self.env.get_template(name)?.render(page)
    }

    /// The sign-in page: its button signs in and returns to `return_to`, its banner shows `error`.
    pub(crate) fn sign_in(
        &self,
        config: &Config,
        error: Option<&str>,
        return_to: &str,
    ) -> Result<String, minijinja::Error> {
        let next: String = url::form_urlencoded::byte_serialize(return_to.as_bytes()).collect();
        let retry = format!("/login?next={next}");
        self.env.get_template("sign-in.html")?.render(context! {
            issuer_host => config.issuer.host_str().unwrap_or_default(),
            error,
            next => return_to,
            retry,
        })
    }
}
