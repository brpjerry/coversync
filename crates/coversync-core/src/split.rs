//! Splitting tags that name people into one name each.
//!
//! A tag can join several names with a phrase, "Ado feat. Eve" or
//! "Hoshizora Rin (CV. Iida Riho)". Library setup lists such phrases; the
//! import and MusicBrainz's suggestions put the separator in their place, and
//! filters offer each name on its own.

use std::collections::HashMap;
use std::ops::Range;

use crate::substitute::Substitute;
use crate::{Error, Result};

/// Tag kinds that name people, the only ones split at phrases. Sort names
/// are left alone: they sort the credit as a whole.
pub const PEOPLE: &[&str] = &[
    "artist",
    "album_artist",
    "artists",
    "album_artists",
    "composer",
    "lyricist",
    "writer",
    "arranger",
    "conductor",
    "performer",
    "producer",
    "engineer",
    "mix_engineer",
    "mix_dj",
    "remixer",
    "director",
    "original_artist",
    "original_lyricist",
];

/// Other tags that hold several values joined by the separator: the ones
/// MusicBrainz's suggestions join.
const LISTS: &[&str] = &[
    "genre",
    "release_type",
    "mb_artist_id",
    "mb_release_artist_id",
];

/// Whether `kind` holds several values joined by the separator: names, and
/// the others in [`LISTS`]. Substitutions change each on its own.
pub fn holds_several(kind: &str) -> bool {
    PEOPLE.contains(&kind) || LISTS.contains(&kind)
}

/// Longer than this, a substitution's result is dropped, so rules feeding
/// each other can't grow a tag without bound.
const SUBSTITUTED_BYTES: usize = 1 << 20;

/// Phrases Library setup starts with.
pub const DEFAULT_PHRASES: &[&str] = &["feat.", "ft.", "featuring", "(CV"];

/// At most this many phrases, of at most `PHRASE_CHARS` characters each.
const MAX_PHRASES: usize = 32;
const PHRASE_CHARS: usize = 32;

/// Opening brackets, as folded, and the brackets that close them.
const BRACKETS: &[(char, char)] = &[('(', ')'), ('[', ']'), ('{', '}'), ('【', '】')];

/// Lists of names are punctuated with these; where a phrase split two
/// names, neither starts or ends with one, e.g. after "Rin (CV. Iida Riho),
/// Hanayo (CV. Kubo Yurika)". An `&` goes only standing alone: "&TEAM"
/// keeps its own.
const LIST_PUNCTUATION: &[char] = &[',', '、', ';', '/', '×'];

/// For matching: full-width forms as ASCII ("（ＣＶ：" as "(CV:"), and
/// ASCII letters in lower case.
fn fold(c: char) -> char {
    let c = match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '\u{3000}' => ' ',
        _ => c,
    };
    c.to_ascii_lowercase()
}

/// The values `separator` joins in `value`, trimmed and non-empty. A
/// separator inside brackets that close later doesn't count, so a group
/// credited with its members, "Unit (A; B)", is one value; a bracket never
/// closed is text.
pub fn split_values<'a>(value: &'a str, separator: &str) -> Vec<&'a str> {
    if separator.is_empty() {
        return Some(value.trim())
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect();
    }
    pieces(value, separator)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// `value` cut at each `separator` outside brackets (see [`split_values`]),
/// untrimmed.
fn pieces<'a, 's>(
    value: &'a str,
    separator: &'s str,
) -> impl Iterator<Item = &'a str> + use<'a, 's> {
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut inside: Vec<Range<usize>> = Vec::new();
    for (i, c) in value.char_indices() {
        let c = fold(c);
        if let Some(shut) = closing(c) {
            open.push((shut, i));
        } else if let Some(at) = open.iter().rposition(|(shut, _)| *shut == c) {
            inside.push(open[at].1..i);
            open.truncate(at);
        }
    }
    let mut from = 0;
    value
        .match_indices(separator)
        .filter(move |(at, _)| !inside.iter().any(|r| r.contains(at)))
        .map(|(at, s)| (at, at + s.len()))
        .chain(std::iter::once((value.len(), value.len())))
        .map(move |(start, end)| {
            let piece = &value[from..start];
            from = end;
            piece
        })
}

/// The first of the values `separator` joins in `value`, trimmed; None
/// when it has nothing but separators (see [`split_values`]).
pub fn first_value<'a>(value: &'a str, separator: &str) -> Option<&'a str> {
    if separator.is_empty() {
        return Some(value.trim()).filter(|s| !s.is_empty());
    }
    pieces(value, separator)
        .map(str::trim)
        .find(|s| !s.is_empty())
}

fn closing(open: char) -> Option<char> {
    BRACKETS.iter().find(|(o, _)| *o == open).map(|(_, c)| *c)
}

/// Text a name can be made of: anything but spaces, list punctuation and brackets.
fn names(text: &str) -> bool {
    text.chars().map(fold).any(|c| {
        !c.is_whitespace()
            && !LIST_PUNCTUATION.contains(&c)
            && c != '&'
            && !BRACKETS.iter().any(|(o, cl)| c == *o || c == *cl)
    })
}

/// Part of a word in a script written with spaces between words, so a
/// phrase can't start or end inside it: "x" isn't in "vōx". Chinese,
/// Japanese and Korean don't count, so "かめりあfeat.ななひら" splits.
fn word(c: char) -> bool {
    let u = c as u32;
    // Combining marks, as in a decomposed "vo\u{304}x".
    let mark = matches!(
        u,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    );
    (c.is_alphanumeric() || mark) && !cjk(u)
}

/// Hangul, kana and the CJK ideographs, with their symbols (the iteration
/// mark 々), compatibility and half-width forms: scripts written without
/// spaces between words.
fn cjk(u: u32) -> bool {
    matches!(
        u,
        0x1100..=0x11FF
            | 0x2E80..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7FF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFFDC
            | 0x1B000..=0x1B16F
            | 0x20000..=0x3FFFF
    )
}

/// `text` without list punctuation (and spaces) at its start.
fn trim_list_start(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let mut chars = text.chars();
        let Some(c) = chars.next().map(fold) else {
            return text;
        };
        let alone = chars.next().is_none_or(char::is_whitespace);
        if LIST_PUNCTUATION.contains(&c) || (c == '&' && alone) {
            text = &text[text.chars().next().map_or(0, char::len_utf8)..];
        } else {
            return text;
        }
    }
}

/// `text` without list punctuation (and spaces) at its end.
fn trim_list_end(mut text: &str) -> &str {
    loop {
        text = text.trim_end();
        let mut chars = text.chars().rev();
        let Some(c) = chars.next().map(fold) else {
            return text;
        };
        let alone = chars.next().is_none_or(char::is_whitespace);
        if LIST_PUNCTUATION.contains(&c) || (c == '&' && alone) {
            text = &text[..text.len() - text.chars().next_back().map_or(0, char::len_utf8)];
        } else {
            return text;
        }
    }
}

/// Library setup's phrases as saved: trimmed, without blanks or repeats
/// (as matched), and within limits.
pub fn normalize_phrases(phrases: Vec<String>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for p in phrases {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if p.chars().count() > PHRASE_CHARS || p.chars().any(char::is_control) {
            return Err(Error::Invalid(format!(
                "Split phrases can be at most {PHRASE_CHARS} characters and can't contain control characters."
            )));
        }
        let folded: String = p.chars().map(fold).collect();
        if !out
            .iter()
            .any(|o| o.chars().map(fold).collect::<String>() == folded)
        {
            out.push(p.to_string());
        }
    }
    if out.len() > MAX_PHRASES {
        return Err(Error::Invalid(format!(
            "At most {MAX_PHRASES} split phrases are allowed."
        )));
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct Phrase {
    /// Folded.
    chars: Vec<char>,
    /// Starts with an opening bracket, like "(CV".
    opens: bool,
    /// Starts or ends inside a word, so it must not run on into one:
    /// "feat" isn't in "feature".
    word_start: bool,
    word_end: bool,
}

/// How Library setup splits tags that hold several values: at the
/// separator, and in tags that name people, at its phrases too. The
/// import and MusicBrainz's suggestions then run its substitutions. The
/// default splits nothing.
#[derive(Debug, Clone, Default)]
pub struct Splitter {
    separator: String,
    phrases: Vec<Phrase>,
    substitutions: Vec<Substitute>,
}

impl Splitter {
    pub fn new(separator: &str, phrases: &[String]) -> Self {
        let mut phrases: Vec<Phrase> = phrases
            .iter()
            .map(|p| p.trim().chars().map(fold).collect::<Vec<char>>())
            .filter(|chars| !chars.is_empty())
            .map(|chars| Phrase {
                opens: closing(chars[0]).is_some(),
                word_start: word(chars[0]),
                word_end: word(chars[chars.len() - 1]),
                chars,
            })
            .collect();
        // The longest first, where one starts another.
        phrases.sort_by_key(|p| std::cmp::Reverse(p.chars.len()));
        Self {
            separator: separator.to_string(),
            phrases,
            substitutions: Vec::new(),
        }
    }

    /// With `substitutions` run, in order, once names are split.
    pub fn substituting(mut self, substitutions: Vec<Substitute>) -> Self {
        self.substitutions = substitutions;
        self
    }

    pub fn separator(&self) -> &str {
        &self.separator
    }

    /// The names in `value` of `kind`: split at the separator (but a
    /// collection, one name like "Steins;Gate"), and at the phrases if
    /// `kind` names people (and there is a separator to put in their
    /// place). Trimmed, without blanks or repeats.
    pub fn parts(&self, kind: &str, value: &str) -> Vec<String> {
        let cuts = if PEOPLE.contains(&kind) {
            self.cuts(value)
        } else {
            Vec::new()
        };
        let mut out: Vec<String> = Vec::new();
        let mut from = 0;
        let ends = cuts.iter().map(|c| (c.start, c.end));
        let segments = ends.chain(std::iter::once((value.len(), value.len())));
        for (i, (start, end)) in segments.enumerate() {
            let segment = &value[from..start];
            from = end;
            let pieces: Vec<&str> =
                if kind == crate::rules::COLLECTION || self.separator.trim().is_empty() {
                    vec![segment]
                } else {
                    pieces(segment, &self.separator).collect()
                };
            let last = pieces.len() - 1;
            for (j, raw) in pieces.into_iter().enumerate() {
                // List punctuation goes only where a phrase split the names.
                let mut piece = raw.trim();
                if i > 0 && j == 0 {
                    let cut = &value[cuts[i - 1].clone()];
                    let after_bracket = cut
                        .chars()
                        .map(fold)
                        .any(|c| BRACKETS.iter().any(|(_, close)| c == *close));
                    // Right against a phrase's closing bracket, an & joins
                    // the next credit: "Rin (CV:Riho)&Hanayo".
                    if after_bracket && raw.chars().next().map(fold) == Some('&') {
                        piece = &piece[piece.chars().next().map_or(0, char::len_utf8)..];
                    }
                    piece = trim_list_start(piece);
                }
                if i < cuts.len() && j == last {
                    piece = trim_list_end(piece);
                }
                if !piece.is_empty() && !out.iter().any(|o| o == piece) {
                    out.push(piece.to_string());
                }
            }
        }
        out
    }

    /// `value` of `kind` as the import and suggestions write it: names
    /// split, then substituted in; None when that changes nothing.
    pub fn rewrite(&self, kind: &str, value: &str) -> Option<String> {
        let split = self.split_names(kind, value);
        self.substitute(kind, split.as_deref().unwrap_or(value))
            .or(split)
    }

    /// Rewrite every value in `values`; returns the kinds split at phrases,
    /// and the kinds substitutions changed.
    pub fn rewrite_all(&self, values: &mut HashMap<String, String>) -> (Vec<String>, Vec<String>) {
        let mut split = Vec::new();
        let mut substituted = Vec::new();
        for (kind, value) in values.iter_mut() {
            if let Some(v) = self.split_names(kind, value) {
                *value = v;
                split.push(kind.clone());
            }
            if let Some(v) = self.substitute(kind, value) {
                *value = v;
                substituted.push(kind.clone());
            }
        }
        (split, substituted)
    }

    /// `value` of `kind` with the separator for each phrase that joins two
    /// names, or None when it has none (or `kind` doesn't name people).
    fn split_names(&self, kind: &str, value: &str) -> Option<String> {
        if !PEOPLE.contains(&kind) || self.separator.trim().is_empty() {
            return None;
        }
        if self.cuts(value).is_empty() {
            return None;
        }
        let joined = self.parts(kind, value).join(&self.separator);
        (joined != value && !joined.is_empty()).then_some(joined)
    }

    /// `value` of `kind` with the substitutions for `kind` run in turn, on
    /// each of its values if it [holds several](holds_several), trimmed.
    /// One that would leave nothing is skipped. None when nothing changed,
    /// or the result grew past [`SUBSTITUTED_BYTES`].
    fn substitute(&self, kind: &str, value: &str) -> Option<String> {
        let mut subs = self
            .substitutions
            .iter()
            .filter(|s| s.changes(kind))
            .peekable();
        subs.peek()?;
        let separator = if holds_several(kind) && !self.separator.trim().is_empty() {
            self.separator.as_str()
        } else {
            ""
        };
        let before = split_values(value, separator);
        let mut values: Vec<String> = before.iter().map(|v| v.to_string()).collect();
        for sub in subs {
            let next: Vec<String> = values
                .iter()
                .map(|v| sub.apply(v).trim().to_string())
                .filter(|v| !v.is_empty())
                .collect();
            if next.iter().map(String::len).sum::<usize>() > SUBSTITUTED_BYTES && next != values {
                return None;
            }
            if !next.is_empty() {
                values = next;
            }
        }
        (values != before).then(|| values.join(&self.separator))
    }

    /// Byte ranges of `value` to cut out: each phrase joining two names
    /// (with a `:` or `.` right after it, as in "(CV:" and "(CV."), and,
    /// where the phrase opens a bracket or follows one, that bracket and
    /// the one closing it.
    fn cuts(&self, value: &str) -> Vec<Range<usize>> {
        if self.phrases.is_empty() || self.separator.trim().is_empty() {
            return Vec::new();
        }
        let separator = self.separator.as_str();
        // Where the separator already splits the value.
        let boundaries: Vec<Range<usize>> = value
            .match_indices(separator)
            .map(|(p, s)| p..p + s.len())
            .collect();
        let at: Vec<usize> = value
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(value.len()))
            .collect();
        let folded: Vec<char> = value.chars().map(fold).collect();
        let n = folded.len();
        let mut cuts: Vec<Range<usize>> = Vec::new();
        // Where the name before the next phrase can start: after the last
        // phrase that split (its closing bracket doesn't count).
        let mut names_from = 0;
        let mut i = 0;
        while i < n {
            let Some((start, end, close)) = self
                .phrases
                .iter()
                .find_map(|p| self.match_at(p, &folded, i))
            else {
                i += 1;
                continue;
            };
            // A phrase that's only a bracket ("(") leaves one right inside
            // it ("(feat. Eve)") to take the bracket along.
            let inner = folded[end..].iter().position(|c| !c.is_whitespace());
            if end == start + 1
                && closing(folded[start]).is_some()
                && inner.is_some_and(|k| {
                    self.phrases
                        .iter()
                        .any(|p| !p.opens && self.match_at(p, &folded, end + k).is_some())
                })
            {
                i += 1;
                continue;
            }
            // A phrase running into the separator ("Feat." with separator
            // "." or ":" after it) isn't inside one value.
            if boundaries
                .iter()
                .any(|b| b.start < at[end] && at[start] < b.end)
            {
                i = end.max(i + 1);
                continue;
            }
            // Only between two names of the same value: "X JAPAN" isn't
            // split at a phrase "x", nor is "Little Feat.;Eve" at "feat.".
            let before = &value[names_from.min(at[start])..at[start]];
            let before = before.rsplit(separator).next().unwrap_or(before);
            let entry_end = value[at[end]..]
                .find(separator)
                .map_or(value.len(), |e| at[end] + e);
            let after = &value[at[end]..close.map_or(entry_end, |c| at[c].min(entry_end))];
            let rest = close
                .filter(|c| at[*c] < entry_end)
                .map_or("", |c| &value[at[c + 1]..entry_end]);
            if names(before) && (names(after) || names(rest)) {
                names_from = at[end];
                cuts.push(at[start]..at[end]);
                if let Some(c) = close {
                    cuts.push(at[c]..at[c + 1]);
                }
            }
            i = end.max(i + 1);
        }
        cuts.sort_by_key(|c| c.start);
        // A bracket closed inside a later phrase: keep the cuts apart.
        let mut out: Vec<Range<usize>> = Vec::new();
        for c in cuts {
            match out.last_mut() {
                Some(last) if c.start < last.end => last.end = last.end.max(c.end),
                _ => out.push(c),
            }
        }
        out
    }

    /// Phrase `p` at char `i` of `folded`: the chars to cut (from an
    /// opening bracket before it, if any, to past a `:` or `.` after it),
    /// and the bracket closing the one it opens.
    fn match_at(
        &self,
        p: &Phrase,
        folded: &[char],
        i: usize,
    ) -> Option<(usize, usize, Option<usize>)> {
        let n = folded.len();
        let mut end = i + p.chars.len();
        if end > n || folded[i..end] != p.chars[..] {
            return None;
        }
        if p.word_start && i > 0 && word(folded[i - 1]) {
            return None;
        }
        if p.word_end && end < n && word(folded[end]) {
            return None;
        }
        // "(CV:", "(CV.", "(CV :", "(CV :)", "feat.:"; but across spaces,
        // not punctuation of the next name's own (".que").
        let mut past = end;
        while past < n && folded[past].is_whitespace() {
            past += 1;
        }
        let alone = past == end
            || folded
                .get(past + 1)
                .is_none_or(|c| c.is_whitespace() || BRACKETS.iter().any(|(_, close)| c == close));
        if past < n && matches!(folded[past], ':' | '.') && alone {
            end = past + 1;
        }
        // The bracket the phrase opens, or one just before it: "(feat. Eve)".
        let (start, open) = if p.opens {
            (i, Some(folded[i]))
        } else {
            let before = folded[..i].iter().rposition(|c| !c.is_whitespace());
            match before {
                Some(b) if closing(folded[b]).is_some() => (b, Some(folded[b])),
                _ => (i, None),
            }
        };
        let close = open.and_then(|o| {
            let shut = closing(o)?;
            let mut depth = 0;
            for (k, c) in folded.iter().enumerate().skip(end) {
                if *c == o {
                    depth += 1;
                } else if *c == shut {
                    if depth == 0 {
                        return Some(k);
                    }
                    depth -= 1;
                }
            }
            None
        });
        Some((start, end, close))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split() -> Splitter {
        let phrases: Vec<String> = DEFAULT_PHRASES.iter().map(|p| p.to_string()).collect();
        Splitter::new(";", &phrases)
    }

    fn rw(s: &Splitter, value: &str) -> Option<String> {
        s.rewrite("artist", value)
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_first_value_ends_outside_brackets() {
        assert_eq!(
            first_value("Unit (A (B; C); D); Eve", "; "),
            Some("Unit (A (B; C); D)")
        );
        assert_eq!(first_value("; Unit (A; B); Eve", "; "), Some("Unit (A; B)"));
        assert_eq!(first_value(" ; ; ", "; "), None);
        // No separator: the value whole.
        assert_eq!(first_value(" Ado; Eve ", ""), Some("Ado; Eve"));
        assert_eq!(first_value("  ", " "), None);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_bracket_phrase_lists_a_group_and_its_members() {
        // The live phrases (2026-12-01) and a romanized MusicBrainz credit,
        // "情報処理部（大久保瑠美、津田美波、種田梨沙）".
        let mut phrases: Vec<String> = [
            "feat.",
            "ft.",
            "featuring",
            "(CV",
            "vs.",
            "x",
            "with",
            "×",
            "&",
            ",",
        ]
        .iter()
        .map(|p| p.to_string())
        .collect();
        let credit = "Jouhoushori-bu (Ookubo Rumi, Tsuda Minami, Taneda Risa)";
        // Without "(": the members are split inside the brackets.
        assert_eq!(
            Splitter::new("; ", &phrases)
                .rewrite("album_artist", credit)
                .as_deref(),
            Some("Jouhoushori-bu (Ookubo Rumi; Tsuda Minami; Taneda Risa)")
        );
        // With it, the brackets go: one list of names.
        phrases.push("(".into());
        let s = Splitter::new("; ", &phrases);
        assert_eq!(
            s.rewrite("album_artist", credit).as_deref(),
            Some("Jouhoushori-bu; Ookubo Rumi; Tsuda Minami; Taneda Risa")
        );
        // Full-width brackets as well, and "(CV" still takes its own.
        assert_eq!(
            s.rewrite("artist", "Aioi Yukko（Honda Mariko）").as_deref(),
            Some("Aioi Yukko; Honda Mariko")
        );
        assert_eq!(
            s.rewrite("artist", "Rin (CV. Iida Riho), Hanayo (CV: Kubo Yurika)")
                .as_deref(),
            Some("Rin; Iida Riho; Hanayo; Kubo Yurika")
        );
        // A phrase inside the brackets still takes them along, as without "(".
        for value in [
            "Ado (feat. Eve)",
            "Ado (with Eve)",
            "Ado（feat. Eve）",
            "Ado ( ft. Eve )",
        ] {
            assert_eq!(
                s.rewrite("artist", value).as_deref(),
                Some("Ado; Eve"),
                "{value}"
            );
        }
        // A title isn't split, and a bracket with no name before it stays.
        assert_eq!(s.rewrite("title", "Seeno! (Instrumental)"), None);
        assert_eq!(s.rewrite("artist", "(K)NoW_NAME"), None);
    }

    // A group credited with its members in brackets stays one name, in the
    // filters and for the substitutions, as it does in folder names.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_group_with_its_members_in_brackets_is_one_name() {
        use crate::substitute::Substitution;
        let group = "Jouhoushori-bu (Ookubo Rumi; Tsuda Minami; Taneda Risa)";
        let s = Splitter::new("; ", &[]);
        assert_eq!(s.parts("artist", group), [group]);
        assert_eq!(
            s.parts("artist", "Unit (A; B); Eve; Ado"),
            ["Unit (A; B)", "Eve", "Ado"]
        );
        // Cut at a phrase after the brackets, too.
        let feat = Splitter::new("; ", &["feat.".into()]);
        assert_eq!(
            feat.parts("artist", "Unit (A; B) feat. Eve"),
            ["Unit (A; B)", "Eve"]
        );
        // With "(" among the phrases, the group and its members are names.
        assert_eq!(
            Splitter::new("; ", &["(".into()]).parts("artist", group),
            [
                "Jouhoushori-bu",
                "Ookubo Rumi",
                "Tsuda Minami",
                "Taneda Risa"
            ]
        );
        let members = Substitute::new(&Substitution {
            expression: r"s/ \(.+\)$//".into(),
            tags: vec!["artist".into()],
        })
        .unwrap();
        assert_eq!(
            rw(&s.substituting(vec![members]), "Unit (A; B); Eve").as_deref(),
            Some("Unit; Eve")
        );
    }

    #[test]
    fn people_kinds_are_in_the_catalog() {
        for k in PEOPLE {
            assert!(crate::rules::kind(k).is_some(), "{k}");
        }
    }

    #[test]
    fn featured_artists_and_voice_actors_become_names_of_their_own() {
        let s = split();
        assert_eq!(
            rw(&s, "かめりあ feat. ななひら").as_deref(),
            Some("かめりあ;ななひら")
        );
        assert_eq!(
            rw(&s, "Hoshizora Rin(CV. Iida Riho)").as_deref(),
            Some("Hoshizora Rin;Iida Riho")
        );
        assert_eq!(
            rw(&s, "茅野ふたば (CV: 堀越せな)").as_deref(),
            Some("茅野ふたば;堀越せな")
        );
        // Full-width brackets and colon, and a phrase in another case.
        assert_eq!(
            rw(&s, "凛（ＣＶ：飯田里穂）").as_deref(),
            Some("凛;飯田里穂")
        );
        assert_eq!(rw(&s, "Ado FEAT. Eve").as_deref(), Some("Ado;Eve"));
        assert_eq!(rw(&s, "Ado featuring Eve").as_deref(), Some("Ado;Eve"));
        // A phrase in brackets of its own takes them along.
        assert_eq!(rw(&s, "Ado (feat. Eve)").as_deref(), Some("Ado;Eve"));
        assert_eq!(rw(&s, "Ado [ft. Eve]").as_deref(), Some("Ado;Eve"));
        // Brackets that aren't a phrase's stay.
        assert_eq!(
            rw(&s, "Hiroshi Okubo (nanosounds.jp) feat. SAK.").as_deref(),
            Some("Hiroshi Okubo (nanosounds.jp);SAK.")
        );
        // Several characters in a row, with list punctuation between them.
        assert_eq!(
            rw(
                &s,
                "鳳凰火凛 (CV: 健屋花那)、瀬戸海月 (CV: シスター・クレア)"
            )
            .as_deref(),
            Some("鳳凰火凛;健屋花那;瀬戸海月;シスター・クレア")
        );
        assert_eq!(
            rw(
                &s,
                "Minami Kotori(CV. Uchida Aya), Koizumi Hanayo(CV. Kubo Yurika)"
            )
            .as_deref(),
            Some("Minami Kotori;Uchida Aya;Koizumi Hanayo;Kubo Yurika")
        );
        assert_eq!(
            rw(&s, "アーリャ(CV.上坂すみれ)×花譜").as_deref(),
            Some("アーリャ;上坂すみれ;花譜")
        );
        // A phrase right after a closed bracket still has its name before.
        assert_eq!(
            rw(&s, "Rin (CV. Riho) feat. Eve").as_deref(),
            Some("Rin;Riho;Eve")
        );
        // Without spaces in Japanese, and with a : or . after any phrase.
        assert_eq!(
            rw(&s, "かめりあfeat.ななひら").as_deref(),
            Some("かめりあ;ななひら")
        );
        assert_eq!(
            rw(&s, "草薙寧々feat.初音ミク").as_deref(),
            Some("草薙寧々;初音ミク")
        );
        assert_eq!(rw(&s, "Ado feat.: Eve").as_deref(), Some("Ado;Eve"));
        // Across a space, a name's own punctuation stays.
        assert_eq!(rw(&s, "Ado feat. .que").as_deref(), Some("Ado;.que"));
        assert_eq!(
            rw(&s, "Ado feat. :wumpscut:").as_deref(),
            Some("Ado;:wumpscut:")
        );
        assert_eq!(rw(&s, "Rin (CV :) Riho").as_deref(), Some("Rin;Riho"));
        assert_eq!(
            rw(&s, "Natsuhi (CV : Yuri)").as_deref(),
            Some("Natsuhi;Yuri")
        );
        // Unclosed, the bracket just goes.
        assert_eq!(rw(&s, "Rin (CV: Riho").as_deref(), Some("Rin;Riho"));
    }

    #[test]
    fn only_phrases_between_two_names_split() {
        let s = split();
        // Inside words.
        assert_eq!(rw(&s, "The Featherz"), None);
        assert_eq!(rw(&s, "Daft Punk"), None);
        assert_eq!(rw(&s, "defeat. Eve"), None);
        // Nothing before it, or nothing after it.
        assert_eq!(rw(&s, "feat. Eve"), None);
        assert_eq!(rw(&s, "Ado feat."), None);
        assert_eq!(rw(&s, "(CV: Riho)"), None);
        let x = Splitter::new(";", &["x".to_string(), "×".to_string()]);
        assert_eq!(rw(&x, "X JAPAN"), None);
        assert_eq!(rw(&x, "Max x Min").as_deref(), Some("Max;Min"));
        assert_eq!(
            rw(&x, "DAOKO × 中田ヤスタカ").as_deref(),
            Some("DAOKO;中田ヤスタカ")
        );
        // The names have to be in the same value, after any phrase before.
        assert_eq!(rw(&s, "Little Feat.;Eve"), None);
        assert_eq!(rw(&s, "Eve;Little Feat."), None);
        let both = Splitter::new(";", &["feat.".into(), "x".into()]);
        assert_eq!(
            rw(&both, "Ado feat. X JAPAN").as_deref(),
            Some("Ado;X JAPAN")
        );
        assert_eq!(rw(&both, "Ado;X JAPAN"), None);
        // Accented letters are part of words; "x" isn't in "vōx".
        assert_eq!(rw(&both, "vōx feat. Eve").as_deref(), Some("vōx;Eve"));
        assert_eq!(
            rw(&both, "vo\u{304}x feat. Eve").as_deref(),
            Some("vo\u{304}x;Eve")
        );
        assert_eq!(
            rw(&both, "M\u{1D552}x feat. Eve").as_deref(),
            Some("M\u{1D552}x;Eve")
        );
        assert_eq!(
            rw(&both, "v\u{A733}x feat. Eve").as_deref(),
            Some("v\u{A733}x;Eve")
        );
        // A phrase running into the separator isn't within one value.
        let colon = Splitter::new(":", &["feat.".into()]);
        assert_eq!(rw(&colon, "Little Feat.:Eve"), None);
        assert_eq!(rw(&colon, "Ado feat. Eve").as_deref(), Some("Ado:Eve"));
        let dot = Splitter::new(". ", &["feat.".into()]);
        assert_eq!(rw(&dot, "Little Feat. Eve"), None);
        assert_eq!(
            rw(&Splitter::new(".", &["feat.".into()]), "Little Feat.Eve"),
            None
        );
        // A separator that only looks like a phrase's colon doesn't stop it.
        let spaced = Splitter::new(" : ", &["(CV".into()]);
        assert_eq!(rw(&spaced, "Rin (CV:Riho)").as_deref(), Some("Rin : Riho"));
        // No phrase: as it was, separators and all.
        assert_eq!(rw(&s, "NayutalieN; Hatsune Miku"), None);
        assert_eq!(rw(&s, "Ookubo Rumi, Tsuda Minami & Taneda Risa"), None);
    }

    #[test]
    fn list_punctuation_goes_only_where_a_phrase_split_names() {
        let s = split();
        // An & of a name's own stays, at either end of the value.
        assert_eq!(rw(&s, "Ado feat. &TEAM").as_deref(), Some("Ado;&TEAM"));
        assert_eq!(
            rw(&s, "&ME feat. Keinemusik").as_deref(),
            Some("&ME;Keinemusik")
        );
        // After a bracket, but not against it: a name's own.
        assert_eq!(
            rw(&s, "Rin (CV. Riho), &TEAM").as_deref(),
            Some("Rin;Riho;&TEAM")
        );
        assert_eq!(
            rw(&s, "Ado (feat. Eve) &ME").as_deref(),
            Some("Ado;Eve;&ME")
        );
        // One standing alone between two credits goes, as does one right
        // against a phrase's closing bracket.
        assert_eq!(
            rw(&s, "Rin (CV:Riho)&Hanayo (CV:Yurika)").as_deref(),
            Some("Rin;Riho;Hanayo;Yurika")
        );
        assert_eq!(
            rw(&s, "Rin (CV:Riho)&Hanayo ;Hanayo").as_deref(),
            Some("Rin;Riho;Hanayo")
        );
        assert_eq!(
            rw(&s, "Rin (CV: Riho) & Hanayo (CV: Yurika)").as_deref(),
            Some("Rin;Riho;Hanayo;Yurika")
        );
        // At the edges of the value, and at the separator, nothing is trimmed.
        assert_eq!(rw(&s, "Ado feat. Eve, ").as_deref(), Some("Ado;Eve,"));
        assert_eq!(s.parts("artist", ", A feat. B;/C"), [", A", "B", "/C"]);
    }

    #[test]
    fn rewritten_values_join_every_name_once_with_the_separator() {
        let s = Splitter::new(" / ", &["feat.".to_string()]);
        assert_eq!(rw(&s, "A / B feat. C").as_deref(), Some("A / B / C"));
        assert_eq!(rw(&s, "A feat. A").as_deref(), Some("A"));
        // Tags that don't name people, and sort names, stay whole.
        assert_eq!(s.rewrite("title", "Song feat. C"), None);
        assert_eq!(s.rewrite("artist_sort", "A feat. C"), None);
        // No separator, or no phrases: nothing to split with.
        assert_eq!(
            Splitter::new("", &["feat.".to_string()]).rewrite("artist", "A feat. C"),
            None
        );
        assert_eq!(Splitter::new(";", &[]).rewrite("artist", "A feat. C"), None);
        let mut values: HashMap<String, String> = HashMap::from([
            ("artist".into(), "A feat. C".to_string()),
            ("title".into(), "Song feat. C".to_string()),
            ("album_artist".into(), "A".to_string()),
        ]);
        assert_eq!(
            s.rewrite_all(&mut values),
            (vec!["artist".to_string()], vec![])
        );
        assert_eq!(values["artist"], "A / C");
        assert_eq!(values["title"], "Song feat. C");
    }

    #[test]
    fn substitutions_run_in_order_once_names_are_split_on_each_name_of_their_tags() {
        use crate::substitute::Substitution;
        let sub = |expression: &str, tag: &str| {
            Substitute::new(&Substitution {
                expression: expression.into(),
                tags: vec![tag.into()],
            })
            .unwrap()
        };
        let s = Splitter::new("; ", &["feat.".to_string()]).substituting(vec![
            sub(r"s/^The (.+)$/\1, The/", "artist"),
            sub(r"s/\(Remaster(ed)?\)$//i", "title"),
            sub("s/Song/Track/", "title"),
        ]);
        assert_eq!(
            rw(&s, "The Ado feat. The Eve").as_deref(),
            Some("Ado, The; Eve, The")
        );
        assert_eq!(
            s.rewrite("title", "Song (remastered)").as_deref(),
            Some("Track")
        );
        // Only in the tags each names; unchanged is None, spaces and all.
        assert_eq!(s.rewrite("album", "The Album"), None);
        assert_eq!(s.rewrite("title", " Track "), None);
        // A value left blank goes; a rule that would leave the tag blank is
        // skipped, after the rules before it.
        let unknown = Splitter::new(";", &[]).substituting(vec![
            sub("s/^Legacy$/Rock/", "genre"),
            sub("s/^Unknown$//", "genre"),
            sub("s/^Rock$//", "genre"),
        ]);
        assert_eq!(
            unknown.rewrite("genre", "Pop; Unknown; Rock").as_deref(),
            Some("Pop")
        );
        assert_eq!(unknown.rewrite("genre", "Unknown"), None);
        assert_eq!(
            unknown.rewrite("genre", "Legacy; Unknown").as_deref(),
            Some("Rock")
        );
        // Only tags that hold several values are split at the separator.
        let slash = Splitter::new("/", &[]).substituting(vec![
            sub("s#^https://old/#https://new/#", "artist_url"),
            sub("s/^AC$/AB/", "title"),
        ]);
        assert_eq!(
            slash.rewrite("artist_url", "https://old/a").as_deref(),
            Some("https://new/a")
        );
        assert_eq!(slash.rewrite("title", "AC/DC"), None);
        // Rules feeding each other don't grow a tag without bound.
        let double = |n| Splitter::new(";", &[]).substituting(vec![sub("s/.+/&&/", "title"); n]);
        assert_eq!(double(21).rewrite("title", "a"), None);
        // A tag that was that long already can still be shortened.
        let big = "a".repeat(SUBSTITUTED_BYTES + 1);
        let shorten = Splitter::new(";", &[]).substituting(vec![
            sub("s/^b$/c/", "title"),
            sub("s/^a+$/short/", "title"),
        ]);
        assert_eq!(shorten.rewrite("title", &big).as_deref(), Some("short"));
        assert_eq!(double(3).rewrite("title", "a").as_deref(), Some("aaaaaaaa"));
        let mut values: HashMap<String, String> = HashMap::from([
            ("artist".into(), "The A feat. B".to_string()),
            ("title".into(), "Song (Remaster)".to_string()),
            ("album".into(), "Song".to_string()),
        ]);
        let (split, mut substituted) = s.rewrite_all(&mut values);
        substituted.sort();
        assert_eq!(
            (split, substituted),
            (
                vec!["artist".to_string()],
                vec!["artist".to_string(), "title".to_string()]
            )
        );
        assert_eq!(values["artist"], "A, The; B");
        assert_eq!(values["title"], "Track");
        assert_eq!(values["album"], "Song");
    }

    #[test]
    fn parts_split_at_the_separator_and_in_names_at_phrases() {
        let s = split();
        assert_eq!(s.parts("artist", "A feat. B;C"), ["A", "B", "C"]);
        assert_eq!(
            s.parts("genre", "Rock;Pop feat. Jazz"),
            ["Rock", "Pop feat. Jazz"]
        );
        assert_eq!(s.parts("artist", " A ; ; A "), ["A"]);
        assert_eq!(s.parts("collection", "Steins;Gate"), ["Steins;Gate"]);
        assert_eq!(
            Splitter::default().parts("artist", "A feat. B;C"),
            ["A feat. B;C"]
        );
        // No separator to put in their place: phrases don't split, as on import.
        let blank = Splitter::new(" ", &["feat.".to_string()]);
        assert_eq!(blank.parts("artist", "A feat. B"), ["A feat. B"]);
    }

    #[test]
    fn phrases_are_saved_trimmed_once_each_and_within_limits() {
        let typed = vec![
            " feat. ".to_string(),
            "FEAT.".into(),
            "".into(),
            "(CV".into(),
        ];
        assert_eq!(normalize_phrases(typed).unwrap(), ["feat.", "(CV"]);
        assert!(normalize_phrases(vec!["a\u{7}".into()]).is_err());
        assert!(normalize_phrases(vec!["x".repeat(33)]).is_err());
        assert!(normalize_phrases((0..33).map(|i| format!("p{i}")).collect()).is_err());
    }
}
