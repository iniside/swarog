//! The confirmation dialog primitive: the template renders open when the page asked for it, with its POST
//! form and CSRF field, and closed otherwise; the trigger link is the page's own `?confirm=<id>`.

use crate::confirm_dialog::{confirm_href, ConfirmDialog, ConfirmText};
use crate::views::Views;

fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

/// The dialog partial rendered directly with a `dialog` variable.
fn render(dialog: &ConfirmDialog) -> String {
    let views = Views::new(None).unwrap();
    views
        .render("confirm-dialog.html", &minijinja::context! { dialog })
        .unwrap()
}

fn dialog(requested: Option<&str>) -> ConfirmDialog {
    ConfirmDialog::new(
        "merge-1-2",
        requested,
        ConfirmText {
            cancel: "/r/abc/duplicates?page=2",
            title: "Merge these two items?",
            body: "ASH-1 absorbs ASH-2.",
            action: "/r/abc/settings/tracker/duplicates/merge",
            csrf: "tok-csrf",
            submit_label: "Merge",
        },
    )
    .field("pair", "1-2")
}

#[test]
fn the_dialog_asked_for_renders_open_with_its_post_form_and_csrf() {
    let html = render(&dialog(Some("merge-1-2")));
    assert!(html.contains("<dialog class=\"modal\" id=\"merge-1-2\""), "{html}");
    assert!(html.contains(" open data-opened=\"1\""), "{html}");
    assert!(html.contains("method=\"post\""), "{html}");
    assert!(
        html.contains(&format!(
            "action=\"{}\"",
            escaped("/r/abc/settings/tracker/duplicates/merge")
        )),
        "{html}"
    );
    assert!(html.contains("name=\"csrf\" value=\"tok-csrf\""), "{html}");
    assert!(html.contains("name=\"pair\" value=\"1-2\""), "{html}");
    assert!(html.contains("Merge these two items?"), "{html}");
    assert!(!html.contains("formmethod"), "{html}");
}

#[test]
fn cancel_is_a_link_to_the_page_without_confirm() {
    let html = render(&dialog(Some("merge-1-2")));
    assert!(
        html.contains(&format!(
            "<a class=\"btn\" href=\"{}\" data-close>Cancel</a>",
            escaped("/r/abc/duplicates?page=2")
        )),
        "{html}"
    );
    assert!(!html.contains("confirm="), "{html}");
}

#[test]
fn a_dialog_nobody_asked_for_renders_closed() {
    for requested in [None, Some("merge-3-4")] {
        let html = render(&dialog(requested));
        assert!(html.contains("<dialog class=\"modal\" id=\"merge-1-2\""), "{html}");
        assert!(!html.contains(" open"), "{html}");
        assert!(!html.contains("data-opened"), "{html}");
    }
}

#[test]
fn the_trigger_href_adds_confirm_to_the_page_and_encodes_the_id() {
    assert_eq!(
        confirm_href("/r/abc/duplicates", "merge-1-2"),
        "/r/abc/duplicates?confirm=merge-1-2"
    );
    assert_eq!(confirm_href("/p#x", "m"), "/p?confirm=m#x");
    assert_eq!(confirm_href("/p?a=1#x", "m"), "/p?a=1&confirm=m#x");
    assert_eq!(
        confirm_href("/r/abc/duplicates?page=2", "a b&c"),
        "/r/abc/duplicates?page=2&confirm=a+b%26c"
    );
}

#[test]
fn the_dialog_text_is_escaped() {
    let mut d = dialog(Some("merge-1-2"));
    d.title = "<script>alert(1)</script>".to_string();
    let html = render(&d);
    assert!(!html.contains("<script>"), "{html}");
}
