//! A note as a web page to share, or as a PDF printed from that page.

use pulldown_cmark::{CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, html};
use std::{io::ErrorKind, path::Path};

/// Browsers that print a page to PDF from the command line; Firefox can't.
// shortcut: Linux command names only, add macOS/Windows app paths when Noted ships there.
const BROWSERS: [&str; 8] = [
    "chromium",
    "chromium-browser",
    "google-chrome-stable",
    "google-chrome",
    "brave",
    "brave-browser",
    "microsoft-edge-stable",
    "vivaldi-stable",
];

/// Prints `page` to `out` with a headless Chromium. Relative image paths resolve against `folder`.
pub async fn pdf(page: String, folder: &Path, out: &Path) -> Result<(), String> {
    let base = format!("<head>\n<base href=\"{}/\">", file_url(folder));
    let source = std::env::temp_dir().join(format!("noted-export-{}.html", std::process::id()));
    std::fs::write(&source, page.replacen("<head>", &base, 1)).map_err(|error| error.to_string())?;
    // Chrome can leave a file it was asked to replace when printing fails, so only a fresh file counts.
    std::fs::remove_file(out).ok();
    let mut result = Err("PDF export needs Chromium or Google Chrome. Export as HTML and print it from your browser instead.".to_string());
    for browser in BROWSERS {
        let output = async_process::Command::new(browser)
            .args(["--headless", "--disable-gpu", "--no-pdf-header-footer"])
            .arg(format!("--print-to-pdf={}", out.display()))
            .arg(file_url(&source))
            .output()
            .await;
        match output {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => result = Err(format!("{browser}: {error}")),
            Ok(_) if out.exists() => result = Ok(()),
            Ok(output) => {
                let error = String::from_utf8_lossy(&output.stderr);
                result = Err(format!("{browser}: {}", error.lines().last().unwrap_or("printed nothing")));
            }
        }
        break;
    }
    std::fs::remove_file(&source).ok();
    result
}

/// A `file://` URL for an absolute path, every byte a URL could misread percent-encoded.
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

pub fn html(title: &str, markdown: &str) -> String {
    // The editor draws task boxes itself; a page needs them as checkboxes.
    let options = crate::markdown::OPTIONS | Options::ENABLE_TASKLISTS;
    // The source of the mermaid block being read, drawn as a picture where it ends.
    let mut mermaid: Option<String> = None;
    let events = Parser::new_ext(markdown, options).filter_map(|event| Some(match event {
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang))) if lang.trim() == "mermaid" => {
            mermaid = Some(String::new());
            return None;
        }
        Event::Text(text) if mermaid.is_some() => {
            mermaid.as_mut()?.push_str(&text);
            return None;
        }
        Event::End(TagEnd::CodeBlock) if mermaid.is_some() => {
            let src = mermaid.take()?;
            let shown = crate::diagram::svg(&src).unwrap_or_else(|| format!("<pre><code>{}</code></pre>", escape(&src)));
            Event::Html(format!("<figure>{shown}</figure>\n").into())
        }
        Event::InlineMath(tex) | Event::DisplayMath(tex) => Event::Text(crate::math::unicode(&tex).into()),
        // Wiki links lead to the other notes' files, next to this page.
        Event::Start(Tag::Link { link_type: LinkType::WikiLink { has_pothole }, dest_url, title, id }) => {
            let dest = format!("{}.md", dest_url.split('#').next().unwrap_or_default()).replace(' ', "%20");
            Event::Start(Tag::Link { link_type: LinkType::WikiLink { has_pothole }, dest_url: CowStr::from(dest), title, id })
        }
        event => event,
    }));
    let mut body = String::new();
    html::push_html(&mut body, events);
    let escaped = escape(title);
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{escaped}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n{body}</body>\n</html>\n"
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

const STYLE: &str = "body{max-width:720px;margin:48px auto;padding:0 20px;font:16px/1.7 system-ui,sans-serif;color:#222}\
img,figure svg{max-width:100%;height:auto}figure{margin:16px 0;text-align:center}pre,code{font-family:ui-monospace,monospace;font-size:14px}pre{background:#f5f5f7;padding:12px;border-radius:8px;overflow:auto}\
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

    #[test]
    fn mermaid_blocks_become_pictures() {
        let page = super::html("D", "```mermaid\nflowchart LR\n  A --> B\n```\n\n```mermaid\nnot a <diagram>\n```\n");
        assert_eq!(page.matches("<figure><svg").count(), 1, "{page}");
        assert!(page.contains("<figure><pre><code>not a &lt;diagram&gt;\n</code></pre></figure>"), "{page}");
    }

    #[test]
    fn paths_become_file_urls() {
        let url = super::file_url(std::path::Path::new("/home/a b/#1?/Ü.html"));
        assert_eq!(url, "file:///home/a%20b/%231%3F/%C3%9C.html");
    }
}
