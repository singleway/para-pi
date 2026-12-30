//! Resolve saved project styles without giving a document filesystem or network access.
use super::document_asset_path;
use html5ever::tokenizer::{
    BufferQueue, StartTag, Tag, Token, TokenSink, TokenSinkResult, Tokenizer,
    states::RawKind::{Rawtext, Rcdata, ScriptData},
};
use work_core::api::PROJECT_TEXT_MAX_BYTES;

// Bound the number of node reads. Inline additions share one text file's budget,
// leaving the other half of the native document limit for the original HTML.
const MAX_LINKS: usize = 16;

pub(super) struct Link {
    after: usize,
    pub path: String,
    media: String,
}

struct Links<'a> {
    document: &'a str,
    offset: usize,
    template_depth: usize,
    items: Vec<Link>,
}

impl Links<'_> {
    fn stylesheet(&self, tag: &Tag) -> Option<Link> {
        let attr = |key: &str| {
            tag.attrs
                .iter()
                .find(|a| a.name.local.as_ref() == key)
                .map(|a| &*a.value)
        };
        if !attr("rel")?.trim().eq_ignore_ascii_case("stylesheet")
            || attr("disabled").is_some()
            || attr("integrity").is_some()
            || attr("type").is_some_and(|t| !t.is_empty() && !t.eq_ignore_ascii_case("text/css"))
        {
            return None;
        }
        let path = document_asset_path(self.document, attr("href")?.trim())?;
        if super::extension(&path)? != "css" {
            return None;
        }
        let media = attr("media")
            .unwrap_or_default()
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;");
        Some(Link {
            after: self.offset,
            path,
            media,
        })
    }
}

impl TokenSink for Links<'_> {
    type Handle = ();

    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        use TokenSinkResult::{Continue, Plaintext, RawData};
        let Token::TagToken(tag) = token else {
            return Continue;
        };
        if tag.kind != StartTag {
            if tag.name.as_ref() == "template" {
                self.template_depth = self.template_depth.saturating_sub(1);
            }
            return Continue;
        }
        match tag.name.as_ref() {
            "script" => return RawData(ScriptData),
            "title" | "textarea" => return RawData(Rcdata),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                return RawData(Rawtext);
            }
            "plaintext" => return Plaintext,
            "template" => self.template_depth += 1,
            "link" if self.template_depth == 0 => self.items.extend(self.stylesheet(&tag)),
            _ => {}
        }
        Continue
    }
}

pub(super) fn links(document: &str, html: &str) -> Vec<Link> {
    let mut parser = Tokenizer::new(
        Links {
            document,
            offset: 0,
            template_depth: 0,
            items: Vec::new(),
        },
        Default::default(),
    );
    // Feed through each possible tag end. The HTML tokenizer decides which are
    // real tags, including quoted '>' and comments. Keep all source bytes intact.
    let mut input = BufferQueue::default();
    for chunk in html.split_inclusive('>') {
        parser.sink.offset += chunk.len();
        input.push_back(chunk.into());
        let _ = parser.feed(&mut input);
        if parser.sink.items.len() == MAX_LINKS {
            break;
        }
    }
    parser.sink.items
}

pub(super) fn inline(html: &mut String, sheets: Vec<(Link, String)>) {
    let mut remaining = PROJECT_TEXT_MAX_BYTES;
    let mut added = 0;
    for (link, css) in sheets {
        if css.len() > remaining {
            continue;
        }
        // A CSS string or comment must never close the raw-text element.
        let css = css.trim_start_matches('\u{feff}').replace("</", "\\3c /");
        let style = format!("<style media=\"{}\">{css}</style>", link.media);
        if style.len() <= remaining {
            html.insert_str(link.after + added, &style);
            remaining -= style.len();
            added += style.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::project_files::{Contents, Route};

    #[tokio::test]
    async fn project_styles_follow_the_document_and_preserve_the_cascade() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("project");
        let dir = folder.join(".openmatrix/prototypes");
        std::fs::create_dir_all(&dir).unwrap();
        let source = r#"<!doctype html><link rel="stylesheet" href="styles.css">
            <style>body{color:gray}</style>
            <LINK media="(width > 0px)" href='../theme%201.CSS?v=1&amp;test' REL='StyleSheet'>
            <script>const sample = '<link rel=stylesheet href=no.css>';</script>"#;
        std::fs::write(dir.join("login.html"), source).unwrap();
        std::fs::write(dir.join("styles.css"), "body{color:red}").unwrap();
        std::fs::write(folder.join(".openmatrix/theme 1.CSS"), "body{color:blue}").unwrap();
        let client = work_client::WorkspaceClient::local_rpc(
            root.path().join("unused"),
            root.path().join("node"),
        )
        .unwrap();
        let project = client
            .create_project("fixture", folder.to_str(), false)
            .await
            .unwrap();
        let path = ".openmatrix/prototypes/login.html";
        let Contents::Source(file) = Route::Source(path.into())
            .read(&client, &project.id)
            .await
            .unwrap()
        else {
            panic!()
        };
        let mut html = file.content;
        let mut sheets = Vec::new();
        for link in links(path, &html) {
            let Contents::Source(style) = Route::Source(link.path.clone())
                .read(&client, &project.id)
                .await
                .unwrap()
            else {
                panic!()
            };
            sheets.push((link, style.content));
        }
        assert_eq!(sheets.len(), 2);
        inline(&mut html, sheets);
        assert!(html.find("color:red").unwrap() < html.find("color:gray").unwrap());
        assert!(html.find("color:gray").unwrap() < html.find("color:blue").unwrap());
        assert!(html.contains(r#"<style media="(width > 0px)">body{color:blue}</style>"#));
        assert_eq!(
            std::fs::read_to_string(dir.join("login.html")).unwrap(),
            source
        );
    }

    #[test]
    fn ignores_inert_external_and_out_of_scope_styles() {
        let html = r#"<!-- <link rel=stylesheet href=x.css> -->
            <textarea><link rel=stylesheet href=x.css></textarea>
            <template><link rel=stylesheet href=x.css></template>
            <link rel=stylesheet disabled href=x.css>
            <link rel=stylesheet integrity=x href=x.css>
            <link rel=alternate href=x.css>"#;
        assert!(links("index.html", html).is_empty());
        for href in [
            "https://example.org/x.css",
            "//host/x.css",
            "/x.css",
            "file:///x.css",
            "../../x.css",
            "%2e%2e/%2E%2E/x.css",
            "a%5Cb.css",
            "config.json",
            "x%00.css",
        ] {
            assert!(
                links(
                    "dir/index.html",
                    &format!("<link rel=stylesheet href='{href}'>")
                )
                .is_empty(),
                "{href}"
            );
        }
    }

    #[test]
    fn inline_styles_cannot_escape_the_style_element_or_exceed_the_budget() {
        let tag = "<link rel=stylesheet href=ok.css media='&quot; onload=&quot;bad'>";
        let mut html = tag.repeat(MAX_LINKS + 1);
        let mut found = links("index.html", &html);
        assert_eq!(found.len(), MAX_LINKS);
        inline(
            &mut html,
            vec![
                (found.remove(0), "/*</StYle><script>bad()</script>*/".into()),
                (found.remove(0), "x".repeat(PROJECT_TEXT_MAX_BYTES)),
            ],
        );
        assert!(!html.contains("</StYle>"));
        assert!(!html.contains("\" onload=\""));
        assert_eq!(html.matches("</style>").count(), 1);
    }
}
