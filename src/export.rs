//! A note as a web page, to share or to print as a PDF from the browser.

use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, html};

pub fn html(title: &str, markdown: &str) -> String {
    // The editor draws task boxes itself; a page needs them as checkboxes.
    let options = crate::markdown::OPTIONS | Options::ENABLE_TASKLISTS;
    let events = Parser::new_ext(markdown, options).map(|event| match event {
        Event::InlineMath(tex) | Event::DisplayMath(tex) => Event::Text(crate::math::unicode(&tex).into()),
        // Wiki links lead to the other notes' files, next to this page.
        Event::Start(Tag::Link { link_type: LinkType::WikiLink { has_pothole }, dest_url, title, id }) => {
            let dest = format!("{}.md", dest_url.split('#').next().unwrap_or_default()).replace(' ', "%20");
            Event::Start(Tag::Link { link_type: LinkType::WikiLink { has_pothole }, dest_url: CowStr::from(dest), title, id })
        }
        event => event,
    });
    let mut body = String::new();
    html::push_html(&mut body, events);
    let escaped = title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{escaped}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n{body}</body>\n</html>\n"
    )
}

const STYLE: &str = "body{max-width:720px;margin:48px auto;padding:0 20px;font:16px/1.7 system-ui,sans-serif;color:#222}\
img{max-width:100%}pre,code{font-family:ui-monospace,monospace;font-size:14px}pre{background:#f5f5f7;padding:12px;border-radius:8px;overflow:auto}\
:not(pre)>code{background:#f0f0f3;padding:1px 4px;border-radius:4px}blockquote{margin:0;padding:4px 16px;border-left:3px solid #8a7ff0;background:#f6f5ff}\
table{border-collapse:collapse}th,td{border:1px solid #ddd;padding:4px 10px}a{color:#5a46d6}\
@media (prefers-color-scheme:dark){body{background:#1b1b22;color:#dcdae5}pre,:not(pre)>code{background:#26262f}blockquote{background:#23212e}a{color:#bba6ff}th,td{border-color:#3a3a46}}";

#[cfg(test)]
mod tests {
    #[test]
    fn notes_become_pages() {
        let page = super::html("A <b>", "# Hi\n\n$x^2$ and [[My note|it]]\n\n- [x] done");
        assert!(page.contains("<title>A &lt;b&gt;</title>"));
        assert!(page.contains("<h1>Hi</h1>"));
        assert!(page.contains("<p>x² and <a href=\"My%20note.md\">it</a></p>"), "{page}");
        assert!(page.contains("checked"));
    }
}
