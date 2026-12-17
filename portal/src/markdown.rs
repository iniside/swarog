//! A folder's README.md as HTML (D9, D12 Q21): pulldown-cmark, raw HTML in the source escaped. A
//! relative link resolves against the README's folder and becomes the portal's own page of its
//! target: `/r/<id>/tree/<path>` when it ends with `/` (or names `.` or `..`), else
//! `/r/<id>/blob/<path>`, each segment percent-encoded as the browse routes read it; one that climbs
//! above the repository's root becomes plain text. An absolute (`/...`), scheme (`https:`,
//! `mailto:`), fragment-only or e-mail link stays as written, except a scheme that can run script
//! (`javascript:`, `vbscript:`, `data:`), which becomes `#`: a README is written by anyone with
//! write access. An image keeps its source: the blob route answers an HTML page, not the file's bytes.

use pulldown_cmark::{html, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::pages::encode_path;

/// `source`, the README of `folder` (empty at the root) of the repository whose pages are under
/// `repo_href` (`/r/<id>`), rendered to an HTML fragment; `on` is the query a link to the repository's pages keeps
/// (the page's branch), empty for none.
pub(crate) fn render(source: &str, repo_href: &str, on: &str, folder: &str) -> String {
    render_with(source, Some((repo_href, on, folder)))
}

/// `source` rendered to an HTML fragment without a repository context: raw HTML is escaped and
/// script schemes become `#`, while relative links stay as written.
pub(crate) fn render_plain(source: &str) -> String {
    render_with(source, None)
}

fn render_with(source: &str, repo: Option<(&str, &str, &str)>) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    // A link dropped to plain text drops its end too; CommonMark links do not nest.
    let mut dropped = false;
    let events = Parser::new_ext(source, options).filter_map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            // An e-mail autolink's destination is the bare address; the writer adds `mailto:`.
            let dest_url = match (link_type, repo) {
                (LinkType::Email, _) => Some(dest_url),
                (_, Some((repo_href, on, folder))) => target(safe(dest_url), repo_href, on, folder),
                (_, None) => Some(safe(dest_url)),
            };
            match dest_url {
                Some(dest_url) => Some(Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                })),
                None => {
                    dropped = true;
                    None
                }
            }
        }
        Event::End(TagEnd::Link) if dropped => {
            dropped = false;
            None
        }
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Some(Event::Start(Tag::Image {
            link_type,
            dest_url: safe(dest_url),
            title,
            id,
        })),
        other => Some(other),
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

/// The scheme of `dest`, lower-cased, when it has one: the text before its first `:`, read as a
/// browser reads it (whitespace and control characters skipped), with no `/`, `?` or `#` in it.
fn scheme(dest: &str) -> Option<String> {
    let scheme: String = dest
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .take_while(|c| *c != ':')
        .collect::<String>()
        .to_ascii_lowercase();
    (dest.contains(':') && !scheme.contains(['/', '?', '#'])).then_some(scheme)
}

/// `dest`, or `#` when its scheme is one that runs script.
fn safe(dest: CowStr<'_>) -> CowStr<'_> {
    match scheme(&dest) {
        Some(scheme) if matches!(scheme.as_str(), "javascript" | "vbscript" | "data") => CowStr::Borrowed("#"),
        _ => dest,
    }
}

/// Where a link to `dest` goes: a relative destination resolved against `folder` as the portal's
/// page of its target, its query dropped and its fragment kept; `None` when it climbs above the
/// root; an empty, absolute, scheme or fragment-only destination as written. A folder named without a
/// trailing `/` goes to its `/blob/` page, which redirects to the folder's.
fn target<'a>(dest: CowStr<'a>, repo_href: &str, on: &str, folder: &str) -> Option<CowStr<'a>> {
    if dest.starts_with(['#', '/', '\\', '?']) || dest.is_empty() || scheme(&dest).is_some() {
        return Some(dest);
    }
    let (path, fragment) = dest.split_at(dest.find('#').unwrap_or(dest.len()));
    let path = decode(path.split_once('?').map_or(path, |(path, _)| path));
    let mut segments: Vec<&str> = folder.split('/').filter(|s| !s.is_empty()).collect();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    let folder_link = path.ends_with('/') || matches!(path.rsplit('/').next(), Some("." | ".."));
    let joined = segments.join("/");
    let href = if joined.is_empty() {
        format!("{repo_href}{on}{fragment}")
    } else {
        let route = if folder_link { "tree" } else { "blob" };
        format!("{repo_href}/{route}/{}{on}{fragment}", encode_path(&joined))
    };
    Some(CowStr::from(href))
}

/// `path` with its percent-escapes decoded (a `%` not followed by two hex digits stays), so a
/// segment is encoded once by [`encode_path`]; bytes that are not UTF-8 become U+FFFD.
fn decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex
            .filter(|_| bytes[at] == b'%')
            .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{render, render_plain};

    const REPO: &str = "/r/0123";

    #[test]
    fn raw_html_is_escaped_and_script_links_are_neutralised() {
        let source = "# Title\n\n<script>alert(1)</script>\n\n\
                      [x](javascript:alert(1)) [y](https://a.example/p) [z](docs/a.md)\n";
        let page = render(source, REPO, "", "");
        assert!(page.contains("<h1>Title</h1>"), "{page}");
        assert!(!page.contains("<script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"), "{page}");
        assert!(page.contains("href=\"#\""), "{page}");
        assert!(page.contains("href=\"https://a.example/p\""), "{page}");
        assert!(page.contains("href=\"/r/0123/blob/docs/a.md\""), "{page}");
    }

    #[test]
    fn every_spelling_of_a_script_scheme_is_neutralised() {
        let sources = [
            "[a](JaVaScRiPt:alert(1))",
            "[a](&#x6A;avascript:alert(1))",
            "[a](javascript&colon;alert(1))",
            "[a](<java\tscript:alert(1)>)",
            "[a](java&#9;script:alert(1))",
            "[a](&#x1;javascript:alert(1))",
            "[a](vbscript:msgbox(1))",
            "<javascript:alert(1)>",
        ];
        for source in sources {
            let page = render(source, REPO, "", "docs");
            assert!(page.contains("href=\"#\""), "{source}: {page}");
            assert_eq!(page.matches("href=").count(), 1, "{source}: {page}");
        }
        let page = render("![i](data:image/svg+xml;base64,PHN2Zz4=)", REPO, "", "docs");
        assert!(page.contains("src=\"#\"") && !page.contains("data:"), "{page}");
    }

    #[test]
    fn a_relative_link_resolves_against_the_readmes_folder_to_the_portals_page() {
        let cases = [
            ("setup.md", "/r/0123/blob/docs/guide/setup.md"),
            ("./setup.md#install", "/r/0123/blob/docs/guide/setup.md#install"),
            ("../x", "/r/0123/blob/docs/x"),
            ("img/", "/r/0123/tree/docs/guide/img"),
            ("..", "/r/0123/tree/docs"),
            ("../../", "/r/0123"),
            ("a/../b.md?plain=1", "/r/0123/blob/docs/guide/b.md"),
            ("<my file.md>", "/r/0123/blob/docs/guide/my%20file.md"),
            ("my%20file.md", "/r/0123/blob/docs/guide/my%20file.md"),
            ("\u{fc}ber.md", "/r/0123/blob/docs/guide/%C3%BCber.md"),
            ("100%.md", "/r/0123/blob/docs/guide/100%25.md"),
        ];
        for (dest, href) in cases {
            let page = render(&format!("[l]({dest})"), REPO, "", "docs/guide");
            assert!(page.contains(&format!("href=\"{href}\"")), "{dest}: {page}");
        }
        let page = render("[l](a.md)", REPO, "", "");
        assert!(page.contains("href=\"/r/0123/blob/a.md\""), "{page}");
    }

    #[test]
    fn a_relative_link_keeps_the_pages_branch_before_its_fragment() {
        let on = "?branch=feat%2Fa%26b";
        let page = render(
            "[l](./setup.md#install) [r](../../) [w](https://a.example/p)",
            REPO,
            on,
            "docs/guide",
        );
        assert!(
            page.contains("href=\"/r/0123/blob/docs/guide/setup.md?branch=feat%2Fa%26b#install\""),
            "{page}"
        );
        assert!(page.contains("href=\"/r/0123?branch=feat%2Fa%26b\""), "{page}");
        assert!(page.contains("href=\"https://a.example/p\""), "{page}");
    }

    #[test]
    fn a_link_above_the_root_is_plain_text_and_other_links_stay_as_written() {
        for (dest, folder) in [("../x.md", ""), ("../../../x.md", "docs/guide"), ("a/../../..", "docs")] {
            let page = render(&format!("see [the *x*]({dest}) here"), REPO, "", folder);
            assert!(!page.contains("href") && !page.contains("<a"), "{dest}: {page}");
            assert!(page.contains("see the <em>x</em> here"), "{dest}: {page}");
        }
        for dest in [
            "/abs/x.md",
            "https://a.example/x",
            "mailto:a@b.example",
            "#top",
            "?q=1",
            "HTTP://a.example",
        ] {
            let page = render(&format!("[l]({dest})"), REPO, "", "docs");
            assert!(page.contains(&format!("href=\"{dest}\"")), "{dest}: {page}");
        }
        let page = render("<a@b.example>", REPO, "", "docs");
        assert!(page.contains("href=\"mailto:a@b.example\""), "{page}");
        // The blob route answers a page, not the bytes: an image keeps its source.
        let page = render("![i](pic.png) [![i](pic.png)](../y/)", REPO, "", "docs");
        assert!(
            page.matches("src=\"pic.png\"").count() == 2 && page.contains("href=\"/r/0123/tree/y\""),
            "{page}"
        );
    }

    #[test]
    fn plain_mode_escapes_html_neutralises_scripts_and_leaves_relative_links_untouched() {
        let source = "# Heading\n\n<script>alert(1)</script> <b>bold</b>\n\n\
                      [rel](docs/guide.md) [up](../other.md#sec) [abs](https://a.example/p) \
                      [js](javascript:alert(1)) [mix](JaVaScRiPt:alert(1)) \
                      ![bad](data:image/svg+xml;base64,PHN2Zz4=) ![ok](img/a.png)\n";
        let page = render_plain(source);
        assert!(page.contains("<h1>Heading</h1>"), "{page}");
        assert!(!page.contains("<script>") && !page.contains("<b>"), "{page}");
        assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{page}");
        assert!(page.contains("&lt;b&gt;bold&lt;/b&gt;"), "{page}");
        assert!(page.contains("href=\"docs/guide.md\""), "{page}");
        assert!(page.contains("href=\"../other.md#sec\""), "{page}");
        assert!(!page.contains("/blob/") && !page.contains("/tree/"), "{page}");
        assert!(page.contains("href=\"https://a.example/p\""), "{page}");
        assert_eq!(page.matches("href=\"#\"").count(), 2, "{page}");
        assert!(page.contains("src=\"#\"") && !page.contains("data:"), "{page}");
        assert!(page.contains("src=\"img/a.png\""), "{page}");
    }
}
