//! Text cleanup, truncation and deterministic segmentation for speech.
//!
//! This is an exact port of `tts/tts_service/text.py`: Markdown/code/URL
//! removal, whitespace normalization, sentence/word-aware truncation and the
//! 30/55-character spoken segmentation rules stay identical so reply viewer
//! devices read the same text as before.

use std::sync::LazyLock;

use regex::Regex;

use crate::config;

const TRIM_CHARS: &str = " \t\r\n\x0C\x0B";
const SENTENCE_PUNCT: &str = "。！？!?；;….";
const END_PUNCT: &[&str] = &[
    "。", "！", "？", "!", "?", "；", ";", "…", ".", ",", "，", ":", "：",
];
const URL_BODY: &str = r"[A-Za-z0-9_\-\.~:/?#@!$&'()*+,;=]+";

static FENCED_BLOCK_WITH_LANG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```[^\n]*\n.*?```").expect("fenced block regex"));
static FENCED_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```.*?```").expect("fenced block regex"));
static MD_IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!\[([^\]]*)\]\([^)]*\)").expect("image regex"));
static MD_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)").expect("link regex"));
static URL_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        format!(r"https?://{URL_BODY}"),
        format!(r"ftp://{URL_BODY}"),
        format!(r"www\.{URL_BODY}"),
    ]
    .into_iter()
    .map(|pattern| Regex::new(&pattern).expect("url regex"))
    .collect()
});
static LINE_QUOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t\f\v]*>[ \t\f\v]*").expect("quote regex"));
static LINE_HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t\f\v]*#+[ \t\f\v]*").expect("heading regex"));
static LINE_BULLET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t\f\v]*[-*+][ \t\f\v]+").expect("bullet regex"));
static LINE_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t\f\v]*\d+[.)][ \t\f\v]+").expect("number regex"));
static LINE_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t\f\v]*[-*_]+[ \t\f\v]*$").expect("separator regex"));
static TABLE_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t\f\v|:\-]+$").expect("table separator regex"));
static WHITESPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t\r\n\f\v]+").expect("whitespace regex"));

fn is_trim_char(ch: char) -> bool {
    TRIM_CHARS.contains(ch)
}

fn trim(value: &str) -> &str {
    value.trim_matches(is_trim_char)
}

fn is_sentence_punct(ch: char) -> bool {
    SENTENCE_PUNCT.contains(ch)
}

fn is_clause_punct(ch: char) -> bool {
    "，,、：:".contains(ch)
}

fn is_segment_closer(ch: char) -> bool {
    "”’）】」』)]}\"'".contains(ch)
}

/// Strip Markdown, code fences, links and bare URLs, keeping spoken prose.
/// Whitespace is collapsed to single spaces.
pub fn clean_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut current = FENCED_BLOCK_WITH_LANG
        .replace_all(&normalized, " ")
        .into_owned();
    current = FENCED_BLOCK.replace_all(&current, " ").into_owned();
    current = MD_IMAGE.replace_all(&current, "$1").into_owned();
    current = MD_LINK.replace_all(&current, "$1").into_owned();
    for pattern in URL_PATTERNS.iter() {
        current = pattern.replace_all(&current, " ").into_owned();
    }

    let mut parts: Vec<String> = Vec::new();
    for line in current.split('\n') {
        let mut line = line.to_string();
        for pattern in [&*LINE_QUOTE, &*LINE_HEADING, &*LINE_BULLET, &*LINE_NUMBER] {
            line = pattern.replace(&line, "").into_owned();
        }
        let separator = LINE_SEPARATOR.is_match(&line)
            || (line.contains('|') && TABLE_SEPARATOR.is_match(&line));
        if separator {
            continue;
        }
        line = line.replace('|', " ");
        line = line.replace("**", "").replace("__", "").replace("~~", "");
        line = line.replace(['`', '*'], "");
        let cleaned = trim(&line);
        if !cleaned.is_empty() {
            parts.push(cleaned.to_string());
        }
    }

    let joined = parts.join(" ");
    let replaced: String = joined
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if code < 32 || code == 127 { ' ' } else { ch }
        })
        .collect();
    let collapsed = WHITESPACE.replace_all(&replaced, " ");
    trim(&collapsed).to_string()
}

/// Clip to at most `limit` characters, preferring a sentence/word cut. Mirrors
/// Python's `truncate_chars` (including the 40% minimum keep rule).
pub fn truncate_chars(text: &str, limit: usize) -> String {
    if limit < 1 || text.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return trim(text).to_string();
    }

    let mut total = 0usize;
    let mut end = 0usize;
    let mut last_sentence_end: Option<usize> = None;
    let mut last_sentence_chars = 0usize;
    let mut last_space_end: Option<usize> = None;
    let mut last_space_chars = 0usize;
    for (index, &ch) in chars.iter().enumerate() {
        if total >= limit {
            break;
        }
        total += 1;
        end = index + 1;
        if is_sentence_punct(ch) {
            last_sentence_end = Some(end);
            last_sentence_chars = total;
        } else if matches!(ch, ' ' | '\t' | '\n') {
            last_space_end = Some(end);
            last_space_chars = total;
        }
    }

    let min_keep = ((limit * 2) / 5).max(1);
    let slice =
        |upto: usize| -> String { trim(&chars[..upto].iter().collect::<String>()).to_string() };
    if let Some(sentence_end) = last_sentence_end
        && last_sentence_chars >= min_keep
    {
        return slice(sentence_end);
    }
    if let Some(space_end) = last_space_end
        && last_space_chars >= min_keep
    {
        return slice(space_end);
    }
    slice(end)
}

pub fn ends_with_punctuation(value: &str) -> bool {
    END_PUNCT.iter().any(|mark| value.ends_with(mark))
}

/// Compose the text sent to TTS: optional label first, then the cleaned body.
/// Returns an empty string when nothing speakable remains.
pub fn build_spoken_text(text: &str, label: Option<&str>, max_chars: u32) -> String {
    let body = clean_text(text);
    if body.is_empty() {
        return String::new();
    }
    let body = truncate_chars(&body, max_chars as usize);
    let label_text = label.unwrap_or("");
    let mut prefix = clean_text(label_text);
    if prefix.is_empty() {
        return body;
    }
    prefix = truncate_chars(&prefix, config::LABEL_MAX_CHARS);
    if !ends_with_punctuation(&prefix) {
        prefix.push('。');
    }
    format!("{prefix}{body}")
}

fn segment_cut(chars: &[char], start: usize, limit: usize) -> usize {
    let length = chars.len();
    let hard_end = (start + limit).min(length);
    if hard_end >= length {
        return length;
    }
    let lower = hard_end.min(start + (limit / 2).max(1));
    for predicate in [
        is_sentence_punct as fn(char) -> bool,
        is_clause_punct as fn(char) -> bool,
    ] {
        let mut found: Option<usize> = None;
        for index in lower..hard_end {
            if predicate(chars[index]) {
                let mut cut = index + 1;
                while cut < hard_end && is_segment_closer(chars[cut]) {
                    cut += 1;
                }
                found = Some(cut);
            }
        }
        if let Some(cut) = found {
            return cut;
        }
    }
    if hard_end > lower {
        for index in (lower..hard_end).rev() {
            if chars[index].is_whitespace() && index > start {
                return index;
            }
        }
    }
    hard_end
}

/// Split cleaned spoken text into ordered chunks without dropping words.
pub fn split_spoken_segments(text: &str) -> Vec<String> {
    let normalized = trim(text);
    if normalized.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = normalized.chars().collect();
    let length = chars.len();
    let mut segments: Vec<String> = Vec::new();
    let mut position = 0usize;
    while position < length {
        while position < length && is_trim_char(chars[position]) {
            position += 1;
        }
        if position >= length {
            break;
        }
        let limit = if segments.is_empty() {
            config::RuntimeSettings::defaults_from_env().first_segment_chars as usize
        } else {
            config::RuntimeSettings::defaults_from_env().segment_chars as usize
        };
        let mut cut = segment_cut(&chars, position, limit);
        if cut <= position {
            cut = length.min(position + 1);
        }
        let piece: String = chars[position..cut].iter().collect();
        let piece = trim(&piece).to_string();
        if !piece.is_empty() {
            segments.push(piece);
        }
        position = cut;
    }
    segments
}

/// Segmentation with explicit limits (used by the live service where the
/// admin page can tune segment sizes at runtime).
pub fn split_spoken_segments_with(
    text: &str,
    first_segment_chars: usize,
    segment_chars: usize,
) -> Vec<String> {
    let normalized = trim(text);
    if normalized.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = normalized.chars().collect();
    let length = chars.len();
    let mut segments: Vec<String> = Vec::new();
    let mut position = 0usize;
    while position < length {
        while position < length && is_trim_char(chars[position]) {
            position += 1;
        }
        if position >= length {
            break;
        }
        let limit = if segments.is_empty() {
            first_segment_chars.max(1)
        } else {
            segment_chars.max(1)
        };
        let mut cut = segment_cut(&chars, position, limit);
        if cut <= position {
            cut = length.min(position + 1);
        }
        let piece: String = chars[position..cut].iter().collect();
        let piece = trim(&piece).to_string();
        if !piece.is_empty() {
            segments.push(piece);
        }
        position = cut;
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_markdown_and_urls() {
        let cleaned = clean_text(
            "**你好**，这是一条 Edge TTS 测试消息。[详情](https://example.com)\n\n```rust\nfn main() {}\n```\n\n- 第一项\n1. 第二项\n| a | b |\n|---|---|\n| c | d |\n> 引用",
        );
        assert_eq!(
            cleaned,
            "你好，这是一条 Edge TTS 测试消息。详情 第一项 第二项 a b c d 引用"
        );
    }

    #[test]
    fn cleans_control_characters_and_whitespace() {
        assert_eq!(clean_text("a\u{0001}b\t\tc\r\nd\u{007f}e"), "a b c d e");
    }

    #[test]
    fn truncation_prefers_sentence_then_word_then_hard_cut() {
        assert_eq!(truncate_chars("一二三。四五", 4), "一二三。");
        assert_eq!(truncate_chars("hello world again", 12), "hello world");
        assert_eq!(truncate_chars("abcdefghij", 5), "abcde");
        assert_eq!(truncate_chars("short", 10), "short");
        // Punctuation before the minimum keep length (40%) is ignored.
        assert_eq!(truncate_chars("a。bcdefghijklmnop", 10), "a。bcdefghi");
        assert_eq!(truncate_chars("a。bcdefghij", 5), "a。");
    }

    #[test]
    fn spoken_text_prepends_label_and_punctuation() {
        assert_eq!(
            build_spoken_text("**你好**世界", Some("测试"), 300),
            "测试。你好世界"
        );
        assert_eq!(
            build_spoken_text("你好世界", Some("标题："), 300),
            "标题：你好世界"
        );
        assert_eq!(build_spoken_text("   ", Some("测试"), 300), "");
        assert_eq!(build_spoken_text("正文", None, 300), "正文");
    }

    #[test]
    fn short_text_is_one_segment() {
        assert_eq!(split_spoken_segments("你好。"), vec!["你好。"]);
    }

    #[test]
    fn segments_cover_cleaned_spoken_text() {
        let spoken = build_spoken_text(
            "**你好**，这是一条 Edge TTS 测试消息。[详情](https://example.com)",
            Some("定时任务：热点速递"),
            300,
        );
        let segments = split_spoken_segments(&spoken);
        assert!(!segments.is_empty());
        let joined: String = segments.concat();
        let strip =
            |value: &str| -> String { value.chars().filter(|ch| !ch.is_whitespace()).collect() };
        assert_eq!(strip(&joined), strip(&spoken));
    }

    #[test]
    fn segment_limits_and_order() {
        let long_text = "市场早报：今天的重点新闻包括多个板块的变化，投资者需要关注成交量与政策消息。科技板块表现活跃，消费板块走势平稳，能源板块小幅调整。分析师建议保持关注，并根据自身情况谨慎决策。";
        let spoken = build_spoken_text(long_text, Some("定时任务：热点速递"), 300);
        let segments = split_spoken_segments(&spoken);
        assert!(segments.len() > 2);
        assert!(segments.iter().all(|segment| !segment.is_empty()));
        assert!(segments[0].chars().count() <= config::DEFAULT_FIRST_SEGMENT_CHARS as usize);
        for segment in &segments[1..] {
            assert!(segment.chars().count() <= config::DEFAULT_SEGMENT_CHARS as usize);
        }
        assert_eq!(segments.concat(), spoken);
    }

    #[test]
    fn whitespace_between_english_segments_is_preserved_as_words() {
        let spoken = "Hello world. This is a sentence with several words! And another sentence follows here.";
        let segments = split_spoken_segments(spoken);
        assert!(segments.len() > 1);
        assert_eq!(segments.join(" "), spoken);
        for segment in &segments {
            assert!(!segment.starts_with(' '));
            assert!(!segment.ends_with(' '));
        }
    }

    #[test]
    fn custom_limits_are_honored() {
        let spoken = "第一句。第二句。第三句。第四句。第五句。第六句。第七句。";
        let segments = split_spoken_segments_with(spoken, 10, 20);
        assert!(segments.len() > 1);
        assert!(segments[0].chars().count() <= 10);
    }
}
