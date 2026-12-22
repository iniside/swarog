//! The confirmation dialog primitive (plan D8). A page that asks "are you sure" links to itself with
//! `?confirm=<id>` ([`confirm_href`]); asked that way it renders the dialog open
//! ([`ConfirmDialog::new`]), so it works without script and a test sees it in the HTML. boot.js
//! turns the open dialog into a modal and opens a closed one from a `data-open` link. The dialog
//! posts its own form, with the CSRF field; the template is `confirm-dialog.html`, included as
//! `{% with dialog = ... %}{% include "confirm-dialog.html" %}{% endwith %}`.

use serde::Serialize;

/// The query key naming the dialog a page renders open.
pub(crate) const CONFIRM_KEY: &str = "confirm";

/// `href` with `?confirm=<id>` added (or `&confirm=<id>` when it already has a query), before any `#fragment`;
/// `id` is percent-encoded.
pub(crate) fn confirm_href(href: &str, id: &str) -> String {
    let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
    let (path, fragment) = match href.find('#') {
        Some(at) => href.split_at(at),
        None => (href, ""),
    };
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}{CONFIRM_KEY}={id}{fragment}")
}

/// A hidden input of the dialog's POST form.
#[derive(Serialize)]
pub(crate) struct ConfirmField {
    pub(crate) name: String,
    pub(crate) value: String,
}

/// The link inside the dialog that swaps it for another one ("Merge the other way"): it opens the dialog `id`
/// and closes this one; without script it follows `href` (the page asked for the other dialog).
#[derive(Serialize)]
pub(crate) struct ConfirmAlt {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) href: String,
}

/// The view model `confirm-dialog.html` renders.
#[derive(Serialize)]
pub(crate) struct ConfirmDialog {
    pub(crate) id: String,
    /// Rendered open: the page was asked for this dialog (`?confirm=<id>`).
    pub(crate) open: bool,
    pub(crate) title: String,
    pub(crate) body: String,
    /// Where the form posts.
    pub(crate) action: String,
    /// The page's own URL without `?confirm=`: the Cancel link, so a reload does not reopen the dialog.
    pub(crate) cancel: String,
    pub(crate) csrf: String,
    pub(crate) fields: Vec<ConfirmField>,
    pub(crate) submit_label: String,
    /// The submit button removes something.
    pub(crate) danger: bool,
    /// A link under the body that swaps this dialog for another.
    pub(crate) alt: Option<ConfirmAlt>,
}

/// The words and targets of a dialog.
pub(crate) struct ConfirmText<'a> {
    /// The page's own URL without `confirm`.
    pub(crate) cancel: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    /// Where the form posts.
    pub(crate) action: &'a str,
    pub(crate) csrf: &'a str,
    pub(crate) submit_label: &'a str,
}

impl ConfirmDialog {
    /// The dialog `id`, open when `requested` (the page's `confirm` query value) names it.
    pub(crate) fn new(id: &str, requested: Option<&str>, text: ConfirmText<'_>) -> Self {
        ConfirmDialog {
            id: id.to_string(),
            open: requested == Some(id),
            title: text.title.to_string(),
            body: text.body.to_string(),
            action: text.action.to_string(),
            cancel: text.cancel.to_string(),
            csrf: text.csrf.to_string(),
            fields: Vec::new(),
            submit_label: text.submit_label.to_string(),
            danger: false,
            alt: None,
        }
    }

    pub(crate) fn field(mut self, name: &str, value: &str) -> Self {
        self.fields.push(ConfirmField {
            name: name.to_string(),
            value: value.to_string(),
        });
        self
    }

    pub(crate) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Adds the link that swaps this dialog for the dialog `id` (whose trigger href is `href`).
    pub(crate) fn alt(mut self, id: &str, label: &str, href: &str) -> Self {
        self.alt = Some(ConfirmAlt {
            id: id.to_string(),
            label: label.to_string(),
            href: href.to_string(),
        });
        self
    }
}
