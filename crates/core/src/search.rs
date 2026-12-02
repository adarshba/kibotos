use serde::Serialize;
use utoipa::ToSchema;

pub const HIT_START: char = '\u{E000}';
pub const HIT_END: char = '\u{E001}';

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Segment {
    pub text: String,
    pub hit: bool,
}

#[must_use]
pub fn segments(marked: &str) -> Vec<Segment> {
    let mut found: Vec<Segment> = Vec::new();
    let mut hit = false;
    let mut text = String::new();
    let mut flush = |text: &mut String, hit: bool| {
        if text.is_empty() {
            return;
        }
        match found.last_mut() {
            Some(last) if last.hit == hit => last.text.push_str(text),
            _ => found.push(Segment {
                text: text.clone(),
                hit,
            }),
        }
        text.clear();
    };
    for c in marked.chars() {
        match c {
            HIT_START | HIT_END => {
                flush(&mut text, hit);
                hit = c == HIT_START;
            }
            c => text.push(c),
        }
    }
    flush(&mut text, hit);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(text: &str, hit: bool) -> Segment {
        Segment {
            text: text.to_owned(),
            hit,
        }
    }

    #[test]
    fn markers_split_text_into_hits_and_context() {
        assert_eq!(
            segments("a \u{E000}zebra\u{E001} ran past the \u{E000}zebras\u{E001}"),
            [
                seg("a ", false),
                seg("zebra", true),
                seg(" ran past the ", false),
                seg("zebras", true),
            ]
        );
    }

    #[test]
    fn plain_and_empty_text_have_no_hits() {
        assert_eq!(segments("no hit"), [seg("no hit", false)]);
        assert_eq!(segments(""), []);
    }

    #[test]
    fn adjacent_hits_merge_and_stray_markers_vanish() {
        assert_eq!(
            segments("\u{E000}a\u{E001}\u{E000}b\u{E001}"),
            [seg("ab", true)]
        );
        assert_eq!(segments("x\u{E001}y"), [seg("xy", false)]);
        assert_eq!(
            segments("<b>\u{E000}x"),
            [seg("<b>", false), seg("x", true)]
        );
    }
}
