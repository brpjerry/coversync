//! Library setup's hide-tracks rules: case-insensitive regular expressions
//! matched against Library track titles (for example, off-vocal or
//! instrumental versions).
//!
//! Matching tracks stay on disk and in the Library index, but are hidden from
//! Library tracklists, playback, and device sync unless every track on an
//! album matches (so purely instrumental albums remain visible).

use std::collections::HashSet;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Default case-insensitive regular expressions for hiding off-vocal and
/// instrumental tracks.
pub const DEFAULT_PATTERNS: &[&str] = &[r"\boff[\s-]*vocal\b", r"\binstrumental\b"];

/// At most this many patterns, of at most `PATTERN_CHARS` characters each.
pub const MAX_PATTERNS: usize = 32;
const PATTERN_CHARS: usize = 500;
/// Bytes a compiled pattern may take.
const SIZE_LIMIT: usize = 1 << 20;

/// Library setup's hide-tracks configuration, as saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HideTracks {
    /// Whether matching Library tracks are hidden. Turning this off shows all
    /// tracks again.
    pub enabled: bool,
    /// Case-insensitive regular expressions matched against track titles.
    pub patterns: Vec<String>,
}

impl Default for HideTracks {
    fn default() -> Self {
        Self {
            enabled: false,
            patterns: DEFAULT_PATTERNS.iter().map(|p| (*p).to_string()).collect(),
        }
    }
}

fn compile(pattern: &str) -> Result<Regex> {
    let mut builder = RegexBuilder::new(pattern);
    builder.case_insensitive(true).size_limit(SIZE_LIMIT);
    builder.build().map_err(|e| {
        let msg = e.to_string();
        let detail = msg
            .lines()
            .last()
            .unwrap_or(&msg)
            .trim_start_matches("error: ");
        Error::Invalid(format!("Hide pattern '{pattern}': {detail}"))
    })
}

impl HideTracks {
    /// Validate and normalize patterns: trimmed, blank entries dropped,
    /// exact duplicates removed in order, and every pattern checked to compile
    /// (even while disabled, so turning it on later cannot fail).
    pub fn normalize(self) -> Result<Self> {
        let non_empty = self
            .patterns
            .iter()
            .filter(|p| !p.trim().is_empty())
            .count();
        if non_empty > MAX_PATTERNS {
            return Err(Error::Invalid(format!(
                "Library setup can have up to {MAX_PATTERNS} hide-track patterns."
            )));
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for raw in self.patterns {
            let pattern = raw.trim().to_string();
            if pattern.is_empty() {
                continue;
            }
            if pattern.chars().count() > PATTERN_CHARS || pattern.chars().any(char::is_control) {
                return Err(Error::Invalid(format!(
                    "Hide-track patterns can be at most {PATTERN_CHARS} characters and can't contain control characters."
                )));
            }
            compile(&pattern)?;
            if seen.insert(pattern.clone()) {
                out.push(pattern);
            }
        }
        Ok(Self {
            enabled: self.enabled,
            patterns: out,
        })
    }

    /// Compiled matcher ready to evaluate against track titles. Returns an
    /// inactive matcher when disabled or when no valid patterns are configured.
    pub fn matcher(&self) -> TrackHider {
        if !self.enabled {
            return TrackHider::default();
        }
        let patterns = self
            .patterns
            .iter()
            .filter_map(|p| {
                let p = p.trim();
                (!p.is_empty()).then(|| compile(p).ok()).flatten()
            })
            .collect();
        TrackHider { patterns }
    }
}

/// Compiled case-insensitive title matcher for hiding Library tracks.
#[derive(Debug, Clone, Default)]
pub struct TrackHider {
    patterns: Vec<Regex>,
}

impl TrackHider {
    /// Whether any pattern is active.
    pub fn is_active(&self) -> bool {
        !self.patterns.is_empty()
    }

    /// Whether a track title matches any configured hide pattern.
    pub fn matches_title(&self, title: &str) -> bool {
        self.patterns.iter().any(|re| re.is_match(title))
    }

    /// Per-track hidden flags for one album. Tracks are only hidden when the
    /// matcher is active and at least one track on the album does not match,
    /// keeping purely instrumental albums visible.
    pub fn hidden_mask<'a>(&self, titles: impl IntoIterator<Item = &'a str>) -> Vec<bool> {
        let iter = titles.into_iter();
        if !self.is_active() {
            return iter.map(|_| false).collect();
        }
        let matches: Vec<bool> = iter.map(|title| self.matches_title(title)).collect();
        if matches.iter().all(|&m| m) {
            vec![false; matches.len()]
        } else {
            matches
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Default patterns match common off-vocal and instrumental title variants
    // case-insensitively without false-matching unrelated words like "Instrumentality".
    // Bugs caught: 0, False positives: 0
    #[test]
    fn default_patterns_match_off_vocal_and_instrumental_titles() {
        let cfg = HideTracks {
            enabled: true,
            ..Default::default()
        };
        let hider = cfg.matcher();
        assert!(hider.is_active());
        for hit in [
            "Song (off vocal)",
            "Song (Off Vocal ver.)",
            "Song (off-vocal)",
            "Song -OFF VOCAL-",
            "Song （off vocal）",
            "Song (OffVocal)",
            "Song (Instrumental)",
            "Song [instrumental]",
            "Song -Instrumental Ver.-",
            "Song （instrumental）",
        ] {
            assert!(hider.matches_title(hit), "expected match for {hit:?}");
        }
        for miss in [
            "Song",
            "Song (Acoustic ver.)",
            "Human Instrumentality Project",
            "Vocaloid Medley",
        ] {
            assert!(!hider.matches_title(miss), "unexpected match for {miss:?}");
        }
    }

    // Albums where every track matches stay completely visible, while mixed
    // albums hide only the matching tracks; disabling unhides everything.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn hidden_mask_keeps_all_instrumental_albums_visible() {
        let enabled = HideTracks {
            enabled: true,
            ..Default::default()
        }
        .matcher();
        let mixed = [
            "Opening Theme",
            "Ending Theme",
            "Opening Theme (off vocal)",
            "Ending Theme (Instrumental)",
        ];
        assert_eq!(
            enabled.hidden_mask(mixed.iter().copied()),
            vec![false, false, true, true]
        );

        let all_inst = ["Main Theme (Instrumental)", "Battle Theme (Instrumental)"];
        assert_eq!(
            enabled.hidden_mask(all_inst.iter().copied()),
            vec![false, false]
        );

        let single_inst = ["Overture (Instrumental)"];
        assert_eq!(
            enabled.hidden_mask(single_inst.iter().copied()),
            vec![false]
        );

        let disabled = HideTracks {
            enabled: false,
            ..Default::default()
        }
        .matcher();
        assert!(!disabled.is_active());
        assert_eq!(
            disabled.hidden_mask(mixed.iter().copied()),
            vec![false, false, false, false]
        );
    }

    // Normalization trims, deduplicates, supports custom regexes, preserves
    // explicitly cleared lists, and rejects invalid/oversized/too-many patterns.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn normalize_validates_and_cleans_patterns() {
        let saved = HideTracks {
            enabled: true,
            patterns: vec![
                "  karaoke ".into(),
                "".into(),
                "   ".into(),
                "karaoke".into(),
                r"\binst\.?$".into(),
            ],
        }
        .normalize()
        .unwrap();
        assert_eq!(saved.patterns, ["karaoke", r"\binst\.?$"]);
        let hider = saved.matcher();
        assert!(hider.matches_title("Track (Karaoke)"));
        assert!(hider.matches_title("Track - inst."));

        // Invalid regex is rejected even when disabled.
        let bad = HideTracks {
            enabled: false,
            patterns: vec!["(unclosed".into()],
        };
        let err = bad.normalize().unwrap_err().to_string();
        assert!(err.contains("unclosed"), "{err}");

        // Overlong, control-char, size-limit, and > MAX_PATTERNS are rejected.
        assert!(
            HideTracks {
                enabled: true,
                patterns: vec!["a".repeat(PATTERN_CHARS + 1)],
            }
            .normalize()
            .is_err()
        );
        assert!(
            HideTracks {
                enabled: true,
                patterns: vec!["foo\nbar".into()],
            }
            .normalize()
            .is_err()
        );
        assert!(
            HideTracks {
                enabled: true,
                patterns: vec![r"\w{1000}{1000}".into()],
            }
            .normalize()
            .is_err()
        );
        assert!(
            HideTracks {
                enabled: true,
                patterns: vec!["x".into(); MAX_PATTERNS + 1],
            }
            .normalize()
            .unwrap_err()
            .to_string()
            .contains("up to 32")
        );

        // Missing field deserializes to defaults; explicit empty list stays empty.
        let old: HideTracks = serde_json::from_str("{}").unwrap();
        assert!(!old.enabled);
        assert_eq!(old.patterns, DEFAULT_PATTERNS);
        let cleared: HideTracks =
            serde_json::from_str(r#"{"enabled":true,"patterns":[]}"#).unwrap();
        assert!(cleared.enabled);
        assert!(cleared.patterns.is_empty());
        assert!(cleared.normalize().unwrap().patterns.is_empty());
    }
}
