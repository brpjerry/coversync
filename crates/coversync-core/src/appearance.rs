//! Appearance settings: how the album browser looks, from which tags the
//! top bar's sort menu offers and the sidebar filters by to how big the
//! album grid's covers are.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::rules::{self, GroupInfo, KindInfo};

/// Sort by when an album's files appeared in their folder.
pub const ADDED: &str = "added";
/// Not a tag: filters by what albums need, the tags the rules want that
/// their tracks miss, and tracks or discs their own numbering says are missing.
pub const ATTENTION: &str = "attention";

pub const DEFAULT_TABS: &[&str] = &["album_artist", "album", "date", ADDED];

/// Keys the album list fills from its own summary fields; any other sort
/// key needs a per-album value from the index (`Album::sort_values`).
pub const BUILT_IN: &[&str] = &["album_artist", "album", "date", "genre", ADDED];

/// Tags the sidebar filters by until Appearance says otherwise; the first is
/// the one its dropdown starts on.
pub const DEFAULT_FILTERS: &[&str] = &["genre", "album_artist", "date", ATTENTION];

/// Long free text, of no use for picking albums by.
const NOT_FILTERABLE: &[&str] = &["lyrics", "acoustid_fingerprint"];

/// The narrowest an album grid cover may be, in CSS pixels.
pub const MIN_COVER_SIZE: u32 = 120;
pub const DEFAULT_COVER_SIZE: u32 = 176;
pub const MAX_COVER_SIZE: u32 = 320;

/// The group of what only coversync knows about an album.
const LIBRARY: &str = "library";

fn library_kind(id: &str, label: &str) -> KindInfo {
    KindInfo {
        id: id.to_string(),
        label: label.to_string(),
        group: LIBRARY.to_string(),
    }
}

/// The text tag kinds, in their groups, but for Collection (a filter of the
/// Library's own).
fn tags(custom: &[rules::CustomTag]) -> impl Iterator<Item = KindInfo> {
    rules::all_kinds(custom)
        .into_iter()
        .filter(|k| !rules::NOT_EDITABLE.contains(&k.id.as_str()) && k.id != rules::COLLECTION)
}

/// Everything the sort menu can offer: "Recently added" and the text tag kinds.
pub fn sortable(custom: &[rules::CustomTag]) -> Vec<KindInfo> {
    std::iter::once(library_kind(ADDED, "Recently added"))
        .chain(tags(custom))
        .collect()
}

/// Everything the sidebar can filter by: what albums need and their
/// collection, then the text tag kinds, less long free text.
pub fn filterable(custom: &[rules::CustomTag]) -> Vec<KindInfo> {
    let own = [
        library_kind(ATTENTION, "Needs attention"),
        library_kind(rules::COLLECTION, "Collection"),
    ];
    let tags = tags(custom).filter(|k| !NOT_FILTERABLE.contains(&k.id.as_str()));
    own.into_iter().chain(tags).collect()
}

pub fn groups(custom: &[rules::CustomTag]) -> Vec<GroupInfo> {
    let mut groups = rules::all_groups(custom);
    let library = GroupInfo {
        id: LIBRARY.to_string(),
        label: "Library".to_string(),
    };
    groups.insert(0, library);
    groups
}

fn default_tabs() -> Vec<String> {
    DEFAULT_TABS.iter().map(|s| s.to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSetup {
    /// The top bar's sort menu, in order.
    pub sort_tabs: Vec<String>,
    /// Tag kinds the sidebar filters albums by, in its dropdown's order.
    pub filter_tags: Vec<String>,
    /// How wide album grid covers are at least, in CSS pixels; each row's
    /// covers stretch to fill it. Phones show them a fifth smaller.
    pub cover_size: u32,
}

impl Default for AppearanceSetup {
    fn default() -> Self {
        Self {
            sort_tabs: default_tabs(),
            filter_tags: DEFAULT_FILTERS.iter().map(|s| s.to_string()).collect(),
            cover_size: DEFAULT_COVER_SIZE,
        }
    }
}

impl AppearanceSetup {
    /// Keeps each known key once, in the order given, and the cover size in
    /// range. A key that's gone, such as a custom tag since removed, is
    /// dropped; a sort menu left empty gets the default one.
    pub fn normalize(mut self, custom: &[rules::CustomTag]) -> Self {
        let keep_known = |keys: &mut Vec<String>, known: Vec<KindInfo>| {
            let mut left: HashSet<String> = known.into_iter().map(|k| k.id).collect();
            keys.retain(|k| left.remove(k));
        };
        keep_known(&mut self.sort_tabs, sortable(custom));
        keep_known(&mut self.filter_tags, filterable(custom));
        if self.sort_tabs.is_empty() {
            self.sort_tabs = default_tabs();
        }
        self.cover_size = self.cover_size.clamp(MIN_COVER_SIZE, MAX_COVER_SIZE);
        self
    }

    /// Sort keys whose values the album list must carry.
    pub fn extra_sort_keys(&self) -> Vec<&str> {
        self.sort_tabs
            .iter()
            .map(String::as_str)
            .filter(|t| !BUILT_IN.contains(t))
            .collect()
    }

    /// Tag kinds whose values the album list must carry for the sidebar's filter.
    pub fn filter_keys(&self) -> Vec<&str> {
        self.filter_tags.iter().map(String::as_str).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn known_sorts_are_kept_once_and_the_rest_dropped() {
        let d = AppearanceSetup::default();
        assert_eq!(d.sort_tabs, DEFAULT_TABS);
        assert!(d.extra_sort_keys().is_empty());
        let tabs = |t: &[&str]| AppearanceSetup {
            sort_tabs: t.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let s = tabs(&["label", "nope", "date", "label", "rating"]).normalize(&[]);
        assert_eq!(s.sort_tabs, ["label", "date"]);
        assert_eq!(s.extra_sort_keys(), ["label"]);
        // The menu always has a sort.
        assert_eq!(tabs(&[]).normalize(&[]).sort_tabs, DEFAULT_TABS);
        assert_eq!(tabs(&["nope"]).normalize(&[]).sort_tabs, DEFAULT_TABS);
        let parsed: AppearanceSetup = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, d);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn known_filters_are_kept_once_and_the_rest_dropped() {
        let d = AppearanceSetup::default();
        assert_eq!(d.filter_tags, DEFAULT_FILTERS);
        assert_eq!(d.filter_keys(), DEFAULT_FILTERS);
        let filters = |t: &[&str]| AppearanceSetup {
            filter_tags: t.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let s = filters(&[
            "label", "added", "genre", "lyrics", "label", "rating", "nope",
        ]);
        assert_eq!(s.normalize(&[]).filter_tags, ["label", "genre"]);
        // The sidebar can go without filters, unlike the sort menu without sorts.
        assert!(filters(&[]).normalize(&[]).filter_tags.is_empty());
        // Needs attention and Collection filter, with the Library's own, and don't sort.
        let own: Vec<_> = filterable(&[])
            .into_iter()
            .filter(|f| f.group == LIBRARY)
            .map(|f| f.id)
            .collect();
        assert_eq!(own, [ATTENTION, "collection"]);
        assert!(!sortable(&[]).iter().any(|s| own.contains(&s.id)));
        assert!(
            filterable(&[])
                .iter()
                .all(|f| own.contains(&f.id) || sortable(&[]).iter().any(|s| s.id == f.id))
        );
        // Settings saved before tag filters existed get the defaults.
        let old: AppearanceSetup = serde_json::from_str(r#"{"sort_tabs":["genre"]}"#).unwrap();
        assert_eq!(old.filter_tags, DEFAULT_FILTERS);
    }

    #[test]
    fn cover_sizes_stay_in_range() {
        let size = |cover_size| {
            AppearanceSetup {
                cover_size,
                ..Default::default()
            }
            .normalize(&[])
            .cover_size
        };
        assert_eq!(AppearanceSetup::default().cover_size, DEFAULT_COVER_SIZE);
        assert_eq!(size(240), 240);
        assert_eq!(size(10), MIN_COVER_SIZE);
        assert_eq!(size(4000), MAX_COVER_SIZE);
        // Settings saved before cover sizes existed keep their tabs.
        let old: AppearanceSetup = serde_json::from_str(r#"{"sort_tabs":["genre"]}"#).unwrap();
        assert_eq!(
            (old.sort_tabs[0].as_str(), old.cover_size),
            ("genre", DEFAULT_COVER_SIZE)
        );
    }
}
