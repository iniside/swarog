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
}

impl User {
    /// The first letter of each of the handle's first two runs of letters, upper case.
    pub(crate) fn new(handle: &str, csrf: &str) -> Self {
        let initials = handle
            .split(|c: char| !c.is_alphabetic())
            .filter_map(|run| run.chars().next())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect();
        User { handle: handle.to_string(), initials, csrf: csrf.to_string() }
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
        Ok(Views { env })
    }

    /// The shell with `title` as its page title and current crumb, `user` in its sidebar and
    /// top bar, and an empty main area.
    pub(crate) fn shell(&self, title: &str, user: Option<&User>) -> Result<String, minijinja::Error> {
        self.env.get_template("shell.html")?.render(context! { title, user })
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
