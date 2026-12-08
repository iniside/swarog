//! A folder's README.md as HTML (D9): pulldown-cmark, raw HTML in the source escaped, links not
//! rewritten. The one exception is a destination whose scheme can run script (`javascript:`,
//! `vbscript:`, `data:`), which becomes `#`: a README is written by anyone with write access.

use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag};

/// `source` rendered to an HTML fragment.
pub(crate) fn render(source: &str) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let events = Parser::new_ext(source, options).map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            Event::Start(Tag::Link { link_type, dest_url: safe(dest_url), title, id })
        }
        Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
            Event::Start(Tag::Image { link_type, dest_url: safe(dest_url), title, id })
        }
        other => other,
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

/// `dest`, or `#` when its scheme is one that runs script.
fn safe(dest: CowStr<'_>) -> CowStr<'_> {
    let scheme: String = dest
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .take_while(|c| *c != ':')
        .collect::<String>()
        .to_ascii_lowercase();
    let has_scheme = dest.contains(':') && !scheme.contains(['/', '?', '#']);
    if has_scheme && matches!(scheme.as_str(), "javascript" | "vbscript" | "data") {
        CowStr::Borrowed("#")
    } else {
        dest
    }
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn raw_html_is_escaped_and_script_links_are_neutralised() {
        let source = "# Title\n\n<script>alert(1)</script>\n\n\
                      [x](javascript:alert(1)) [y](https://a.example/p) [z](docs/a.md)\n";
        let page = render(source);
        assert!(page.contains("<h1>Title</h1>"), "{page}");
        assert!(!page.contains("<script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"), "{page}");
        assert!(page.contains("href=\"#\""), "{page}");
        assert!(page.contains("href=\"https://a.example/p\""), "{page}");
        assert!(page.contains("href=\"docs/a.md\""), "{page}");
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
            let page = render(source);
            assert!(page.contains("href=\"#\""), "{source}: {page}");
            assert_eq!(page.matches("href=").count(), 1, "{source}: {page}");
        }
        let page = render("![i](data:image/svg+xml;base64,PHN2Zz4=)");
        assert!(page.contains("src=\"#\"") && !page.contains("data:"), "{page}");
    }
}
