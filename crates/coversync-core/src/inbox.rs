//! Inbox settings: how files found on disk are brought into the Library.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What happens to an Inbox file when it is ingested into the Library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum IngestMode {
    /// The Library gets a copy; the original stays on disk, hidden from the Inbox.
    #[default]
    Copy,
    /// The Library gets a copy; the original goes to the trash folder, or is
    /// deleted for good without one.
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InboxSetup {
    pub ingest: IngestMode,
    /// Absolute path of the folder scanned for unmanaged music.
    pub folder: Option<String>,
    /// Where uploaded albums go, if not `Uploads` in the Inbox folder: an
    /// absolute path, inside the Inbox folder or apart from it. One apart is
    /// scanned as part of the Inbox.
    pub uploads: Option<String>,
    /// Empty tags filled with safe assumptions on import.
    pub autofill: crate::autofill::Autofill,
    pub suggestions: Suggestions,
    /// Preserve modification date: an imported album keeps the date it has
    /// in the Inbox (its newest file's modification time) as its date added
    /// in the Library, instead of the import time, so Recently added lists
    /// the Library in the Inbox's order.
    pub keep_added: bool,
    /// Where deleted albums and the originals of Move imports go, an
    /// absolute path apart from the Inbox, uploads and Library folders; kept
    /// there `trash_days`, then deleted for good. None: they're deleted
    /// outright.
    pub trash: Option<String>,
    /// Days an album stays in the trash folder, and what a tag save replaced
    /// is kept to undo it (that, with or without a trash folder).
    pub trash_days: u32,
}

impl Default for InboxSetup {
    fn default() -> Self {
        Self {
            ingest: IngestMode::default(),
            folder: None,
            uploads: None,
            autofill: Default::default(),
            suggestions: Suggestions::default(),
            keep_added: false,
            trash: None,
            trash_days: DEFAULT_TRASH_DAYS,
        }
    }
}

/// Days a deleted album stays in the trash folder, unless Inbox setup says otherwise.
pub const DEFAULT_TRASH_DAYS: u32 = 30;
/// The most days Inbox setup keeps a deleted album: ten years.
pub const MAX_TRASH_DAYS: u32 = 3650;

/// Smart suggestions: identify albums on MusicBrainz when importing and
/// offer its tags. The AcoustID API key is stored apart from these settings
/// (see `Library::acoustid_key`) and never sent back to the browser.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Suggestions {
    pub enabled: bool,
    /// For releases whose titles and names don't sort A–Z (Japanese, Korean,
    /// Cyrillic…), suggest MusicBrainz's romanized or English ones.
    pub prefer_english: bool,
    /// With `prefer_english`: people's names romanized from Chinese, Japanese
    /// or Korean put the family name first ("Nishikino Maki").
    pub family_name_first: bool,
}

/// Check an AcoustID application API key as typed; None clears it.
pub fn acoustid_key(key: &str) -> crate::Result<Option<String>> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(None);
    }
    if key.len() > 64
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(crate::Error::Invalid(
            "Invalid AcoustID API key. Use a key from acoustid.org/my-applications.".into(),
        ));
    }
    Ok(Some(key.to_string()))
}

impl InboxSetup {
    pub fn normalize(mut self) -> crate::Result<Self> {
        self.folder = crate::rules::folder_setting(self.folder, "Inbox folder")?;
        self.uploads = crate::rules::folder_setting(self.uploads, "uploads folder")?;
        self.trash = crate::rules::folder_setting(self.trash, "trash folder")?;
        if !(1..=MAX_TRASH_DAYS).contains(&self.trash_days) {
            return Err(crate::Error::Invalid(format!(
                "Deleted albums and tag saves can be kept for 1 to {MAX_TRASH_DAYS} days."
            )));
        }
        Ok(self)
    }

    /// Where uploads go: the uploads folder, or `Uploads` in the Inbox
    /// folder. None without either.
    #[cfg(feature = "server")]
    pub fn uploads_folder(&self) -> Option<PathBuf> {
        self.uploads.as_deref().map(PathBuf::from).or_else(|| {
            self.folder
                .as_deref()
                .map(|f| Path::new(f).join(crate::upload::DEFAULT_FOLDER))
        })
    }
}

/// A folder as the scan sees it: the part that exists with its links
/// resolved (as `canonicalize` does), and the rest, which may be created
/// later, as written, without empty or `.` names. Two spellings of one
/// folder, through a link or with `//`, come out the same.
pub fn resolved(path: &Path) -> PathBuf {
    for existing in path.ancestors() {
        if let Ok(real) = existing.canonicalize() {
            let rest = path.strip_prefix(existing).unwrap_or(Path::new(""));
            return real.join(rest.components().collect::<PathBuf>());
        }
    }
    path.components().collect()
}

/// The Inbox, uploads, trash and Library folders are apart from one another:
/// one inside another would be scanned twice, or emptied with the trash. Only
/// uploads may go into the Inbox folder, or be it. Links are followed, as the
/// scan follows them.
#[cfg(feature = "server")]
pub fn check_folders(setup: &InboxSetup, library: Option<&str>) -> crate::Result<()> {
    let at = |folder: Option<&str>| folder.map(|f| resolved(Path::new(f)));
    let (inbox, library) = (at(setup.folder.as_deref()), at(library));
    let uploads = setup.uploads_folder().as_deref().map(resolved);
    let trash = at(setup.trash.as_deref());
    for (a, first, b, second) in [
        ("Inbox", &inbox, "Library", &library),
        ("uploads", &uploads, "Library", &library),
        ("trash", &trash, "Inbox", &inbox),
        ("trash", &trash, "uploads", &uploads),
        ("trash", &trash, "Library", &library),
    ] {
        if let (Some(first), Some(second)) = (first, second)
            && (first.starts_with(second) || second.starts_with(first))
        {
            return Err(crate::Error::Invalid(format!(
                "The {a} folder and the {b} folder can't be the same or nested inside each other."
            )));
        }
    }
    if let (Some(inbox), Some(uploads)) = (inbox, uploads)
        && inbox != uploads
        && inbox.starts_with(uploads)
    {
        return Err(crate::Error::Invalid(
            "The uploads folder can't contain the Inbox folder. Choose a folder inside the Inbox folder or separate from it."
                .into(),
        ));
    }
    Ok(())
}

/// The uploads and trash folders (`name` says which) are made when first
/// used, but not the folders above them: a missing Inbox folder or an
/// unmounted disk isn't made up.
#[cfg(feature = "server")]
pub fn check_parent(folder: &Path, name: &str) -> crate::Result<()> {
    if folder.is_dir() || folder.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    Err(crate::Error::Invalid(format!(
        "Parent directory of the {name} folder {} doesn't exist. Check the {name} folder in Inbox setup.",
        folder.display()
    )))
}

/// An error writing into the uploads or trash folder: one coversyncd can't
/// write to is [`crate::Error::ReadOnly`], and a full disk
/// [`crate::Error::NoSpace`].
#[cfg(feature = "server")]
pub(crate) fn folder_error(e: std::io::Error, folder: &Path, name: &str) -> crate::Error {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied => {
            crate::Error::ReadOnly(format!(
                "coversyncd can't write to the {name} folder {} ({e}). Choose a writable folder in Inbox setup.",
                folder.display()
            ))
        }
        ErrorKind::StorageFull => crate::Error::NoSpace(format!(
            "The disk containing the {name} folder {} is full.",
            folder.display()
        )),
        _ => e.into(),
    }
}

/// Names that are coversync's own, in any case: its database's folder,
/// uploads being staged, a device's own folder, a trashed album's marker, and
/// files a save keeps beside the album's while it works (`.coversync-tmp-*`
/// copies and `.coversync-move-*` files waiting to move).
#[cfg(feature = "server")]
pub(crate) fn own(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes()
        .to_ascii_lowercase()
        .starts_with(b".coversync")
}

/// Inbox files hidden because they were already copied into the Library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct HiddenStats {
    pub files: u32,
    /// Albums with at least one hidden file still on disk.
    pub albums: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setups_saved_before_keep_the_import_time() {
        let old: InboxSetup = serde_json::from_str(r#"{"ingest":"copy"}"#).unwrap();
        assert!(!old.keep_added);
        let on: InboxSetup = serde_json::from_str(r#"{"keep_added":true}"#).unwrap();
        assert!(on.keep_added);
    }

    // A trash folder is an absolute path or none, and the days are checked.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_trash_folder_is_optional() {
        let with = |trash: &str, days| InboxSetup {
            trash: Some(trash.into()),
            trash_days: days,
            ..Default::default()
        };
        assert_eq!(
            with(" /t/ ", 7).normalize().unwrap().trash.as_deref(),
            Some("/t")
        );
        assert_eq!(with(" ", 7).normalize().unwrap().trash, None);
        assert!(with("t", 7).normalize().is_err());
        assert!(with("/t", 0).normalize().is_err());
        assert!(with("/t", MAX_TRASH_DAYS + 1).normalize().is_err());
    }

    // What a setup saved by an older version lacks is read as this.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_empty_setup_has_the_defaults() {
        let empty: InboxSetup = serde_json::from_str("{}").unwrap();
        let defaults = InboxSetup {
            ingest: IngestMode::Copy,
            folder: None,
            uploads: None,
            autofill: crate::autofill::Autofill::default(),
            suggestions: Suggestions {
                enabled: false,
                prefer_english: false,
                family_name_first: false,
            },
            keep_added: false,
            trash: None,
            trash_days: 30,
        };
        assert_eq!(empty, defaults);
    }

    #[test]
    fn import_modes_have_lowercase_names() {
        let parsed: InboxSetup = serde_json::from_str(r#"{"ingest":"move"}"#).unwrap();
        assert_eq!(parsed.ingest, IngestMode::Move);
        assert!(serde_json::from_str::<InboxSetup>(r#"{"ingest":"link"}"#).is_err());
    }

    #[test]
    fn folders_must_be_absolute() {
        let s = InboxSetup {
            folder: Some(" /data/Music/ ".into()),
            ..Default::default()
        };
        assert_eq!(
            s.normalize().unwrap().folder.as_deref(),
            Some("/data/Music")
        );
        let rel = InboxSetup {
            folder: Some("Music".into()),
            ..Default::default()
        };
        assert!(rel.normalize().is_err());
        let blank = InboxSetup {
            folder: Some("  ".into()),
            ..Default::default()
        };
        assert_eq!(blank.normalize().unwrap().folder, None);
    }

    /// Whether these Inbox, uploads, trash and Library folders go together.
    #[cfg(feature = "server")]
    fn apart(
        inbox: Option<&str>,
        uploads: Option<&str>,
        trash: Option<&str>,
        library: Option<&str>,
    ) -> bool {
        let setup = InboxSetup {
            folder: inbox.map(Into::into),
            uploads: uploads.map(Into::into),
            trash: trash.map(Into::into),
            ..Default::default()
        };
        check_folders(&setup, library).is_ok()
    }

    // None of the Inbox, Library and trash folders may be, hold or be in
    // another, nor may the trash with the uploads folder.
    // Bugs caught: 0, False positives: 0
    #[test]
    #[cfg(feature = "server")]
    fn the_inbox_library_and_trash_are_apart() {
        let inbox = |inbox, library| apart(inbox, None, None, library);
        assert!(!inbox(Some("/m"), Some("/m/lib")));
        assert!(!inbox(Some("/m/in"), Some("/m")));
        assert!(!inbox(Some("/m"), Some("/m")));
        assert!(inbox(Some("/m"), Some("/music")));
        assert!(inbox(None, Some("/m")));

        let trash = |t| apart(Some("/m/in"), Some("/m/up"), Some(t), Some("/m/lib"));
        for bad in ["/m/in/t", "/m/lib/t", "/m/up/t", "/m", "/m/in"] {
            assert!(!trash(bad), "{bad}");
        }
        assert!(trash("/m/trash"));
        assert!(apart(Some("/m"), None, None, None));
    }

    #[test]
    #[cfg(feature = "server")]
    fn uploads_go_in_the_inbox_unless_set_elsewhere() {
        let mut s = InboxSetup {
            folder: Some("/data2/Music".into()),
            uploads: Some(" ".into()),
            ..Default::default()
        }
        .normalize()
        .unwrap();
        assert_eq!(s.uploads, None);
        assert_eq!(
            s.uploads_folder().as_deref(),
            Some(Path::new("/data2/Music/Uploads"))
        );
        s.uploads = Some("/data2/Uploads/".into());
        let s = s.normalize().unwrap();
        assert_eq!(
            s.uploads_folder().as_deref(),
            Some(Path::new("/data2/Uploads"))
        );
        assert_eq!(InboxSetup::default().uploads_folder(), None);
        let rel = InboxSetup {
            uploads: Some("Uploads".into()),
            ..Default::default()
        };
        assert!(rel.normalize().is_err());
    }

    #[test]
    #[cfg(feature = "server")]
    fn an_uploads_folder_is_inside_the_inbox_or_apart() {
        let (inbox, lib) = (Some("/m/in"), Some("/m/lib"));
        let uploads = |uploads, inbox, library| apart(inbox, uploads, None, library);
        assert!(uploads(None, inbox, lib));
        assert!(uploads(Some("/m/in/Up"), inbox, lib));
        assert!(uploads(Some("/m/in"), inbox, lib));
        assert!(uploads(Some("/m/up"), inbox, lib));
        assert!(uploads(Some("/m/inbox"), inbox, lib));
        assert!(!uploads(Some("/m"), inbox, None));
        assert!(!uploads(Some("/m/lib"), inbox, lib));
        assert!(!uploads(Some("/m/lib/Up"), inbox, lib));
        assert!(!uploads(Some("/m/up"), None, Some("/m/up/lib")));
    }

    #[test]
    #[cfg(feature = "server")]
    fn folders_are_compared_as_the_scan_sees_them() {
        let dir = std::env::temp_dir().join(format!("coversync-aliases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["Inbox", "Library"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        let s = |p: &Path| p.display().to_string();
        let (inbox, library) = (s(&dir.join("Inbox")), s(&dir.join("Library")));
        let link = dir.join("Elsewhere");
        std::os::unix::fs::symlink(dir.join("Library"), &link).unwrap();

        // Redundant separators, and the part not made yet.
        assert_eq!(
            resolved(Path::new(&format!("{}//Inbox/./Up//x", dir.display()))),
            dir.join("Inbox/Up/x")
        );
        // A link to the Library, or a folder in it through one, is the Library.
        assert_eq!(resolved(&link.join("Up")), dir.join("Library/Up"));
        let lib = Some(library.as_str());
        let uploads = |uploads: Option<&Path>| {
            let uploads = uploads.map(s);
            apart(Some(&inbox), uploads.as_deref(), None, lib)
        };
        assert!(!uploads(Some(&link)));
        assert!(!uploads(Some(&link.join("Up"))));
        assert!(!apart(Some(&s(&link)), None, None, lib));
        assert!(uploads(Some(&dir.join("Uploads"))));
        // The default, Uploads in the Inbox folder, is checked too.
        std::os::unix::fs::symlink(dir.join("Library"), dir.join("Inbox/Uploads")).unwrap();
        assert!(!uploads(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn acoustid_keys() {
        assert_eq!(
            acoustid_key(" abcDEF123 ").unwrap().as_deref(),
            Some("abcDEF123")
        );
        assert_eq!(acoustid_key("  ").unwrap(), None);
        assert!(acoustid_key("abc def").is_err());
        assert!(acoustid_key("key&client=x").is_err());
    }
}
