//! The page templates: one minijinja environment, HTML autoescape on every template, and
//! the shell (sidebar, top bar, main area) taken from the portal mockups' common frame.

use minijinja::{context, AutoEscape, Environment, UndefinedBehavior};

/// The compiled templates.
pub(crate) struct Views {
    env: Environment<'static>,
}

impl Views {
    /// Compiles every template; a template that does not compile fails startup.
    pub(crate) fn new() -> Result<Self, minijinja::Error> {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| AutoEscape::Html);
        env.set_undefined_behavior(UndefinedBehavior::SemiStrict);
        env.add_template("shell.html", include_str!("templates/shell.html"))?;
        Ok(Views { env })
    }

    /// The shell with `title` as its page title and current crumb, and an empty main area.
    pub(crate) fn shell(&self, title: &str) -> Result<String, minijinja::Error> {
        self.env.get_template("shell.html")?.render(context! { title })
    }
}
