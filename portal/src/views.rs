//! The page templates: one minijinja environment, HTML autoescape on every template, and
//! the shell (sidebar, top bar, main area) taken from the portal mockups' common frame.

use std::collections::{BTreeSet, HashMap};

use minijinja::{context, AutoEscape, Environment, UndefinedBehavior, Value};
use serde::Serialize;

use crate::config::Config;
use crate::gateway::Gateway;
use crate::lore::RepositoryId;
use crate::pages::Failure;
use crate::shell::ShellCounts;

/// The signed-in user as the shell shows them, with the CSRF token its sign-out form posts.
#[derive(Serialize)]
pub(crate) struct User {
    pub(crate) handle: String,
    pub(crate) profile_name: Option<String>,
    pub(crate) initials: String,
    pub(crate) csrf: String,
    /// The inbox's unread count for the shell's bell; none when it could not be read. 0 and none draw no badge.
    pub(crate) unread: Option<i64>,
    /// The bell's popover: the newest unread notifications. None draws the bell as a plain link to the notifications
    /// page (a failed read, or the notifications page itself).
    pub(crate) bell: Option<Bell>,
    /// The sidebar's Review requested, Mine and My locks badges.
    pub(crate) counts: ShellCounts,
}

/// The shell bell's popover: up to [`BELL_ROWS`] unread notifications, newest first.
#[derive(Serialize)]
pub(crate) struct Bell {
    pub(crate) rows: Vec<BellRow>,
    /// The newest row's position, the `up_to` of the popover's Mark all as read; empty when there is no row.
    pub(crate) newest: String,
}

/// How many unread notifications the bell's popover lists.
pub(crate) const BELL_ROWS: i64 = 4;

/// One line of the bell's popover.
#[derive(Serialize)]
pub(crate) struct BellRow {
    /// A watched repository's name; empty on other rows.
    pub(crate) repository: String,
    /// The notification's kind, which picks its icon.
    pub(crate) kind: String,
    /// The icon's tone: `info`, `accent`, `ok`, `warn` or empty.
    pub(crate) tone: &'static str,
    pub(crate) actor: String,
    /// What happened, after the actor.
    pub(crate) verb: String,
    /// The merge request's number, 0 for none.
    pub(crate) number: i64,
    /// "3 h ago"; empty when the module sent no time.
    pub(crate) when: String,
}

impl User {
    /// The user `handle` is, with the CSRF token their sign-out form posts.
    pub(crate) fn new(handle: &str, csrf: &str) -> Self {
        User {
            handle: handle.to_string(),
            profile_name: None,
            initials: initials(handle),
            csrf: csrf.to_string(),
            unread: None,
            bell: None,
            counts: ShellCounts::default(),
        }
    }

    /// The user with an optional profile display name shown above the handle in the sidebar foot.
    pub(crate) fn with_profile_name(mut self, profile_name: Option<String>) -> Self {
        self.profile_name = profile_name.filter(|name| !name.is_empty());
        self
    }

    /// The user with the inbox's unread count `unread` (none: unknown).
    pub(crate) fn with_unread(mut self, unread: Option<i64>) -> Self {
        self.unread = unread;
        self
    }

    /// The user with the sidebar's counts `counts`.
    pub(crate) fn with_counts(mut self, counts: ShellCounts) -> Self {
        self.counts = counts;
        self
    }

    /// The user with the bell's popover `bell` (none: the bell is a plain link).
    pub(crate) fn with_bell(mut self, bell: Option<Bell>) -> Self {
        self.bell = bell;
        self
    }
}

/// The first letter of each of `name`'s first two runs of letters, upper case; "?" for [`UNKNOWN_USER`], whose
/// letters are no one's initials.
pub(crate) fn initials(name: &str) -> String {
    if name == UNKNOWN_USER {
        return "?".to_string();
    }
    name.split(|c: char| !c.is_alphabetic())
        .filter_map(|run| run.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

/// The most ids one `lorehub.users` or `lorehub.publicUsers` call names, the ops' own bound: an id past it shows as
/// [`UNKNOWN_USER`].
pub(crate) const USERS_CAP: usize = 256;

/// What a page shows for an account the call did not name: never the id, nor any part of it.
pub(crate) const UNKNOWN_USER: &str = "unknown user";

/// Where one page reads the account names of the user ids it shows: `lorehub.users` on `repository`, as the user
/// whose access token is `bearer`; with no bearer the page was opened publicly, and `lorehub.publicUsers` names them.
pub(crate) struct Accounts<'a> {
    pub(crate) gateway: &'a Gateway,
    pub(crate) bearer: Option<String>,
    pub(crate) repository: RepositoryId,
}

impl Accounts<'_> {
    /// The names of `ids`: one `lorehub.users` call (`lorehub.publicUsers` with no bearer) for their distinct
    /// non-empty ones, the first [`USERS_CAP`]. With no id there is no call; a failed call names no one and marks the
    /// page partial, never failing it.
    pub(crate) async fn names<'i>(&self, ids: impl IntoIterator<Item = &'i str>) -> Names {
        let ids: BTreeSet<&str> = ids.into_iter().filter(|id| !id.is_empty()).collect();
        if ids.is_empty() {
            return Names::default();
        }
        let ids: Vec<&str> = ids.into_iter().take(USERS_CAP).collect();
        let named = match self.bearer.as_deref() {
            Some(bearer) => self
                .gateway
                .users(bearer, &self.repository, &ids)
                .await
                .map(|accounts| {
                    accounts
                        .into_iter()
                        .map(|account| (account.id, account.handle))
                        .collect()
                }),
            None => self
                .gateway
                .public_users(&self.repository, &ids)
                .await
                .map(|handles| ids.iter().map(|id| id.to_string()).zip(handles).collect()),
        };
        match named {
            Ok(named) => Names(named),
            Err(error) => {
                crate::read_budget::failed(
                    &format!("the account names of repository {}", self.repository.hex()),
                    &error,
                );
                Names::default()
            }
        }
    }
}

/// Account handles by user id, as one `lorehub.users` or `lorehub.publicUsers` call answered.
#[derive(Default)]
pub(crate) struct Names(HashMap<String, String>);

impl Names {
    /// The handle of the user `id`, else [`UNKNOWN_USER`]: a failed call marked the page partial ([`Accounts::names`]),
    /// a user a good answer left out does not.
    pub(crate) fn of(&self, id: &str) -> String {
        self.handle(id).unwrap_or(UNKNOWN_USER).to_string()
    }

    /// The handle of the user `id`; none when the call did not name them.
    pub(crate) fn handle(&self, id: &str) -> Option<&str> {
        self.0.get(id).map(String::as_str).filter(|handle| !handle.is_empty())
    }
}

#[cfg(test)]
impl Names {
    /// The names one `lorehub.users` call answered with `pairs` of user id and handle.
    pub(crate) fn answered(pairs: &[(&str, &str)]) -> Self {
        Names(
            pairs
                .iter()
                .map(|(id, handle)| (id.to_string(), handle.to_string()))
                .collect(),
        )
    }
}

/// The compiled templates.
pub(crate) struct Views {
    env: Environment<'static>,
}

impl Views {
    /// Compiles every template; a template that does not compile fails startup. Every template
    /// sees `deployment`, the configured deployment name or none (rendered "—"), and `partial()`, a page a read left
    /// partial with its Retry target (none for a POST) or none ([`crate::request_id::partial_retry`]), read as the page renders, after
    /// every read it awaited.
    pub(crate) fn new(deployment: Option<&str>) -> Result<Self, minijinja::Error> {
        let mut env = Environment::new();
        env.add_global("deployment", Value::from(deployment.map(str::to_string)));
        env.add_function("partial", || Value::from_serialize(crate::request_id::partial_retry()));
        env.set_auto_escape_callback(|_| AutoEscape::Html);
        env.set_undefined_behavior(UndefinedBehavior::SemiStrict);
        env.add_template("shell.html", include_str!("templates/shell.html"))?;
        env.add_template("retry-form.html", include_str!("templates/retry-form.html"))?;
        env.add_template("confirm-dialog.html", include_str!("templates/confirm-dialog.html"))?;
        env.add_template("sign-in.html", include_str!("templates/sign-in.html"))?;
        env.add_template(
            "finishing-sign-in.html",
            include_str!("templates/finishing-sign-in.html"),
        )?;
        env.add_template("profile.html", include_str!("templates/profile.html"))?;
        for (name, source) in crate::pages::TEMPLATES
            .iter()
            .chain(&crate::tracker_pages::TEMPLATES)
            .chain(&crate::tracker_items_pages::TEMPLATES)
            .chain(&crate::tracker_item_detail::TEMPLATES)
            .chain(&crate::tracker_settings_pages::TEMPLATES)
            .chain(&crate::tracker_duplicates_pages::TEMPLATES)
            .chain(&crate::webhooks_pages::TEMPLATES)
            .chain(&crate::tracker_docs_pages::TEMPLATES)
            .chain(&crate::tracker_roadmap_pages::TEMPLATES)
            .chain(&crate::tracker_roadmap_detail::TEMPLATES)
            .chain(&crate::tracker_roadmap_forms::TEMPLATES)
            .chain(&crate::tracker_milestone_pages::TEMPLATES)
        {
            env.add_template(name, source)?;
        }
        Ok(Views { env })
    }

    /// These templates without `name`, so a page rendering it fails.
    #[cfg(test)]
    pub(crate) fn without(mut self, name: &str) -> Self {
        self.env.remove_template(name);
        self
    }

    /// The template `name` rendered over `page`, a serializable view model.
    pub(crate) fn render(&self, name: &str, page: &impl Serialize) -> Result<String, minijinja::Error> {
        self.env.get_template(name)?.render(page)
    }

    /// The sign-in page: its button signs in and returns to `return_to`, its banner shows `error` and, for a 5xx
    /// answer, `failure`'s status code and request id.
    pub(crate) fn sign_in(
        &self,
        config: &Config,
        error: Option<&str>,
        failure: Option<&Failure>,
        return_to: &str,
    ) -> Result<String, minijinja::Error> {
        let next: String = url::form_urlencoded::byte_serialize(return_to.as_bytes()).collect();
        let retry = format!("/login?next={next}");
        self.env.get_template("sign-in.html")?.render(context! {
            issuer_host => config.issuer.host_str().unwrap_or_default(),
            error,
            failure,
            next => return_to,
            retry,
            title => sign_in_title(config),
        })
    }

    /// The page a finished sign-in answers: it moves on to `return_to` by a meta refresh and a plain
    /// link (no script), naming `handle` and the readable `target` when there is one.
    pub(crate) fn finishing_sign_in(
        &self,
        handle: &str,
        return_to: &str,
        target: Option<&str>,
    ) -> Result<String, minijinja::Error> {
        self.env
            .get_template("finishing-sign-in.html")?
            .render(context! { handle, return_to, target })
    }
}

/// What the sign-in heading signs in to: the display name, else the deployment name, else "Lore".
fn sign_in_title(config: &Config) -> &str {
    config
        .display_name
        .as_deref()
        .or(config.deployment_name.as_deref())
        .unwrap_or("Lore")
}
