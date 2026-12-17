//! Shared Library and Inbox setup save + atomic patch helpers.

use coversync_core::art::Placement;
use coversync_core::inbox::IngestMode;
use coversync_core::rules::CustomTag;
use coversync_core::substitute::Substitution;
use coversync_core::template::Template;
use coversync_core::{InboxSetup, LibrarySetup, inbox, upload};

use crate::api::{
    ApiResult, InboxSetupResponse, SetupResponse, inbox_response, must_be_folder, save_exclusively,
    setup_response,
};
use crate::events::{Notice, Setup};
use crate::{AppState, Shared};

/// Core Library setup validation and persistence (must run inside `save_exclusively`).
fn apply_library_setup(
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

/// Save a complete Library setup (used by REST `PUT /api/library/setup`).
pub async fn save_library_setup(state: &Shared, setup: LibrarySetup) -> ApiResult<SetupResponse> {
    save_exclusively(state, Setup::Library, move |s| {
        apply_library_setup(s, setup)
    })
    .await
}

/// Partial patch for album art rules; omitted fields remain unchanged.
#[derive(Debug, Default)]
pub struct ArtRulesPatch {
    pub required: Option<bool>,
    pub placement: Option<Placement>,
    pub file_name: Option<String>,
}

/// Partial patch for Library hide-tracks rules; omitted fields remain unchanged.
#[derive(Debug, Default)]
pub struct HideTracksPatch {
    pub enabled: Option<bool>,
    pub patterns: Option<Vec<String>>,
}

/// Partial patch for Library setup. Omitted fields remain unchanged.
/// For `folder`, `Some("")` clears the folder setting.
#[derive(Debug, Default)]
pub struct LibrarySetupPatch {
    pub folder: Option<String>,
    pub structure: Option<String>,
    pub required_tags: Option<Vec<String>>,
    pub art: Option<ArtRulesPatch>,
    pub separator: Option<String>,
    pub split_at: Option<Vec<String>>,
    pub substitutions: Option<Vec<Substitution>>,
    pub collections: Option<Vec<String>>,
    pub add_collections: Option<Vec<String>>,
    pub remove_collections: Option<Vec<String>>,
    pub custom_tags: Option<Vec<CustomTag>>,
    pub add_custom_tags: Option<Vec<CustomTag>>,
    pub remove_custom_tag_ids: Option<Vec<String>>,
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
        if let Some(folder) = patch.folder {
            setup.folder = Some(folder);
        }
        if let Some(structure) = patch.structure {
            setup.structure = structure;
        }
        if let Some(required_tags) = patch.required_tags {
            setup.rules.required_tags = required_tags;
        }
        if let Some(art) = patch.art {
            if let Some(required) = art.required {
                setup.rules.art.required = required;
            }
            if let Some(placement) = art.placement {
                setup.rules.art.placement = placement;
            }
            if let Some(file_name) = art.file_name {
                setup.rules.art.file_name = file_name;
            }
        }
        if let Some(separator) = patch.separator {
            setup.rules.separator = separator;
        }
        if let Some(split_at) = patch.split_at {
            setup.rules.split_at = split_at;
        }
        if let Some(substitutions) = patch.substitutions {
            setup.rules.substitutions = substitutions;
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
        if let Some(hide) = patch.hide_tracks {
            if let Some(enabled) = hide.enabled {
                setup.rules.hide_tracks.enabled = enabled;
            }
            if let Some(patterns) = hide.patterns {
                setup.rules.hide_tracks.patterns = patterns;
            }
        }
        let (resp, rescan) = apply_library_setup(s, setup)?;
        Ok(((resp, rescan), rescan))
    })
    .await
}

/// Core Inbox setup validation and persistence (must run inside `save_exclusively`).
fn apply_inbox_setup(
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

/// Save a complete Inbox setup (used by REST `PUT /api/inbox/setup`).
pub async fn save_inbox_setup(
    state: &Shared,
    setup: InboxSetup,
    acoustid_key: Option<String>,
) -> ApiResult<InboxSetupResponse> {
    let key = acoustid_key
        .as_deref()
        .map(inbox::acoustid_key)
        .transpose()?;
    save_exclusively(state, Setup::Inbox, move |s| {
        apply_inbox_setup(s, setup, key)
    })
    .await
}

/// Partial patch for Inbox autofill rules; omitted fields remain unchanged.
#[derive(Debug, Default)]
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

/// Partial patch for Smart suggestion toggles; omitted fields remain unchanged.
#[derive(Debug, Default)]
pub struct SuggestionsPatch {
    pub enabled: Option<bool>,
    pub prefer_english: Option<bool>,
    pub family_name_first: Option<bool>,
    pub save_lookups: Option<bool>,
}

/// Partial patch for Inbox setup (never exposes or modifies the AcoustID key).
/// For folder paths (`folder`, `uploads`, `trash`), `Some("")` clears the setting.
#[derive(Debug, Default)]
pub struct InboxSetupPatch {
    pub ingest: Option<IngestMode>,
    pub folder: Option<String>,
    pub uploads: Option<String>,
    pub autofill: Option<AutofillPatch>,
    pub suggestions: Option<SuggestionsPatch>,
    pub keep_added: Option<bool>,
    pub trash: Option<String>,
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
        if let Some(ingest) = patch.ingest {
            setup.ingest = ingest;
        }
        if let Some(folder) = patch.folder {
            setup.folder = Some(folder);
        }
        if let Some(uploads) = patch.uploads {
            setup.uploads = Some(uploads);
        }
        if let Some(a) = patch.autofill {
            if let Some(v) = a.album_artist_from_artist {
                setup.autofill.album_artist_from_artist = v;
            }
            if let Some(v) = a.various_artists {
                setup.autofill.various_artists = v;
            }
            if let Some(v) = a.artist_from_album_artist {
                setup.autofill.artist_from_album_artist = v;
            }
            if let Some(v) = a.album_tags_from_tracks {
                setup.autofill.album_tags_from_tracks = v;
            }
            if let Some(v) = a.single_track {
                setup.autofill.single_track = v;
            }
            if let Some(v) = a.single_disc {
                setup.autofill.single_disc = v;
            }
            if let Some(v) = a.disc_from_folder {
                setup.autofill.disc_from_folder = v;
            }
            if let Some(v) = a.totals {
                setup.autofill.totals = v;
            }
            if let Some(v) = a.track_from_file_name {
                setup.autofill.track_from_file_name = v;
            }
            if let Some(v) = a.title_from_file_name {
                setup.autofill.title_from_file_name = v;
            }
            if let Some(v) = a.album_from_folder {
                setup.autofill.album_from_folder = v;
            }
            if let Some(v) = a.year_from_folder {
                setup.autofill.year_from_folder = v;
            }
        }
        if let Some(sg) = patch.suggestions {
            if let Some(v) = sg.enabled {
                setup.suggestions.enabled = v;
            }
            if let Some(v) = sg.prefer_english {
                setup.suggestions.prefer_english = v;
            }
            if let Some(v) = sg.family_name_first {
                setup.suggestions.family_name_first = v;
            }
            if let Some(v) = sg.save_lookups {
                setup.suggestions.save_lookups = v;
            }
        }
        if let Some(keep_added) = patch.keep_added {
            setup.keep_added = keep_added;
        }
        if let Some(trash) = patch.trash {
            setup.trash = Some(trash);
        }
        if let Some(trash_days) = patch.trash_days {
            setup.trash_days = trash_days;
        }
        let (resp, moved) = apply_inbox_setup(s, setup, None)?;
        Ok(((resp, moved), moved))
    })
    .await
}
