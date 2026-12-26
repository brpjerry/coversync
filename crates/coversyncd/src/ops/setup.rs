//! Shared Library and Inbox setup save + atomic patch helpers.

use coversync_core::art::Placement;
use coversync_core::inbox::IngestMode;
use coversync_core::rules::CustomTag;
use coversync_core::substitute::Substitution;
use coversync_core::template::Template;
use coversync_core::{InboxSetup, LibrarySetup, inbox, upload};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::api::{
    ApiResult, InboxSetupResponse, SetupResponse, inbox_response, must_be_folder, save_exclusively,
    setup_response,
};
use crate::events::{Notice, Setup};
use crate::{AppState, Shared};

/// Core Library setup validation and persistence (must run inside `save_exclusively`).
pub(crate) fn apply_library_setup(
    s: &AppState,
    setup: LibrarySetup,
) -> coversync_core::Result<(SetupResponse, bool)> {
    let before = s.lib.library_setup()?;
    let setup = setup.normalize()?;
    // Don't break an active paired device whose folder structure currently works
    // with `before`'s custom tags.
    for dev in s
        .auth
        .devices()?
        .into_iter()
        .filter(|d| d.revoked_at.is_none())
    {
        if let Some(sync) = s.auth.device_sync(dev.id)?
            && let Some(structure) = sync.settings.structure.as_deref()
            && Template::parse_stored_with_custom(structure, &before.rules.custom_tags).is_ok()
            && let Err(e) = Template::parse_stored_with_custom(structure, &setup.rules.custom_tags)
        {
            return Err(coversync_core::Error::Invalid(format!(
                "Device '{}' has a folder structure incompatible with these custom tags ({e}).",
                dev.name
            )));
        }
    }
    must_be_folder(setup.folder.as_deref(), "library folder")?;
    let inbox_setup = s.lib.inbox_setup()?;
    inbox::check_folders(inbox_setup.folder.as_deref(), setup.folder.as_deref())?;
    inbox::check_uploads(
        inbox_setup.uploads.as_deref(),
        inbox_setup.folder.as_deref(),
        setup.folder.as_deref(),
    )?;
    inbox::check_trash(
        inbox_setup.trash.as_deref(),
        inbox_setup.folder.as_deref(),
        inbox_setup.uploads_folder().as_deref(),
        setup.folder.as_deref(),
    )?;
    let saved = s.lib.set_library_setup(setup.clone())?;
    // Suggestions joined, split or substituted the old way shouldn't linger.
    if before.rules.separator != saved.rules.separator
        || before.rules.split_at != saved.rules.split_at
        || before.rules.substitutions != saved.rules.substitutions
    {
        s.identify.clear();
    }
    let custom_ids = |l: &LibrarySetup| -> std::collections::BTreeSet<String> {
        l.rules.custom_tags.iter().map(|c| c.id.clone()).collect()
    };
    let rescan = before.folder != saved.folder || custom_ids(&before) != custom_ids(&saved);
    if before.rules.custom_tags != saved.rules.custom_tags {
        s.events.publish(Notice::SetupSaved {
            setup: Setup::Appearance,
        });
    }
    let adopted = saved != setup;
    Ok((
        setup_response(saved, adopted, s.lib.library_problem()?),
        rescan,
    ))
}

/// Sets each of `$to`'s fields listed that `$patch` has a value for.
macro_rules! apply {
    ($patch:expr => $to:expr, $($field:ident),+ $(,)?) => {
        $(if let Some(value) = $patch.$field {
            $to.$field = value;
        })+
    };
}

/// Changes to the album art rules; omitted fields stay unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ArtRulesPatch {
    /// Whether cover art is required before an album can be imported.
    pub required: Option<bool>,
    /// Where imported albums store cover art: "file", "embedded", or "both".
    pub placement: Option<Placement>,
    /// Cover filename without extension (e.g. "cover", "folder", "front").
    pub file_name: Option<String>,
}

/// Changes to the hide-tracks rules; omitted fields stay unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HideTracksPatch {
    /// Enable or disable hiding matching tracks in the Library (and excluding them from sync).
    pub enabled: Option<bool>,
    /// Full replacement list of case-insensitive regular expressions matched against track titles.
    pub patterns: Option<Vec<String>>,
}

/// Changes to Library setup; omitted fields stay unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LibrarySetupPatch {
    /// Absolute path to the managed Library folder ("" clears it).
    pub folder: Option<String>,
    /// Folder structure template (test with `preview_folder_structure` first).
    pub structure: Option<String>,
    /// Full list of required tag kind IDs.
    pub required_tags: Option<Vec<String>>,
    /// Partial patch to album art rules (omitted fields stay unchanged).
    pub art: Option<ArtRulesPatch>,
    /// Multi-value tag separator (default ";").
    pub separator: Option<String>,
    /// Phrases that split person names on import and in suggestions (e.g. ["feat.", "ft."]).
    pub split_at: Option<Vec<String>>,
    /// Full list of regex substitution rules.
    pub substitutions: Option<Vec<Substitution>>,
    /// Full replacement list of collection names (cannot be combined with add/remove_collections).
    pub collections: Option<Vec<String>>,
    /// Incrementally add collection names without overwriting existing ones.
    pub add_collections: Option<Vec<String>>,
    /// Incrementally remove collection names (case-insensitive).
    pub remove_collections: Option<Vec<String>>,
    /// Full replacement list of custom tags (cannot be combined with add/remove_custom_tag_ids).
    pub custom_tags: Option<Vec<CustomTag>>,
    /// Incrementally add custom tags without overwriting existing ones.
    pub add_custom_tags: Option<Vec<CustomTag>>,
    /// Incrementally remove custom tags by ID.
    pub remove_custom_tag_ids: Option<Vec<String>>,
    /// Partial patch to hide-tracks rules (enabled toggle and/or regex patterns).
    pub hide_tracks: Option<HideTracksPatch>,
}

/// Atomically read, patch, validate, and save Library setup under the jobs lock.
/// Returns `(SetupResponse, rescan_triggered)`.
pub async fn patch_library_setup(
    state: &Shared,
    patch: LibrarySetupPatch,
) -> ApiResult<(SetupResponse, bool)> {
    if patch.collections.is_some()
        && (patch.add_collections.is_some() || patch.remove_collections.is_some())
    {
        return Err(coversync_core::Error::Invalid(
            "Specify either 'collections' (full replacement) or 'add_collections'/'remove_collections', not both.".into(),
        )
        .into());
    }
    if patch.custom_tags.is_some()
        && (patch.add_custom_tags.is_some() || patch.remove_custom_tag_ids.is_some())
    {
        return Err(coversync_core::Error::Invalid(
            "Specify either 'custom_tags' (full replacement) or 'add_custom_tags'/'remove_custom_tag_ids', not both.".into(),
        )
        .into());
    }
    save_exclusively(state, Setup::Library, move |s| {
        let mut setup = s.lib.library_setup()?;
        setup.folder = patch.folder.or(setup.folder);
        apply!(patch => setup, structure);
        apply!(patch => setup.rules, required_tags, separator, split_at, substitutions);
        if let Some(art) = patch.art {
            apply!(art => setup.rules.art, required, placement, file_name);
        }
        if let Some(hide) = patch.hide_tracks {
            apply!(hide => setup.rules.hide_tracks, enabled, patterns);
        }
        if let Some(collections) = patch.collections {
            setup.rules.collections = collections;
        } else {
            if let Some(remove) = patch.remove_collections {
                setup
                    .rules
                    .collections
                    .retain(|c| !remove.iter().any(|r| r.to_lowercase() == c.to_lowercase()));
            }
            if let Some(add) = patch.add_collections {
                for name in add {
                    let trimmed = name.trim().to_string();
                    if !trimmed.is_empty()
                        && !setup
                            .rules
                            .collections
                            .iter()
                            .any(|c| c.to_lowercase() == trimmed.to_lowercase())
                    {
                        setup.rules.collections.push(trimmed);
                    }
                }
            }
        }
        if let Some(custom_tags) = patch.custom_tags {
            setup.rules.custom_tags = custom_tags;
        } else {
            if let Some(remove_ids) = patch.remove_custom_tag_ids {
                setup
                    .rules
                    .custom_tags
                    .retain(|c| !remove_ids.iter().any(|r| r.eq_ignore_ascii_case(&c.id)));
            }
            if let Some(add) = patch.add_custom_tags {
                setup.rules.custom_tags.extend(add);
            }
        }
        let (resp, rescan) = apply_library_setup(s, setup)?;
        Ok(((resp, rescan), rescan))
    })
    .await
}

/// Core Inbox setup validation and persistence (must run inside `save_exclusively`).
pub(crate) fn apply_inbox_setup(
    s: &AppState,
    setup: InboxSetup,
    key: Option<Option<String>>,
) -> coversync_core::Result<(InboxSetupResponse, bool)> {
    let before = s.lib.inbox_setup()?;
    let setup = setup.normalize()?;
    if let Some(f) = &setup.folder
        && !std::path::Path::new(f).is_dir()
    {
        return Err(coversync_core::Error::Invalid(format!(
            "The Inbox folder {f} doesn't exist or isn't a folder."
        )));
    }
    must_be_folder(setup.uploads.as_deref(), "uploads folder")?;
    if let Some(u) = &setup.uploads {
        upload::check_parent(std::path::Path::new(u))?;
    }
    let library = s.lib.library_setup()?.folder;
    inbox::check_folders(setup.folder.as_deref(), library.as_deref())?;
    inbox::check_uploads(
        setup.uploads.as_deref(),
        setup.folder.as_deref(),
        library.as_deref(),
    )?;
    must_be_folder(setup.trash.as_deref(), "trash folder")?;
    if let Some(t) = &setup.trash {
        coversync_core::trash::check_parent(std::path::Path::new(t))?;
    }
    inbox::check_trash(
        setup.trash.as_deref(),
        setup.folder.as_deref(),
        setup.uploads_folder().as_deref(),
        library.as_deref(),
    )?;
    if let Some(key) = key {
        s.lib.set_acoustid_key(key.as_deref())?;
    }
    let saved = s.lib.set_inbox_setup(setup)?;
    // Suggestions found with the old key (or settings) shouldn't linger.
    s.identify.clear();
    crate::uploads::follow_folder(s);
    let moved = before.folder != saved.folder || before.uploads != saved.uploads;
    Ok((inbox_response(s, saved)?, moved))
}

/// Changes to the Inbox autofill rules; omitted fields stay unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AutofillPatch {
    pub album_artist_from_artist: Option<bool>,
    pub various_artists: Option<bool>,
    pub artist_from_album_artist: Option<bool>,
    pub album_tags_from_tracks: Option<bool>,
    pub single_track: Option<bool>,
    pub single_disc: Option<bool>,
    pub disc_from_folder: Option<bool>,
    pub totals: Option<bool>,
    pub track_from_file_name: Option<bool>,
    pub title_from_file_name: Option<bool>,
    pub album_from_folder: Option<bool>,
    pub year_from_folder: Option<bool>,
}

/// Changes to the Smart suggestions toggles; omitted fields stay unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SuggestionsPatch {
    /// Enable Smart suggestions during import.
    pub enabled: Option<bool>,
    /// Suggest romanized or English titles/names for non-Latin scripts.
    pub prefer_english: Option<bool>,
    /// Format CJK person names family-name first when romanizing.
    pub family_name_first: Option<bool>,
}

/// Changes to Inbox setup; omitted fields stay unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InboxSetupPatch {
    /// Ingest mode: "copy" or "move".
    pub ingest: Option<IngestMode>,
    /// Absolute path to the Inbox folder ("" clears it).
    pub folder: Option<String>,
    /// Absolute path to the uploads folder ("" resets to Inbox/Uploads).
    pub uploads: Option<String>,
    /// Partial patch to Inbox autofill rules (omitted fields stay unchanged).
    pub autofill: Option<AutofillPatch>,
    /// Partial patch to Smart suggestions toggles (omitted fields stay unchanged;
    /// the AcoustID API key is never exposed or modified via MCP).
    pub suggestions: Option<SuggestionsPatch>,
    /// Preserve Inbox file modification time as Library date added.
    pub keep_added: Option<bool>,
    /// Absolute path to the trash folder for deleted albums and the originals
    /// of Move imports ("" disables trash).
    pub trash: Option<String>,
    /// Days the trash folder keeps files, and tag saves can be undone (1–3650).
    pub trash_days: Option<u32>,
}

/// Atomically read, patch, validate, and save Inbox setup under the jobs lock.
/// Returns `(InboxSetupResponse, rescan_triggered)`.
pub async fn patch_inbox_setup(
    state: &Shared,
    patch: InboxSetupPatch,
) -> ApiResult<(InboxSetupResponse, bool)> {
    save_exclusively(state, Setup::Inbox, move |s| {
        let mut setup = s.lib.inbox_setup()?;
        setup.folder = patch.folder.or(setup.folder);
        setup.uploads = patch.uploads.or(setup.uploads);
        setup.trash = patch.trash.or(setup.trash);
        apply!(patch => setup, ingest, keep_added, trash_days);
        if let Some(autofill) = patch.autofill {
            apply!(
                autofill => setup.autofill,
                album_artist_from_artist,
                various_artists,
                artist_from_album_artist,
                album_tags_from_tracks,
                single_track,
                single_disc,
                disc_from_folder,
                totals,
                track_from_file_name,
                title_from_file_name,
                album_from_folder,
                year_from_folder,
            );
        }
        if let Some(suggestions) = patch.suggestions {
            apply!(suggestions => setup.suggestions, enabled, prefer_english, family_name_first);
        }
        let (resp, moved) = apply_inbox_setup(s, setup, None)?;
        Ok(((resp, moved), moved))
    })
    .await
}
