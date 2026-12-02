use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use kibotos_core::validate_owner;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream};
use syntect::html::{ClassStyle, ClassedHTMLGenerator, line_tokens_to_classed_spans};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

const MAX_HIGHLIGHT: usize = 256 * 1024;
const CLASS_PREFIX: &str = "hl-";
const STYLE: ClassStyle = ClassStyle::SpacedPrefixed {
    prefix: CLASS_PREFIX,
};
const ID_PREFIX: &str = "user-content-";
// html5ever spends time proportional to the open-element depth on each tag, so deep nesting
// turns one 64 KiB comment into seconds of CPU on every read.
const MAX_DEPTH: usize = 32;
const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
// ammonia drops unknown URL schemes before attribute_filter runs, so the marker is a fragment.
const REF_PREFIX: &str = "#kibotos-ref:";
const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_FOOTNOTES);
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
    pub images: Arc<[u8]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refs {
    pub numbers: Vec<i64>,
    pub users: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub numbers: HashMap<i64, String>,
    pub users: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mention<'a> {
    Number(i64),
    User(&'a str),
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
    let mut events: Vec<Event<'_>> = Parser::new_ext(text, OPTIONS).collect();
    anchor_headings(&mut events);
    let dir = readme.rsplit_once('/').map_or("", |(dir, _)| dir);
    clean(events, dir, links, false)
}

pub fn scan(text: &str) -> Refs {
    let events: Vec<Event<'_>> = TextMergeStream::new(Parser::new_ext(text, OPTIONS)).collect();
    let mut numbers = BTreeSet::new();
    let mut users = BTreeSet::new();
    for ((event, open), before) in events.iter().zip(linkable(&events)).zip(preceding(&events)) {
        if let (Event::Text(text), true) = (event, open) {
            for (_, mention) in mentions(text, before) {
                match mention {
                    Mention::Number(number) => numbers.insert(number),
                    Mention::User(user) => users.insert(user.to_owned()),
                };
            }
        }
    }
    Refs {
        numbers: numbers.into_iter().collect(),
        users: users.into_iter().collect(),
    }
}

pub fn discussion(text: &str, links: &Links, resolved: &Resolved) -> String {
    let mut events: Vec<Event<'_>> = TextMergeStream::new(Parser::new_ext(text, OPTIONS)).collect();
    anchor_headings(&mut events);
    let open = linkable(&events);
    let before = preceding(&events);
    let mut linked = Vec::with_capacity(events.len());
    for ((event, open), before) in events.into_iter().zip(open).zip(before) {
        match event {
            Event::Text(text) if open => autolink(&text, before, resolved, &mut linked),
            event => linked.push(event),
        }
    }
    clean(linked, "", links, true)
}

fn clean(events: Vec<Event<'_>>, dir: &str, links: &Links, refs: bool) -> String {
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, shallow(events));
    let dir = dir.to_owned();
    let links = links.clone();
    ammonia::Builder::default()
        .add_tags(["input"])
        .add_tag_attributes("input", ["checked", "disabled"])
        .add_tag_attribute_values("input", "type", ["checkbox"])
        .add_generic_attributes(["id"])
        .id_prefix(Some(ID_PREFIX))
        .attribute_filter(move |element, attribute, value| {
            let reference = (refs && element == "a" && attribute == "href")
                .then(|| reference(&links, value))
                .flatten();
            if let Some(path) = reference {
                return Some(Cow::Owned(path));
            }
            match (element, attribute) {
                ("img", "src") => match resolve(&dir, value) {
                    Some((path, _)) => Some(Cow::Owned(format!(
                        "/api/v1/repos/{}/{}/raw?ref={}&path={}",
                        links.owner,
                        links.name,
                        links.commit,
                        encode_path(&path)
                    ))),
                    None => remote(value).map(|url| Cow::Owned(proxied(&links.images, &url))),
                },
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
            }
        })
        .clean(&html)
        .to_string()
}

fn remote(src: &str) -> Option<String> {
    let lower = src.get(..8).unwrap_or(src).to_ascii_lowercase();
    if src.starts_with("//") {
        Some(format!("https:{src}"))
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(src.to_owned())
    } else {
        None
    }
}

fn image_mac(key: &[u8], url: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(url.as_bytes());
    mac
}

pub fn proxied(key: &[u8], url: &str) -> String {
    let signature = crate::auth::hex(&image_mac(key, url).finalize().into_bytes());
    format!(
        "/api/v1/image?url={}&sig={signature}",
        utf8_percent_encode(url, NON_ALPHANUMERIC)
    )
}

pub fn signed(key: &[u8], url: &str, signature: &str) -> bool {
    let bytes: Option<Vec<u8>> = (signature.len() == 64)
        .then(|| {
            (0..64)
                .step_by(2)
                .map(|at| u8::from_str_radix(signature.get(at..at + 2)?, 16).ok())
                .collect()
        })
        .flatten();
    bytes.is_some_and(|bytes| image_mac(key, url).verify_slice(&bytes).is_ok())
}

fn shallow(events: Vec<Event<'_>>) -> impl Iterator<Item = Event<'_>> {
    let mut depth = 0usize;
    let mut raw = 0usize;
    events.into_iter().filter_map(move |event| match event {
        Event::Start(_) => {
            depth += 1;
            (depth <= MAX_DEPTH).then_some(event)
        }
        Event::End(_) => {
            let keep = depth <= MAX_DEPTH;
            depth = depth.saturating_sub(1);
            keep.then_some(event)
        }
        Event::Html(ref html) | Event::InlineHtml(ref html) => Some(match nest(html, raw) {
            Some(after) => {
                raw = after;
                event
            }
            None => Event::Text(html.clone()),
        }),
        event => Some(event),
    })
}

fn nest(html: &str, mut depth: usize) -> Option<usize> {
    for (at, _) in html.match_indices('<') {
        let rest = &html[at + 1..];
        if rest.starts_with('/') {
            depth = depth.saturating_sub(1);
            continue;
        }
        let name = &rest[..rest.len()
            - rest
                .trim_start_matches(|c: char| c.is_ascii_alphanumeric())
                .len()];
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let closed = rest
            .find(['<', '>'])
            .filter(|&end| rest[end..].starts_with('>'))
            .is_none_or(|end| rest[..end].ends_with('/'));
        if !closed && !VOID.iter().any(|tag| tag.eq_ignore_ascii_case(name)) {
            depth += 1;
            if depth > MAX_DEPTH {
                return None;
            }
        }
    }
    Some(depth)
}

fn reference(links: &Links, href: &str) -> Option<String> {
    let (kind, target) = href.strip_prefix(REF_PREFIX)?.split_once('/')?;
    match kind {
        "issues" | "pulls" if target.parse::<i64>().is_ok_and(|n| n > 0) => {
            Some(format!("/{}/{}/{kind}/{target}", links.owner, links.name))
        }
        "user" if validate_owner(target).is_ok() => Some(format!("/{target}")),
        _ => None,
    }
}

fn linkable(events: &[Event<'_>]) -> Vec<bool> {
    let mut depth = 0usize;
    events
        .iter()
        .map(|event| {
            match event {
                Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => {
                    depth += 1;
                }
                Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            depth == 0 && matches!(event, Event::Text(_))
        })
        .collect()
}

fn preceding(events: &[Event<'_>]) -> Vec<Option<char>> {
    let mut last = None;
    events
        .iter()
        .map(|event| {
            let before = last;
            last = match event {
                Event::Text(text) | Event::Code(text) => text.chars().next_back().or(last),
                Event::Start(
                    Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. },
                )
                | Event::End(
                    TagEnd::Emphasis
                    | TagEnd::Strong
                    | TagEnd::Strikethrough
                    | TagEnd::Link
                    | TagEnd::Image,
                )
                | Event::InlineHtml(_) => last,
                _ => None,
            };
            before
        })
        .collect()
}

fn autolink(text: &str, before: Option<char>, resolved: &Resolved, out: &mut Vec<Event<'_>>) {
    let mut done = 0;
    for (range, mention) in mentions(text, before) {
        let href = match mention {
            Mention::Number(number) => resolved
                .numbers
                .get(&number)
                .map(|kind| format!("{REF_PREFIX}{kind}/{number}")),
            Mention::User(user) => resolved
                .users
                .contains(user)
                .then(|| format!("{REF_PREFIX}user/{user}")),
        };
        let Some(href) = href else {
            continue;
        };
        if done < range.start {
            out.push(Event::Text(CowStr::from(
                text[done..range.start].to_owned(),
            )));
        }
        out.push(Event::Start(Tag::Link {
            link_type: LinkType::Inline,
            dest_url: CowStr::from(href),
            title: CowStr::from(""),
            id: CowStr::from(""),
        }));
        out.push(Event::Text(CowStr::from(text[range.clone()].to_owned())));
        out.push(Event::End(TagEnd::Link));
        done = range.end;
    }
    if done < text.len() {
        out.push(Event::Text(CowStr::from(text[done..].to_owned())));
    }
}

fn mentions(text: &str, before: Option<char>) -> Vec<(Range<usize>, Mention<'_>)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let mut previous = before;
    let mut url = false;
    for (at, c) in text.char_indices() {
        let starts = previous.is_none_or(|p: char| !word(p));
        previous = Some(c);
        if c.is_whitespace() {
            url = false;
        } else if c == ':' && text[at + 1..].starts_with("//") {
            url = true;
        }
        if !starts || url || !matches!(c, '#' | '@') {
            continue;
        }
        let rest = &text[at + 1..];
        let mention = if c == '#' {
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let ends = !rest[digits..].starts_with(word);
            rest[..digits]
                .parse()
                .ok()
                .filter(|_| ends)
                .map(|number| (digits, Mention::Number(number)))
        } else {
            let run = rest.len()
                - rest
                    .trim_start_matches(|c: char| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')
                    })
                    .len();
            let name = rest[..run].trim_end_matches('.');
            let ends = !rest[run..].starts_with(word);
            (ends && validate_owner(name).is_ok()).then_some((name.len(), Mention::User(name)))
        };
        if let Some((len, mention)) = mention {
            found.push((at..at + 1 + len, mention));
        }
    }
    found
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
            images: Arc::from(&b"0123456789abcdef0123456789abcdef"[..]),
        }
    }

    #[test]
    fn remote_images_load_through_the_signed_proxy_and_local_ones_stay() {
        let key = links().images;
        let html = markdown(
            "![a](http://127.0.0.1:38150/pixel.png) ![b](HTTPS://img.example.com/b.svg?x=1&y=2) \
             ![c](//cdn.example.com/c.png) ![d](docs/d.png) [e](http://example.com/)\n\n\
             <img src=\"ftp://example.com/f.png\">",
            "README.md",
            &links(),
        );
        let a = proxied(&key, "http://127.0.0.1:38150/pixel.png");
        assert!(a.starts_with(
            "/api/v1/image?url=http%3A%2F%2F127%2E0%2E0%2E1%3A38150%2Fpixel%2Epng&sig="
        ));
        for want in [
            a,
            proxied(&key, "HTTPS://img.example.com/b.svg?x=1&y=2"),
            proxied(&key, "https://cdn.example.com/c.png"),
        ] {
            assert!(
                html.contains(&want.replace('&', "&amp;")),
                "{want} in {html}"
            );
        }
        assert!(
            html.contains(
                r#"src="/api/v1/repos/alice/kibotos/raw?ref=c0ffee&amp;path=docs/d.png""#
            ),
            "{html}"
        );
        assert!(
            html.contains(r#"href="http://example.com/""#),
            "links are left alone: {html}"
        );
        for leaked in ["src=\"http", "src=\"HTTPS", "src=\"//", "ftp://"] {
            assert!(!html.contains(leaked), "{leaked} in {html}");
        }
        let discussed = discussion(
            "![x](https://evil.example/t.gif)",
            &links(),
            &Resolved::default(),
        );
        assert!(
            discussed.contains("/api/v1/image?url=https%3A%2F%2Fevil"),
            "{discussed}"
        );
    }

    #[test]
    fn only_the_exact_url_matches_its_signature() {
        let key = b"0123456789abcdef0123456789abcdef";
        let url = "https://img.example.com/a.png";
        let signature = proxied(key, url).rsplit_once("sig=").unwrap().1.to_owned();
        assert!(signed(key, url, &signature));
        assert!(!signed(key, "https://img.example.com/b.png", &signature));
        assert!(!signed(b"another key", url, &signature));
        for bad in ["", "zz", &signature[..62], &format!("{signature}00")] {
            assert!(!signed(key, url, bad), "{bad}");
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
            "[web](https://example.com/x) [mail](mailto:a@b) [anchor](#usage) [proto](//cdn.example/x)",
            "README.md",
            &links(),
        );
        for want in [
            r#"href="https://example.com/x""#,
            r#"href="mailto:a@b""#,
            r#"href="//cdn.example/x""#,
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

    fn resolved() -> Resolved {
        Resolved {
            numbers: HashMap::from([(1, "issues".to_owned()), (2, "pulls".to_owned())]),
            users: HashSet::from(["carol".to_owned()]),
        }
    }

    #[test]
    fn scan_finds_mentions_only_in_plain_text() {
        let refs = scan(
            "#1 (#2) see #3, x#4 #5x #0x #6. a@b.c @carol. @Dave @bob_s @-x @x..y\n\n\
             `#7 @inline` [#8 @linked](https://e.x) <https://e.x/#9> ![#10](i.png)\n\n\
             ```\n#11 @fenced\n```\n\n    #12 indented\n\n# Heading #13\n\n**#14** @erin",
        );
        assert_eq!(refs.numbers, [1, 2, 3, 6, 13, 14]);
        assert_eq!(refs.users, ["bob_s", "carol", "erin"]);
        assert_eq!(scan("#99999999999999999999 @a.git @api"), Refs::default());
    }

    #[test]
    fn mentions_need_a_boundary_in_the_rendered_text() {
        let refs = scan(
            "**word**#1 _x_@carol [a](u)#2 `x`#3 **#4**@erin https://ci.e.x/build/#5 \
             https://e.x/@frank www#6 (**#7**) *@grace*\n\n#8",
        );
        assert_eq!(refs.numbers, [4, 7, 8]);
        assert_eq!(refs.users, ["grace"]);
        let html = discussion("**word**#1 https://e.x/#2 **x** #1", &links(), &resolved());
        assert_eq!(
            html,
            "<p><strong>word</strong>#1 https://e.x/#2 <strong>x</strong> \
             <a href=\"/alice/kibotos/issues/1\" rel=\"noopener noreferrer\">#1</a></p>\n"
        );
    }

    #[test]
    fn deep_nesting_is_cut_before_sanitising() {
        let quotes = discussion(&format!("{}deep", ">".repeat(1000)), &links(), &resolved());
        assert_eq!(quotes.matches("<blockquote>").count(), MAX_DEPTH);
        assert!(quotes.contains("deep"), "{quotes}");
        let tags = discussion(
            &format!("{}deep", "<q>".repeat(1000)),
            &links(),
            &resolved(),
        );
        assert!(tags.matches("<q>").count() <= MAX_DEPTH, "{tags}");
        assert!(tags.contains("&lt;q&gt;"), "{tags}");
        let shallow = discussion(
            "<details><summary>log</summary>\n\n<br><img src=x/>\n\n> > - [x] ok\n\n</details>",
            &links(),
            &resolved(),
        );
        assert!(!shallow.contains("&lt;"), "{shallow}");
    }

    #[test]
    fn discussion_links_only_what_resolves() {
        let html = discussion(
            "dup of #1, see !#2 and #99, cc @carol and @nobody, mail a@carol\n\n`#1`",
            &links(),
            &resolved(),
        );
        for want in [
            r#"dup of <a href="/alice/kibotos/issues/1" rel="noopener noreferrer">#1</a>,"#,
            r#"see !<a href="/alice/kibotos/pulls/2" rel="noopener noreferrer">#2</a> and #99"#,
            r#"cc <a href="/carol" rel="noopener noreferrer">@carol</a> and @nobody, mail a@carol"#,
            "<code>#1</code>",
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
    }

    #[test]
    fn discussion_keeps_readme_links_and_sanitising() {
        let html = discussion(
            "[doc](docs/a.md) ![x](img.png) [top](#usage) <script>alert(1)</script>\n\n\
             <a href=\"javascript:alert(1)\">#1</a> **@carol<img src=x onerror=alert(1)>**",
            &links(),
            &resolved(),
        );
        for want in [
            r#"href="/alice/kibotos/tree/feature%2Fx/docs/a.md""#,
            r#"src="/api/v1/repos/alice/kibotos/raw?ref=c0ffee&amp;path=img.png""#,
            r##"href="#user-content-usage""##,
            r#"<strong><a href="/carol" rel="noopener noreferrer">@carol</a><img"#,
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
        for banned in ["<script", "javascript:", "onerror"] {
            assert!(!html.contains(banned), "{banned} in {html}");
        }
    }

    #[test]
    fn typed_ref_fragments_link_only_autolink_shaped_paths() {
        let html = discussion(
            "[forged](#kibotos-ref:user/../../api) [ok](#kibotos-ref:issues/3)",
            &links(),
            &resolved(),
        );
        for want in [
            r##"href="#user-content-kibotos-ref:user/../../api""##,
            r#"href="/alice/kibotos/issues/3""#,
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
    }

    #[test]
    fn readmes_never_autolink() {
        let html = markdown(
            "#1 @carol [x](#kibotos-ref:issues/1)",
            "README.md",
            &links(),
        );
        assert_eq!(
            html,
            "<p>#1 @carol <a href=\"#user-content-kibotos-ref:issues/1\" rel=\"noopener noreferrer\">x</a></p>\n"
        );
    }
}
