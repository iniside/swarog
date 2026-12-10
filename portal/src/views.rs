//! The page templates: one minijinja environment, HTML autoescape on every template, and
//! the shell (sidebar, top bar, main area) taken from the portal mockups' common frame.

use minijinja::{context, AutoEscape, Environment, UndefinedBehavior, Value};
use serde::Serialize;

use crate::config::Config;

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
