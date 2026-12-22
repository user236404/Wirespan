// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

//! Article-title sanitization. Port of NNW
//! `Shared/Extensions/ArticleStringFormatter.sanitizedTitle` (commits
//! 3eac947dd, de464b6a3): a title may carry inline HTML, and the
//! detail pane wants the harmless subset rendered (`<em>`, `<b>`,
//! `<abbr>`) while everything else is neutralized.
//!
//! A tag is allowed or disallowed by its name alone (the leading run
//! of ASCII letters after any `/`), so `<abbr title="…">` is `abbr`.
//!
//! Behavior per (allowed, for_html) combination:
//! - allowed tag, for_html=true: tag preserved (`<b>Bold</b>`).
//! - allowed tag, for_html=false: tag dropped, contents kept.
//! - disallowed tag, for_html=true: tag escaped as `&lt;...&gt;`.
//! - disallowed tag, for_html=false: tag preserved literally.
//!
//! The HTML form goes into the article page unescaped, so where upstream
//! copies a tag through, it is rebuilt here: only [`SAFE_ATTRIBUTES`]
//! survive, a `<` inside a tag is escaped too, and tags left open are
//! closed. Otherwise `<x <iframe src=…>` put a real frame in the page,
//! `<b style="position:fixed…">` could cover it, and a stray `<b>` made
//! the whole article bold.
//!
//! An unclosed tag never gains a synthesized `>` (NNW issue #4742: a
//! title like `<16s in UK…` must not grow one).

use std::borrow::Cow;

/// The NNW allowlist: inline, presentation-only tags.
const ALLOWED_TAGS: &[&str] = &[
    "abbr", "b", "bdi", "bdo", "cite", "code", "del", "dfn", "em", "i", "ins", "kbd", "mark", "q",
    "s", "samp", "small", "strong", "sub", "sup", "time", "u", "var",
];

/// Attributes an allowed tag keeps: they carry meaning (`<abbr title>`,
/// `<bdo dir>`, `<time datetime>`) and can't style or load anything.
const SAFE_ATTRIBUTES: &[&str] = &["title", "dir", "lang", "datetime"];

/// Sanitize a title that may contain HTML. See the module docs for
/// the behavior matrix.
pub fn sanitized_title(title: &str, for_html: bool) -> String {
    let mut out = String::with_capacity(title.len());
    // Allowed tags opened and not closed yet.
    let mut open: Vec<&str> = Vec::new();
    let mut rest = title;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after = &rest[lt + 1..];
        let (tag, closed) = match after.find('>') {
            Some(gt) => (&after[..gt], true),
            None => (after, false),
        };
        // Empty tag body: drop the `<`; a trailing `>` is literal text.
        if tag.is_empty() {
            rest = after;
            continue;
        }
        rest = if closed { &after[tag.len() + 1..] } else { "" };

        let (closing, body) = match tag.strip_prefix('/') {
            Some(body) => (true, body),
            None => (false, tag),
        };
        let name_len = body
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(body.len());
        let (name, attributes) = body.split_at(name_len);
        // An exact match, as in NNW's lookup: `<EM>` is not allowed.
        let allowed = ALLOWED_TAGS.contains(&name);
        match (allowed, for_html) {
            (true, false) => {}
            (true, true) if closed && closing => {
                // Close what was opened inside it first; a closing tag
                // that never had an opening one goes.
                if open.contains(&name) {
                    while let Some(inner) = open.pop() {
                        out.push_str(&format!("</{inner}>"));
                        if inner == name {
                            break;
                        }
                    }
                }
            }
            (true, true) if closed => {
                out.push('<');
                out.push_str(name);
                push_safe_attributes(attributes, &mut out);
                out.push('>');
                open.push(name);
            }
            (_, true) => {
                out.push_str("&lt;");
                out.push_str(&tag.replace('<', "&lt;"));
                if closed {
                    out.push_str("&gt;");
                }
            }
            (false, false) => {
                out.push('<');
                out.push_str(tag);
                if closed {
                    out.push('>');
                }
            }
        }
    }
    out.push_str(rest);
    for name in open.into_iter().rev() {
        out.push_str(&format!("</{name}>"));
    }
    out
}

/// Append the `name="value"` pairs of a tag that [`SAFE_ATTRIBUTES`]
/// names. Unquoted values and anything else that doesn't have that shape
/// end the scan, so what follows them is dropped.
fn push_safe_attributes(attributes: &str, out: &mut String) {
    let mut rest = attributes.trim_start();
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].trim();
        let value = rest[eq + 1..].trim_start();
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            return;
        };
        let Some(len) = value[1..].find(quote) else {
            return;
        };
        if SAFE_ATTRIBUTES.contains(&name) {
            let value = value[1..=len].replace('"', "&quot;").replace('<', "&lt;");
            out.push_str(&format!(" {name}=\"{value}\""));
        }
        rest = value[len + 2..].trim_start();
    }
}

/// HTML for a plain-text article body (NNW `d795983c9`,
/// `RSCore.String.convertingPlainTextToHTML`): escaped, blank lines as
/// paragraph breaks, other line breaks as `<br>`, and URLs as links.
/// Feeds whose items carry only plain text (no `content_html`) would
/// otherwise inject raw text into the HTML pipeline, unescaped and
/// unlinked.
///
/// Recorded divergence: upstream linkifies with `NSDataDetector` (ICU,
/// finds bare `www.` hosts and trailing punctuation intelligently);
/// we scan for `http://`, `https://`, and `mailto:` runs by hand (the
/// no-regex discipline) and trim common trailing punctuation from a
/// run. Same no-new-dependency trade the other scanners make.
pub fn plain_text_to_html(text: &str) -> String {
    fn escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                _ => out.push(c),
            }
        }
        out
    }

    /// Length of a URL starting at `i` (`http(s)://…` / `mailto:…`),
    /// stopping at whitespace or a closing bracket/quote. Trailing
    /// sentence punctuation (`.,;:!?)`]` + closing quotes) is left out
    /// of the run so "see https://x.example/a." links the address.
    fn url_run_len(bytes: &[u8], i: usize) -> Option<usize> {
        let rest = &bytes[i..];
        let starts = rest.starts_with(b"http://")
            || rest.starts_with(b"https://")
            || rest.starts_with(b"mailto:");
        if !starts {
            return None;
        }
        let mut j = i;
        while j < bytes.len() {
            let b = bytes[j];
            if b.is_ascii_whitespace()
                || matches!(b, b'<' | b'>' | b'"' | b'\'' | b'`' | b')' | b']' | b'}')
            {
                break;
            }
            j += 1;
        }
        // Trim trailing sentence punctuation off the run end.
        while j > i
            && matches!(
                bytes[j - 1],
                b'.' | b',' | b';' | b':' | b'!' | b'?' | b'"' | b'\'' | b'`'
            )
        {
            j -= 1;
        }
        if j <= i { None } else { Some(j - i) }
    }

    /// One line, escaped, with URL runs wrapped in anchors. The href
    /// and the text are both escaped (the href attribute needs quotes
    /// escaped too, which `escape` covers).
    fn linkified_escaped_line(line: &str) -> String {
        let bytes = line.as_bytes();
        let mut out = String::with_capacity(line.len());
        let mut i = 0usize;
        while i < line.len() {
            if let Some(len) = url_run_len(bytes, i) {
                let url = &line[i..i + len];
                out.push_str("<a href=\"");
                out.push_str(&escape(url));
                out.push_str("\">");
                out.push_str(&escape(url));
                out.push_str("</a>");
                i += len;
                continue;
            }
            // Copy one char (keeps UTF-8 whole; URL starts are ASCII,
            // so a non-match position just walks one char forward).
            let (off, c) = line[i..]
                .char_indices()
                .next()
                .map(|(off, c)| (i + off, c))
                .expect("i is a char boundary");
            let end = off + c.len_utf8();
            out.push_str(&escape(&line[off..end]));
            i = end;
        }
        out
    }

    let normalized = text.replace("\r\n", "\n");
    let mut paragraphs: Vec<String> = Vec::new();
    let mut paragraph_lines: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if line.trim().is_empty() {
            if !paragraph_lines.is_empty() {
                paragraphs.push(format!("<p>{}</p>", paragraph_lines.join("<br>\n")));
                paragraph_lines.clear();
            }
        } else {
            paragraph_lines.push(linkified_escaped_line(line));
        }
    }
    if !paragraph_lines.is_empty() {
        paragraphs.push(format!("<p>{}</p>", paragraph_lines.join("<br>\n")));
    }
    paragraphs.join("\n")
}

/// Decode HTML character references: every named one HTML5 has, and
/// numeric ones. One pass, so `&amp;lt;` reads `&lt;`. Anything that isn't
/// a reference stays as it is.
pub fn decode_entities(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        match entity_name(rest) {
            Some(name) if push_entity(name, &mut out) => rest = &rest[name.len() + 1..],
            _ => out.push('&'),
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// What is between a `&` and its `;`, if `text` (all after the `&`) starts
/// with anything that could be a reference.
fn entity_name(text: &str) -> Option<&str> {
    /// `CounterClockwiseContourIntegral`, the longest name.
    const MAX_NAME: usize = 31;

    let end = text.bytes().take(MAX_NAME + 1).position(|b| b == b';')?;
    Some(&text[..end])
}

/// Append the text `&name;` stands for. Appends nothing and returns false
/// if there is no such reference.
pub(crate) fn push_entity(name: &str, out: &mut String) -> bool {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        };
        match code.ok().and_then(char::from_u32) {
            Some(c) => out.push(c),
            None => return false,
        }
    } else {
        match quick_xml::escape::resolve_html5_entity(name) {
            Some(text) => out.push_str(text),
            None => return false,
        }
    }
    true
}

/// `xml` with every `&` that doesn't start a reference written `&amp;`, so
/// that a strict parser accepts it.
pub(crate) fn escape_bare_ampersands(xml: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0;
    for (at, _) in xml.match_indices('&') {
        let valid =
            entity_name(&xml[at + 1..]).is_some_and(|name| push_entity(name, &mut String::new()));
        if !valid {
            out.push_str(&xml[copied..=at]);
            out.push_str("amp;");
            copied = at + 1;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(xml);
    }
    out.push_str(&xml[copied..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_makes_paragraphs_and_brs() {
        // NNW d795983c9 shape: blank lines split paragraphs; single
        // newlines become <br>. CRLF normalizes first.
        assert_eq!(
            plain_text_to_html("one\ntwo\n\nthree"),
            "<p>one<br>\ntwo</p>\n<p>three</p>"
        );
        assert_eq!(
            plain_text_to_html("one\r\ntwo\r\n\r\nthree"),
            "<p>one<br>\ntwo</p>\n<p>three</p>"
        );
        // Leading/trailing blank lines produce no empty paragraphs.
        assert_eq!(plain_text_to_html("\n\nhello\n\n"), "<p>hello</p>");
        assert_eq!(plain_text_to_html(""), "");
    }

    #[test]
    fn plain_text_escapes_html() {
        assert_eq!(
            plain_text_to_html("a < b & c > d \"quoted\""),
            "<p>a &lt; b &amp; c &gt; d &quot;quoted&quot;</p>"
        );
    }

    #[test]
    fn plain_text_linkifies_urls_with_safe_trailing_punctuation() {
        // The address links; the sentence period stays outside.
        assert_eq!(
            plain_text_to_html("see https://example.com/a."),
            "<p>see <a href=\"https://example.com/a\">https://example.com/a</a>.</p>"
        );
        assert_eq!(
            plain_text_to_html("http://example.com/x and mailto:me@example.com"),
            "<p><a href=\"http://example.com/x\">http://example.com/x</a> and \
             <a href=\"mailto:me@example.com\">mailto:me@example.com</a></p>"
        );
        // A URL in parentheses: the closing paren ends the run.
        assert_eq!(
            plain_text_to_html("(https://example.com/y)"),
            "<p>(<a href=\"https://example.com/y\">https://example.com/y</a>)</p>"
        );
        // An ampersand inside the URL is escaped in both href and text.
        assert_eq!(
            plain_text_to_html("https://example.com/q?a=1&b=2"),
            "<p><a href=\"https://example.com/q?a=1&amp;b=2\">https://example.com/q?a=1&amp;b=2</a></p>"
        );
        // Bare hosts (no scheme) stay plain: the scanner's documented
        // divergence from NSDataDetector.
        assert_eq!(
            plain_text_to_html("visit example.com today"),
            "<p>visit example.com today</p>"
        );
    }

    #[test]
    fn plain_text_preserves_multibyte_text() {
        assert_eq!(
            plain_text_to_html("こんにちは世界"),
            "<p>こんにちは世界</p>"
        );
    }

    #[test]
    fn plain_title_passes_through() {
        assert_eq!(sanitized_title("A plain title", true), "A plain title");
        assert_eq!(sanitized_title("A plain title", false), "A plain title");
        assert_eq!(sanitized_title("", true), "");
    }

    #[test]
    fn allowed_tag_preserved_for_html() {
        assert_eq!(
            sanitized_title("<em>Word</em> up", true),
            "<em>Word</em> up"
        );
        assert_eq!(sanitized_title("<b>Bold</b>", true), "<b>Bold</b>");
    }

    #[test]
    fn allowed_tag_dropped_for_plain_text() {
        assert_eq!(sanitized_title("<em>Word</em> up", false), "Word up");
        assert_eq!(sanitized_title("<b>Bold</b>", false), "Bold");
    }

    #[test]
    fn disallowed_tag_escaped_for_html() {
        assert_eq!(
            sanitized_title("<script>x</script>", true),
            "&lt;script&gt;x&lt;/script&gt;"
        );
        assert_eq!(
            sanitized_title("a <div>b</div>", true),
            "a &lt;div&gt;b&lt;/div&gt;"
        );
    }

    #[test]
    fn disallowed_tag_preserved_literally_for_plain_text() {
        assert_eq!(sanitized_title("<div>b</div>", false), "<div>b</div>");
    }

    #[test]
    fn attributes_are_ignored_for_matching() {
        // <abbr title="…"> is recognized as abbr, and the preserved
        // form keeps its attributes verbatim.
        assert_eq!(
            sanitized_title("<abbr title=\"HyperText\">HT</abbr>", true),
            "<abbr title=\"HyperText\">HT</abbr>"
        );
        // Disallowed with attributes: whole body escaped.
        assert_eq!(
            sanitized_title("<a href=\"x\">y</a>", true),
            "&lt;a href=\"x\"&gt;y&lt;/a&gt;"
        );
    }

    #[test]
    fn unclosed_tag_gains_no_synthesized_gt() {
        // NNW #4742: `<16s in UK` must not grow a trailing `>`.
        assert_eq!(sanitized_title("<16s in UK", true), "&lt;16s in UK");
        assert_eq!(sanitized_title("<16s in UK", false), "<16s in UK");
        // Unclosed allowed tag, for_html: escaped. Left as it was, it ran
        // into the page's own markup after the title.
        assert_eq!(sanitized_title("before <em", true), "before &lt;em");
        // Unclosed allowed tag, plain text: dropped entirely.
        assert_eq!(sanitized_title("before <em", false), "before ");
    }

    #[test]
    fn a_title_cannot_carry_markup_past_the_allowlist() {
        // A tag inside a tag: the browser would read it as a real one.
        assert_eq!(
            sanitized_title("<x <iframe src=\"https://evil.example\">", true),
            "&lt;x &lt;iframe src=\"https://evil.example\"&gt;"
        );
        assert_eq!(
            sanitized_title("<b <style>*{display:none}</style>", true),
            "<b>*{display:none}&lt;/style&gt;</b>"
        );
        // Attributes that style, load or run something go.
        assert_eq!(
            sanitized_title(
                "<b style=\"position:fixed;inset:0\" onclick='x()'>Hi</b>",
                true
            ),
            "<b>Hi</b>"
        );
        assert_eq!(
            sanitized_title("<abbr class=x title=\"HyperText\">HT</abbr>", true),
            "<abbr>HT</abbr>"
        );
        assert_eq!(
            sanitized_title("<abbr title='say \"<b>\"'>HT</abbr>", true),
            "<abbr>\"'>HT</abbr>"
        );
    }

    #[test]
    fn tags_left_open_are_closed_in_order() {
        assert_eq!(
            sanitized_title("<b>All <i>of it", true),
            "<b>All <i>of it</i></b>"
        );
        assert_eq!(
            sanitized_title("<b>a<i>b</b>c</i>", true),
            "<b>a<i>b</i></b>c"
        );
        assert_eq!(sanitized_title("done</b>", true), "done");
    }

    #[test]
    fn empty_tag_body_emits_nothing_and_keeps_trailing_gt() {
        // `<>`: the `<` is skipped, the `>` is next-iteration literal.
        assert_eq!(sanitized_title("a<>b", true), "a>b");
    }

    #[test]
    fn tag_matching_is_case_sensitive_like_nnw() {
        // NNW's byte-set lookup is exact: `<EM>` is not in the
        // lowercase allowlist, so it is treated as disallowed.
        // Deliberately ported as-is (match the weird edges).
        assert_eq!(
            sanitized_title("<EM>x</EM>", true),
            "&lt;EM&gt;x&lt;/EM&gt;"
        );
        assert_eq!(sanitized_title("<EM>x</EM>", false), "<EM>x</EM>");
    }

    #[test]
    fn non_ascii_content_passes_through() {
        assert_eq!(
            sanitized_title("Curiosité <em>déçue</em>", true),
            "Curiosité <em>déçue</em>"
        );
        assert_eq!(
            sanitized_title("Curiosité <em>déçue</em>", false),
            "Curiosité déçue"
        );
    }

    #[test]
    fn entities_decode_once() {
        assert_eq!(decode_entities("Tom &amp; Jerry"), "Tom & Jerry");
        assert_eq!(decode_entities("&amp;lt;b&amp;gt;"), "&lt;b&gt;");
        assert_eq!(decode_entities("&#39;&#x2014;&eacute;&zwj;"), "'—é\u{200d}");
        // quick-xml before 0.43 had these and 442 others wrong.
        assert_eq!(decode_entities("&alpha;&Scaron;"), "αŠ");
        assert_eq!(
            decode_entities("AT&T; &nope; &#xD800; & &"),
            "AT&T; &nope; &#xD800; & &"
        );
    }

    /// The search for the `;` must not cut a multi-byte character in two.
    #[test]
    fn a_bare_ampersand_before_other_alphabets_is_fine() {
        for n in 0..40 {
            let text = format!("&{}ééé — 日本語", "x".repeat(n));
            assert_eq!(decode_entities(&text), text);
        }
    }

    #[test]
    fn only_bare_ampersands_are_escaped() {
        assert_eq!(
            escape_bare_ampersands("?a=1&b=2&amp;c=3 &#8212; R&D &eacute;"),
            "?a=1&amp;b=2&amp;c=3 &#8212; R&amp;D &eacute;"
        );
        assert!(matches!(
            escape_bare_ampersands("a &lt; b"),
            Cow::Borrowed(_)
        ));
    }
}
