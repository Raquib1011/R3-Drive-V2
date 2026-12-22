//! Subtitle files (SRT, WebVTT, and the words of ASS/SSA) turned into timed
//! lines for the PC's player. The phone's player reads them itself.

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// More lines than any film has.
const MAX_CUES: usize = 20_000;

pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = if text.contains("[Events]") { ass(&text) } else { srt(&text) };
    cues.retain(|c| c.end > c.start && !c.text.is_empty());
    cues.truncate(MAX_CUES);
    cues
}

/// "01:02:03,450", "02:03.45" or "1:02:03.45" in seconds.
fn time(s: &str) -> Option<f64> {
    let mut secs = 0.0;
    let mut parts = 0;
    for p in s.trim().split(':') {
        let n: f64 = p.replace(',', ".").parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)?;
        secs = secs * 60.0 + n;
        parts += 1;
    }
    (2..=3).contains(&parts).then_some(secs)
}

/// SRT and WebVTT: a line with "-->", then text up to an empty line.
fn srt(text: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some((a, b)) = line.split_once("-->") else { continue };
        // WebVTT may put a position after the end time.
        let (Some(start), Some(end)) = (time(a), b.split_whitespace().next().and_then(time)) else { continue };
        let words: Vec<&str> = lines.by_ref().take_while(|l| !l.trim().is_empty()).collect();
        cues.push(Cue { start, end, text: clean(&words.join("\n")) });
    }
    cues
}

fn ass(text: &str) -> Vec<Cue> {
    // Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
    let (mut start, mut end, mut words, mut count) = (1, 2, 9, 10);
    let mut cues = Vec::new();
    for line in text.split("[Events]").nth(1).unwrap_or_default().lines() {
        if let Some(f) = line.strip_prefix("Format:") {
            let names: Vec<&str> = f.split(',').map(str::trim).collect();
            let at = |n: &str| names.iter().position(|x| x.eq_ignore_ascii_case(n));
            if let (Some(s), Some(e), Some(t)) = (at("Start"), at("End"), at("Text")) {
                (start, end, words, count) = (s, e, t, names.len());
            }
        } else if let Some(d) = line.strip_prefix("Dialogue:") {
            let fields: Vec<&str> = d.splitn(count, ',').collect();
            let get = |i: usize| fields.get(i).copied().unwrap_or_default();
            // {\p1}: a drawing, not words.
            let said = get(words);
            if let (Some(start), Some(end), false) = (time(get(start)), time(get(end)), said.contains("\\p1")) {
                let said = said.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
                cues.push(Cue { start, end, text: clean(&said) });
            }
        }
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    cues
}

/// Keeps italic, bold and underline. Other tags and {\an8} codes go; other
/// signs are written so they show as themselves.
fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        let skip = match c {
            '{' if after.starts_with('\\') => after.find('}').map(|i| i + 1),
            '<' => after.find('>').filter(|i| *i < 200).map(|i| {
                let tag = after[..i].trim().to_ascii_lowercase();
                if matches!(tag.as_str(), "i" | "b" | "u" | "/i" | "/b" | "/u") {
                    out.push_str(&format!("<{tag}>"));
                }
                i + 1
            }),
            _ => None,
        };
        match (skip, c) {
            (Some(n), _) => {
                rest = &after[n..];
                continue;
            }
            (None, '<') => out.push_str("&lt;"),
            (None, '&') if after.starts_with("amp;") || after.starts_with("lt;") || after.starts_with("gt;") => out.push('&'),
            (None, '&') => out.push_str("&amp;"),
            _ => out.push(c),
        }
        rest = after;
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: f64, end: f64, text: &str) -> Cue {
        Cue { start, end, text: text.into() }
    }

    #[test]
    fn reads_srt_and_webvtt() {
        let srt = "1\r\n00:00:01,500 --> 00:00:03,000\r\n{\\an8}<i>Hi</i> <font color=\"red\">you</font>\r\nR&D < 3\r\n\r\n2\r\n01:00:00,000 --> 01:00:01,000\r\nLate\r\n";
        assert_eq!(parse(srt), [cue(1.5, 3.0, "<i>Hi</i> you\nR&amp;D &lt; 3"), cue(3600.0, 3601.0, "Late")]);
        let vtt = "WEBVTT\n\nNOTE x\n\n00:01.000 --> 00:02.500 align:start line:0\nHey &amp; ho\n";
        assert_eq!(parse(vtt), [cue(1.0, 2.5, "Hey &amp; ho")]);
    }

    #[test]
    fn reads_the_words_of_ass() {
        let ass = "[Script Info]\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                   Dialogue: 0,0:00:05.00,0:00:06.50,Default,,0,0,0,,{\\i1}Well, hello\\Nthere\n\
                   Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,First\n\
                   Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\p1}m 0 0 l 1 1\n";
        assert_eq!(parse(ass), [cue(1.0, 2.0, "First"), cue(5.0, 6.5, "Well, hello\nthere")]);
    }

    #[test]
    fn odd_files_give_nothing_instead_of_failing() {
        for bad in ["", "-->", "a --> b\nx", "00:00:02,000 --> 00:00:01,000\nbackwards", "nan:00 --> 1:00\nx", "[Events]\nDialogue: 0"] {
            assert!(parse(bad).is_empty(), "{bad:?}");
        }
        assert_eq!(clean("a < b {not a code} <"), "a &lt; b {not a code} &lt;");
        assert_eq!(clean("{\\an8 never closed é"), "{\\an8 never closed é");
    }
}
