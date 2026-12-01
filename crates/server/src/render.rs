use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use syntect::html::{ClassStyle, ClassedHTMLGenerator, line_tokens_to_classed_spans};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

const MAX_HIGHLIGHT: usize = 256 * 1024;
const CLASS_PREFIX: &str = "hl-";
const STYLE: ClassStyle = ClassStyle::SpacedPrefixed {
    prefix: CLASS_PREFIX,
};
const ID_PREFIX: &str = "user-content-";
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlighted {
    pub language: String,
    pub lines: usize,
    pub html: String,
}

#[derive(Debug, Clone)]
pub struct Links {
    pub owner: String,
    pub name: String,
    pub rev: String,
    pub commit: String,
}

pub fn highlight(path: &str, text: &str) -> Highlighted {
    let text: &str = &if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    };
    let syntax = syntax(path, text);
    let lines = text.lines().count();
    let classed = (text.len() <= MAX_HIGHLIGHT)
        .then(|| {
            let mut html = ClassedHTMLGenerator::new_with_class_style(syntax, &SYNTAXES, STYLE);
            for line in LinesWithEndings::from(text) {
                html.parse_html_for_line_which_includes_newline(line).ok()?;
            }
            Some(html.finalize())
        })
        .flatten();
    let html = classed.unwrap_or_else(|| escape(text));
    Highlighted {
        language: syntax.name.clone(),
        lines,
        html,
    }
}

pub fn lines(path: &str, lines: &[&str]) -> Vec<String> {
    let syntax = syntax(path, lines.first().copied().unwrap_or_default());
    let size: usize = lines.iter().map(|line| line.len()).sum();
    (size <= MAX_HIGHLIGHT)
        .then(|| classed(syntax, lines))
        .flatten()
        .unwrap_or_else(|| lines.iter().map(|line| escape(line)).collect())
}

fn classed(syntax: &SyntaxReference, lines: &[&str]) -> Option<Vec<String>> {
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    lines
        .iter()
        .map(|line| {
            let line = format!("{line}\n");
            let ops = state.parse_line(&line, &SYNTAXES).ok()?;
            let mut html: String = stack.as_slice().iter().map(|scope| open(*scope)).collect();
            let (spans, _) = line_tokens_to_classed_spans(&line, &ops, STYLE, &mut stack).ok()?;
            html.push_str(&spans.replace('\n', ""));
            html.push_str(&"</span>".repeat(stack.len()));
            Some(html)
        })
        .collect()
}

fn open(scope: Scope) -> String {
    let classes: Vec<String> = scope
        .build_string()
        .split('.')
        .map(|atom| format!("{CLASS_PREFIX}{atom}"))
        .collect();
    format!("<span class=\"{}\">", classes.join(" "))
}

fn syntax(path: &str, first_line: &str) -> &'static SyntaxReference {
    let syntaxes = &*SYNTAXES;
    let file = Path::new(path);
    file.extension()
        .and_then(|ext| ext.to_str())
        .and_then(|ext| syntaxes.find_syntax_by_extension(ext))
        .or_else(|| {
            file.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| syntaxes.find_syntax_by_extension(name))
        })
        .or_else(|| syntaxes.find_syntax_by_first_line(first_line))
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text())
}

pub fn markdown(text: &str, readme: &str, links: &Links) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let mut events: Vec<Event<'_>> = Parser::new_ext(text, options).collect();
    anchor_headings(&mut events);
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, events.into_iter());
    let dir = readme
        .rsplit_once('/')
        .map_or("", |(dir, _)| dir)
        .to_owned();
    let links = links.clone();
    ammonia::Builder::default()
        .add_tags(["input"])
        .add_tag_attributes("input", ["checked", "disabled"])
        .add_tag_attribute_values("input", "type", ["checkbox"])
        .add_generic_attributes(["id"])
        .id_prefix(Some(ID_PREFIX))
        .attribute_filter(
            move |element, attribute, value| match (element, attribute) {
                ("img", "src") => Some(resolve(&dir, value).map_or(
                    Cow::Borrowed(value),
                    |(path, _)| {
                        Cow::Owned(format!(
                            "/api/v1/repos/{}/{}/raw?ref={}&path={}",
                            links.owner,
                            links.name,
                            links.commit,
                            encode_path(&path)
                        ))
                    },
                )),
                ("a", "href") if value.len() > 1 && value.starts_with('#') => {
                    Some(Cow::Owned(format!("#{ID_PREFIX}{}", &value[1..])))
                }
                ("a", "href") => Some(resolve(&dir, value).map_or(
                    Cow::Borrowed(value),
                    |(path, suffix)| {
                        Cow::Owned(format!(
                            "/{}/{}/tree/{}/{}{suffix}",
                            links.owner,
                            links.name,
                            utf8_percent_encode(&links.rev, SEGMENT),
                            encode_path(&path)
                        ))
                    },
                )),
                _ => Some(Cow::Borrowed(value)),
            },
        )
        .clean(&html)
        .to_string()
}

fn anchor_headings(events: &mut [Event<'_>]) {
    let starts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, Event::Start(Tag::Heading { .. })))
        .map(|(index, _)| index)
        .collect();
    let mut taken = HashSet::new();
    for start in starts {
        let title: String = events[start + 1..]
            .iter()
            .take_while(|event| !matches!(event, Event::End(TagEnd::Heading(_))))
            .filter_map(|event| match event {
                Event::Text(text) | Event::Code(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        let slug: String = title
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' => Some('-'),
                c if c.is_alphanumeric() || matches!(c, '-' | '_') => Some(c),
                _ => None,
            })
            .collect();
        let mut anchor = slug.clone();
        for n in 1.. {
            if taken.insert(anchor.clone()) {
                break;
            }
            anchor = format!("{slug}-{n}");
        }
        if let Event::Start(Tag::Heading { id, .. }) = &mut events[start] {
            *id = Some(anchor.into());
        }
    }
}

fn resolve<'a>(dir: &str, link: &'a str) -> Option<(String, &'a str)> {
    let scheme = link.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if link.is_empty() || link.starts_with('#') || link.starts_with("//") || scheme {
        return None;
    }
    let split = link.find(['?', '#']).unwrap_or(link.len());
    let (target, suffix) = link.split_at(split);
    let mut segments: Vec<Cow<'_, str>> = if target.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/')
            .filter(|s| !s.is_empty())
            .map(Cow::Borrowed)
            .collect()
    };
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            segment => segments.push(percent_decode_str(segment).decode_utf8_lossy()),
        }
    }
    Some((segments.join("/"), suffix))
}

fn escape(text: &str) -> String {
    let mut html = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            c => html.push(c),
        }
    }
    html
}

fn encode_path(path: &str) -> String {
    path.split('/')
        .map(|segment| utf8_percent_encode(segment, SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links() -> Links {
        Links {
            owner: "alice".into(),
            name: "kibotos".into(),
            rev: "feature/x".into(),
            commit: "c0ffee".into(),
        }
    }

    #[test]
    fn markdown_is_sanitised() {
        let html = markdown(
            "# Title\n\n<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n\
             [js](javascript:alert(1)) <a href=\"data:text/html,x\">d</a>\n\n\
             <iframe src=\"https://evil\"></iframe><style>body{}</style>",
            "README.md",
            &links(),
        );
        assert!(
            html.contains(r#"<h1 id="user-content-title">Title</h1>"#),
            "{html}"
        );
        for banned in [
            "<script",
            "onerror",
            "javascript:",
            "data:",
            "<iframe",
            "<style",
        ] {
            assert!(!html.contains(banned), "{banned} in {html}");
        }
    }

    #[test]
    fn markdown_keeps_tables_and_tasks() {
        let html = markdown(
            "| a |\n|---|\n| b |\n\n- [x] done\n\n<input type=\"text\" value=\"x\">",
            "README.md",
            &links(),
        );
        assert!(html.contains("<table>"), "{html}");
        assert!(
            html.contains(r#"<input disabled="" type="checkbox" checked="">"#),
            "{html}"
        );
        assert!(html.ends_with("<input>"), "{html}");
    }

    #[test]
    fn relative_images_point_at_raw_and_links_at_the_tree() {
        let html = markdown(
            "![logo](img/logo%20big.png) [src](../src/ \"Source\") [root](/LICENSE#top) [a&b](a&b.md)",
            "docs/README.md",
            &links(),
        );
        for want in [
            r#"src="/api/v1/repos/alice/kibotos/raw?ref=c0ffee&amp;path=docs/img/logo%20big.png""#,
            r#"href="/alice/kibotos/tree/feature%2Fx/src""#,
            r#"href="/alice/kibotos/tree/feature%2Fx/LICENSE#top""#,
            r#"href="/alice/kibotos/tree/feature%2Fx/docs/a%26b.md""#,
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
    }

    #[test]
    fn absolute_and_anchor_links_are_left_alone() {
        let html = markdown(
            "[web](https://example.com/x) [mail](mailto:a@b) [anchor](#usage) [proto](//cdn.example/x) ![remote](https://example.com/a.png)",
            "README.md",
            &links(),
        );
        for want in [
            r#"href="https://example.com/x""#,
            r#"href="mailto:a@b""#,
            r#"href="//cdn.example/x""#,
            r#"src="https://example.com/a.png""#,
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
    }

    #[test]
    fn headings_and_footnotes_get_prefixed_ids_that_in_page_links_reach() {
        let html = markdown(
            "# T\n\n- [Usage](#usage)\n- [Again](#usage-1)\n\n## Usage\n\n## Usage\n\n\
             ## `Code` & *more*!\n\nRun it.[^1]\n\n[^1]: A note.\n\n<p id=\"x\">raw</p>",
            "README.md",
            &links(),
        );
        for want in [
            r##"href="#user-content-usage""##,
            r##"href="#user-content-usage-1""##,
            r#"<h2 id="user-content-usage">"#,
            r#"<h2 id="user-content-usage-1">"#,
            r#"<h2 id="user-content-code--more">"#,
            r##"href="#user-content-1""##,
            r#"id="user-content-1""#,
            r#"<p id="user-content-x">"#,
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
    }

    #[test]
    fn resolve_walks_dot_segments_without_leaving_the_repo() {
        for (dir, link, want) in [
            ("", "a.md", "a.md"),
            ("docs", "./a.md", "docs/a.md"),
            ("docs/x", "../../../a.md", "a.md"),
            ("docs", "/a.md", "a.md"),
            ("docs", "a.md?raw=1", "docs/a.md"),
            ("", "..", ""),
        ] {
            assert_eq!(resolve(dir, link).unwrap().0, want, "{dir} + {link}");
        }
        assert_eq!(resolve("", "a.md#x").unwrap().1, "#x");
    }

    #[test]
    fn highlight_detects_by_extension_name_and_shebang() {
        for (path, text, language) in [
            ("src/main.rs", "fn main() {}\n", "Rust"),
            ("Makefile", "all:\n\techo\n", "Makefile"),
            ("run", "#!/bin/bash\necho hi\n", "Bourne Again Shell (bash)"),
            ("notes", "just words\n", "Plain Text"),
        ] {
            let out = highlight(path, text);
            assert_eq!(out.language, language, "{path}");
        }
        let out = highlight("src/main.rs", "fn main() {\n    let x = \"<b>\";\n}\n");
        assert_eq!(out.lines, 3);
        assert!(out.html.contains("class=\"hl-"), "{}", out.html);
        assert!(out.html.contains("&lt;b&gt;"), "{}", out.html);
        assert!(!out.html.contains("<b>"), "{}", out.html);
    }

    #[test]
    fn bare_carriage_returns_count_as_line_breaks() {
        for (text, lines) in [
            ("one\rtwo\rthree\r", 3),
            ("one\r\ntwo\rthree", 3),
            ("one\r\n\r\ntwo\n", 3),
        ] {
            let out = highlight("notes.txt", text);
            assert_eq!(out.lines, lines, "{text:?}");
            assert!(!out.html.contains('\r'), "{text:?}: {:?}", out.html);
        }
    }

    #[test]
    fn large_text_is_escaped_without_highlighting() {
        let mut text = "let x = \"<b>\";\n".repeat(MAX_HIGHLIGHT / 10);
        text.push_str("end");
        let out = highlight("big.rs", &text);
        assert_eq!(out.language, "Rust");
        assert_eq!(out.lines, MAX_HIGHLIGHT / 10 + 1);
        assert!(!out.html.contains("<span"), "plain");
        assert!(
            out.html.starts_with("let x = &quot;&lt;b&gt;&quot;;\n"),
            "{}",
            &out.html[..40]
        );
    }

    #[test]
    fn hunk_lines_stand_alone_and_carry_state_across_lines() {
        let html = lines(
            "src/lib.rs",
            &["/* opens", "  still <b> & comment */", "fn x() {}"],
        );
        assert_eq!(html.len(), 3);
        for line in &html {
            assert_eq!(
                line.matches("<span").count(),
                line.matches("</span>").count(),
                "{line}"
            );
            assert!(!line.contains('\n'), "{line:?}");
        }
        assert!(
            html[1].starts_with(
                r#"<span class="hl-source hl-rust"><span class="hl-comment hl-block hl-rust">"#
            ),
            "{}",
            html[1]
        );
        assert!(html[1].contains("&lt;b&gt; &amp; comment"), "{}", html[1]);
        assert!(html[2].contains("hl-storage"), "{}", html[2]);
    }

    #[test]
    fn hunk_lines_past_the_limit_are_escaped_plain() {
        let long = "let x = \"<b>\";".repeat(MAX_HIGHLIGHT / 10);
        let html = lines("big.rs", &[&long, ""]);
        assert!(!html[0].contains("<span"), "plain");
        assert!(html[0].starts_with("let x = &quot;&lt;b&gt;&quot;;"));
        assert_eq!(html[1], "");
        assert_eq!(lines("empty.rs", &[]), Vec::<String>::new());
    }
}
