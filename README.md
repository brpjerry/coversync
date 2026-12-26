# coversync

A music library manager and tag editor that runs as a lightweight daemon with a
browser-based UI. It indexes an **Inbox** of unmanaged music and imports albums
into a managed **Library**, copying or moving files into a folder structure you
define while enforcing tag and album art rules and filling in or correcting tags
during import. Server-side Library syncing is implemented; additional device
apps are planned next.

This is an early-stage project designed for a single user with a password (see
[Signing in](#signing-in)) on a home server.

## Features

- **Browse**: Inbox and Library album grids with cover art, a sort menu in the
  top bar, search, an audio player, and a tag editor. "Recently added" sorts
  newest files first in the Inbox, and most recently imported first in the
  Library (the import timestamp is stored in the Library database, so tag edits
  and file moves don't change it)—or in the Inbox's order when **Preserve
  modification date** is enabled in Inbox setup. The player starts at full
  volume and then remembers the last volume set in that browser. The sidebar
  filters albums by tag: pick a tag such as Genre from the dropdown, search its
  values, and check the ones to display. Multiple checked values within one tag
  broaden the filter (OR), values across different tags narrow it (AND), and
  multi-value tags (split using Library setup's separator and name-splitting
  phrases; see below) list each value individually. **None** (listed last)
  matches albums with no value for that tag (Album artist and Year use the
  grid's displayed values, so an album without an `ALBUMARTIST` tag appears
  under its track artist). The sidebar also filters by Collection and by **Needs
  attention**, which lists missing requirements: each tag required by rules or
  the folder structure (evaluated after autofill in the Inbox), required album
  art by name, and **Incomplete** for albums with gaps in their track or disc
  numbering (**None** matches albums with nothing missing). When a Needs
  attention filter is active, album cards show what is missing. **Incomplete**
  flags missing track numbers below the highest present track number (or up to
  the track total) and missing discs below the highest present disc number.
  Discs beyond the highest present disc aren't flagged as missing because disc
  totals often include a bonus DVD or Blu-ray, and albums containing any
  unnumbered track aren't flagged as incomplete (since an unnumbered track could
  belong to any gap). When every disc stores the album-wide track total instead
  of a per-disc total, coversync still counts at least the total number of
  missing tracks even when tags don't indicate which disc they belong to. The
  album page shows missing track numbers inline in the tracklist (placed between
  discs when numbering runs continuously across discs and tags don't identify
  which disc a gap belongs to). This check runs locally without MusicBrainz;
  Smart suggestions (below) separately list tracks on a MusicBrainz release that
  are missing from the album.
- **Tag editor** (open via **Edit tags** on a Library album, or **Import** on an
  Inbox album when Smart suggestions are off; see Import): displays album-wide
  fields (album, album artist, date, genre) and per-track fields (track number,
  disc number, title, artist) up front—plus Collection on Library albums (see
  Collections). **Show all tags** expands every other tag on the album, grouped
  as in Library setup, and **Add a tag** adds tags not yet present. Album-wide
  fields show the shared value across all tracks; when tracks differ, the field
  indicates mixed values, typing updates every track, and **Per track** switches
  to per-track editing. Date displays the raw tag text (`2010.08.25` remains
  unchanged unless edited). Multi-value tags are shown joined by Library setup's
  separator. Read-only tags preserved unchanged on save include unrecognized
  tags (`TITLE_JP`, `CDTOC`, etc.), binary or description-keyed tags (such as
  iTunes `COMM:iTunNORM`), and secondary tag blocks on a file (such as ID3v2
  inside a FLAC, or `RIFF INFO · IXYZ` alongside ID3v2 in a WAV). `TRACKNUM` (a
  legacy track-number tag) is removed when saving a file that already has a
  standard track number. Edits are written back under the tag key already used
  by the file; any value the format would drop (such as an MP4 compilation flag
  set to `"yes"`), or any tag unsupported by one of the album's files, rejects
  the save before modifying any file. `GET /api/albums/{id}/tags` returns each
  track's values by tag kind along with read-only tags; saves can send any tag
  kind per track via `kinds`.
  In the Library, saving relocates every file in the album to match Library
  setup's current folder structure using the saved tags (edited or not):
  changing a title renames the file, changing the album title (or any tag used
  in folder names) moves the album's files to the new folder, and albums
  imported under an older template move to match the current one. Saving a new
  folder structure does not move existing files automatically; **Move files to
  match** below it in Library setup (`POST /api/library/restructure` with `{}`)
  moves every non-conforming album the same way saving each album would, and
  lists any albums that couldn't be moved along with the reason. When all tracks
  in a folder move to the same destination folder, cover images move with them
  unless the filename already exists there or other audio files remain behind.
  Empty folders are deleted. A Library album folder should contain only what
  import placed there (its tracks and cover art); a save that would leave other
  files behind in a vacated folder is rejected. Moved tracks retain their IDs
  and import dates, so clients referencing a track at its previous path still
  find it. The Library must reside on a local case-sensitive filesystem (ext4,
  btrfs, or NTFS as mounted on Linux), not a network share or FAT: saves that
  move files are rejected if safe non-overwriting renames aren't supported or if
  case folding applies. A save is rejected before any file is written if the
  folder structure can't produce valid paths: an empty title, two tracks mapping
  to the same path, an existing file at the target path or blocking a directory,
  a filename starting with `.` (skipped by scans), a folder name starting with
  `.coversync` (any case), a symlinked folder, a target on another filesystem,
  any of the constraints above, or a move attempted before the Library database
  exists (created on first import). If some files fail to move after tags are
  written (for example, due to a file appearing concurrently), all moved files
  are rolled back and an error is reported. Moves are recorded in the Library
  database before execution, and any moves not yet re-indexed if `coversyncd`
  stops unexpectedly are rolled back on the next scan.
  A save is rejected before writing anything if the album changed after the
  editor loaded it—whether saved from another browser or app, or modified,
  added, or removed on disk and detected by a scan. The editor displays a notice
  that the album changed elsewhere (including in real time while editing; see
  Live updates), loads the current state with changed fields highlighted, and
  keeps your unsaved edits on top so you can save again to apply them or click
  **Reload** to discard them. API clients get the same conflict check by sending
  back the album's `version` along with track IDs and paths in `PUT
  /api/albums/{id}/tags`, receiving HTTP 409 with the current album state on a
  mismatch; saves omitting those fields overwrite unconditionally as before. The
  `album_changed` event includes the album's new `version`.
- **Library setup**: configures required tags, album art rules (external cover
  file, embedded art, or both; required or optional; and the cover filename),
  and the folder structure template, such as
  `{album_artist}/{year} - {album}/{track_number} - {title}`. `{track_number}`
  is zero-padded and the file extension is appended automatically. Multi-value
  tags (album artists, genres; see Multiple values) expand to their first value
  only, so `{album_artist}` for `Ado;Eve` resolves to `Ado`.
  `{album:40}` truncates a value to at most 40 characters, breaking at a nearby
  word boundary when possible. Conditionals use Jinja-style `{% if … %}` / `{%
  elif … %}` / `{% else %}` / `{% endif %}` blocks, which can span multiple
  lines and folders (`/`) and be nested. Conditions support tag presence
  (`collection`), exact equality/inequality (`collection == "Soundtracks"`,
  `collection != "Live"`), membership (`collection in ("Anime", "Games")`, `not
  in`), boolean operators (`and`, `or`, `not`, `(…)`), and the album flags
  `multi_disc` and `single`. For multi-value tags, `==` and `in` match if any
  split value matches, and an absent tag satisfies `!=` and `not in`. Newlines
  and indentation around line breaks are ignored, while inline spaces are
  preserved. Reusable segments can be declared at the top with `{% set name = …
  %}` or `{% set name %}…{% endset %}` and referenced as `{name}`. Legacy `< >`
  optional segments still work: a segment inside `< >` is omitted when any
  contained variable is empty, when it contains `{disc_number}` on a single-disc
  album, or when it contains `{track_number}` on a single. A folder segment
  containing only omitted parts and whitespace is dropped (earlier versions
  turned whitespace between two omitted parts into `_`, so re-applying the
  structure to existing files can move them up one folder). The default
  template, `{album_artist}/{album}/<{disc_number}-><{track_number} - >{title}`,
  names files `2-05 - Title`, `05 - Title`, or `Title`; `<Disc {disc_number}>/`
  creates disc subfolders only for multi-disc albums. Generated paths are safe
  for Windows, SMB shares, and FAT32/exFAT cards: `/ \ : * ? " < > |` are
  replaced in tag values and disallowed in template text, Windows reserved names
  (`CON`, `NUL`, `COM1`, etc.) get a leading `_`, and trailing dots and spaces
  are stripped. Tags referenced on the template branch an album takes (outside
  `< >`, other than `{collection}`) are automatically required on import. Rules
  and the Library index are stored inside the Library folder itself (see
  [Moving the Library](#moving-the-library)).
- **Multiple values** (Library setup): configures the separator joining multiple
  values of a tag (`;` by default) and phrases that join names (`feat.`, `ft.`,
  `featuring`, and `(CV` by default). A separator inside brackets doesn't split
  the value: `Unit (A;B);Eve` is `Unit (A;B)` and `Eve`. In artist, album
  artist, composer, and other person-name tags (excluding sort names), any
  configured phrase between two names is replaced with the separator both on
  import and in MusicBrainz suggestions: `Ado feat. Eve` becomes `Ado;Eve`, and
  `Hoshizora Rin (CV. Iida Riho)` becomes `Hoshizora Rin;Iida Riho`. Matching
  ignores case and full-width forms, consumes a `:` or `.` immediately following
  a phrase, strips enclosing brackets when a phrase starts with an opening
  bracket (so a `(` phrase paired with `,` turns `Unit (A, B)` into `Unit;A;B`),
  and splits only between two names in the same value—never inside a word
  (accented letters count as word characters; Chinese, Japanese, and Korean
  don't require spaces). When a file stores multiple entries for the same tag
  (for example, two `ARTIST` comments), all entries are read together when one
  splits so no values are lost. Values typed manually in the import dialog are
  written verbatim; the dialog indicates which tags were split. Sidebar filters
  also split names at these phrases, so individual artists can be filtered in
  the Inbox too.
- **Substitutions** (Library setup): regular expressions applied to selected
  tags using vim-style syntax: `s/pattern/replacement/flags` (any ASCII
  punctuation except `\` can be used in place of `/`). Patterns are Perl-style,
  like vim's `\v` (`(a|b)+`, `\d{4}`, `\b`), without look-around or
  back-references. Flags are `g` (replace all matches instead of only the first)
  and `i` (case-insensitive). In replacements, `&` and `\0` insert the full
  match, `\1`–`\9` insert capture groups, `\u`/`\l` change the case of the next
  character, and `\U`/`\L` change case up to `\E`. Rules run in order after name
  splitting, both on imported tags (the import dialog notes which tags were
  modified; manually typed values remain unchanged) and on MusicBrainz
  suggestions. Multi-value tags (names, genres, release types, MusicBrainz
  artist IDs) have rules applied to each value independently; single-value tags
  are transformed as a whole. When a file stores a multi-value tag across
  multiple entries (for example, two `ARTISTS` comments), all entries are read
  together when a rule modifies it so none are lost; for single-value tags, only
  the first value is read, and a matching rule replaces any duplicate entries
  (matching manual edits in the import dialog). For example, `s/ \(Live\)$//` on
  title turns `Song (Live)` into `Song`, and `s/^(.+), The$/The \1/` on artist
  turns `Beatles, The` into `The Beatles`. Rules that would leave a tag empty
  are skipped, and suggestions made invalid by a rule (such as an invalid date)
  aren't offered.
- **Collections** (Library › Custom tags): named groups of albums (for example,
  all albums in a franchise). The import dialog offers them per album,
  defaulting to the album's existing collection. An album without one defaults
  to the collection last selected (or imported with) in that browser if it still
  exists in Library setup, or **None** otherwise. The chosen collection is
  written to the files' `COLLECTION` tag (a Vorbis comment, an ID3v2 `TXXX`
  frame, or an MP4 `----:com.apple.iTunes` atom). A Library album's tag editor
  includes a Collection dropdown with the configured options (plus any
  collection already present on its tracks); saving a different collection moves
  the album's files according to the folder structure. Collections are selected
  from the list rather than typed free-form. In folder templates, `{collection}`
  is always optional: `{collection}/{album_artist}/{album}/…` places uncollected
  albums directly under `{album_artist}`.
- **Custom tags** (Library › Custom tags): user-defined free-text tags, storing
  one value either per album or per track. A tag named `Anime Series` becomes
  the folder template variable `{anime_series}` and the file tag `ANIME_SERIES`
  (a Vorbis comment, an ID3v2 `TXXX` frame, or an MP4 `----:com.apple.iTunes`
  atom); renaming the label keeps both unchanged. Initial names must start with
  and contain ASCII letters to derive the variable and tag key. Custom tags
  appear under **Custom** directly below Core in Library setup's Rules; they can
  be marked required, used in folder structures (including device templates) and
  substitutions, sorted and filtered by, and edited in both the single-album and
  batch tag editors. Adding or removing a custom tag re-reads files on rescan so
  existing values appear automatically.
- **Hide tracks** (Library setup): case-insensitive regular expressions
  (by default `\boff[\s-]*vocal\b` and `\binstrumental\b`) matched against
  Library track titles. When enabled, matching tracks on an album that also has
  non-matching tracks are left out of its track count, duration, filters,
  search, and playback, and are removed from synced devices; the files stay in
  the Library folder, and albums where every track matches stay fully visible.
  An album sheet can reveal its hidden tracks, and turning the rule off shows
  them everywhere again.
- **Import** (click **Import** on an Inbox album, or right-click it): Inbox
  files are read-only, so tag edits are applied while importing into the
  Library. With Smart suggestions off, Import opens the album's tag editor and
  writes edits to the Library copy; with Smart suggestions on, the import dialog
  presents MusicBrainz tag suggestions instead. coversync then validates the
  configured rules and required template tags, prompts for any missing fields
  (and the collection, if collections are defined), and copies or moves the
  files into place with the new tags and art. Original files are never modified:
  in Copy mode they are hidden from the Inbox afterward, and in Move mode they
  leave the Inbox once the new files and their folders are safely on disk. They
  go to Inbox setup's trash folder and stay there for its retention period, so
  the import can be undone; without a trash folder, they are deleted. If writing
  the new files to disk or moving the originals to the trash folder fails, the
  originals are kept and hidden as in Copy mode, and a notice says so. Some
  network filesystems can't confirm that folders are on disk; there, the
  originals leave without that check. A read-only original produces a writable
  copy in the Library.
  Unrecognized tags (`TITLE_JP`, `CDTOC`, ripper-specific tags) are preserved as
  is, along with FLAC/Ogg ratings and the file's vendor string. Recognized tags
  are written in coversync's standard format: `ORGANIZATION` as `LABEL`,
  `TOTALTRACKS` as `TRACKTOTAL`, `TRACKNUMBER=01/12` as `TRACKNUMBER=1` and
  `TRACKTOTAL=12`, and ID3v2 tags as version 2.4. If a file contains tags that
  can't be written back intact (for example, an ID3v2 chapter frame using byte
  offsets), the file is left untouched and the import reports the reason. Tag
  editor saves behave the same way. FLAC is the Library's only lossless format:
  WAV, AIFF, WavPack, Monkey's Audio, and ALAC files are converted to FLAC on
  import using `ffmpeg`, and kept only if the decoded audio matches the original
  sample-for-sample (floating-point or 32-bit audio that FLAC can't represent
  losslessly, files with more than one audio stream, and files `ffmpeg` can't
  decode cleanly are rejected). Tags carry over as far as Vorbis comments
  support them (tags without a `lofty` key aren't copied), and the dialog lists
  which tracks will be converted. coversync never writes APE tags (because
  `lofty` can truncate audio when rewriting them): Musepack and hybrid WavPack
  files (whose correction files `ffmpeg` can't read) can't be imported, WavPack
  and Monkey's Audio files already in the Library can't be edited, and APE tags
  on MP3 files (such as ReplayGain from MP3Gain) are left untouched.
- **Undo import**: a Library album shows **Undo import** on its detail sheet as
  long as all of its tracks are still the imported copies and their originals
  are still there: hidden in the Inbox after a Copy import (**Show hidden files**
  clears the copy tracking), or in the trash folder after a Move import, until
  its retention period ends. Undo still works after tag saves move tracks, but not after the
  Library folder itself has been moved. Undo deletes the album's files from the
  Library along with any edits made there. If a folder is left containing only
  the cover file, that cover file is deleted too, and empty folders are removed;
  any other files (such as booklet scans) remain in place. The untouched
  originals reappear in the Inbox, moved back from the trash folder to where they
  were if necessary. Undo is blocked if any original is missing, since the
  Library then holds the only copy, or if another file has taken its place in
  the Inbox. Albums imported before this feature existed, or whose originals
  Move mode deleted for lack of a trash folder, can't be undone.
- **Undo last save**: a Library album shows **Undo last save** on its detail
  sheet (**Undo last move** if its files were only moved) after its tags were
  edited or **Move files to match** moved it. Undo puts the album's tracks back
  exactly as they were before that save: tags, embedded art, names, folders, and
  dates. Cover images beside them move back with the album, as in a save; one
  that went into an album folder still in use stays there. Undoing again steps
  back through earlier saves. The toast shown after editing one or more albums,
  or after Move files to match, has an **Undo** that takes back all of them.
  Saves are kept for Inbox setup's trash retention period (30 days by default),
  with or without a trash folder. Only the parts of a file that a save replaced
  are stored, in the Library's database: a few kilobytes per track, plus the
  size of its embedded cover in Ogg, Opus, and M4A files. A file is stored
  whole when its audio can't be matched up with the saved file's, as when an Ogg
  or Opus file's tags take up another number of pages. A save can't be undone
  once any of its files has been changed outside coversync, and an undo can't be
  undone. Paired devices sync the result like any other edit.
- **Delete** (right-click an album in the Inbox or Library; with multiple
  selected, click **Delete N selected** on any of them): executes immediately
  with no confirmation prompt. The album's tracks are removed, along with any of
  its folders that contain no other audio files (neither another album's tracks
  nor hidden Inbox files), including cover art, booklet scans, and logs; folders
  shared with another album keep everything except this album's tracks. The
  Inbox, uploads, and Library root folders are never deleted, and empty parent
  folders above the album are removed. When a **trash folder** is set in Inbox
  setup, deleted files move there instead—one folder per album keeping its
  original name (deduplicated as `Name (2)` if needed), copied across
  filesystems when necessary; move it back to restore the album. coversync
  purges trashed albums older than Inbox setup's retention period (30 days by
  default), checking at startup and hourly, and never touches anything else in
  that folder: trashed albums include a `.coversync-trash` file recording when
  they were deleted. Without a trash folder configured, files are permanently
  deleted. A Library album's Copy-mode Inbox originals remain hidden, and paired
  devices remove the album on their next sync. The trash folder must be separate
  from the Inbox, uploads, and Library folders; albums left in an old trash
  folder stay there if you change the path.
- **Importing several albums**: use **Select** in the Inbox's top bar, an
  album's context menu, or Ctrl/⌘-click or Shift-click to select albums.
  Ctrl/⌘+A selects all visible albums, and Esc exits selection mode. The
  selection bar shows the total count (including selected albums hidden by
  active search or filters), and **Import N** steps through them in Inbox order.
  Each album opens in the import dialog (with Smart suggestions off, it shows
  fields for missing tags, collection, and art; import an album individually to
  edit all of its tags), with a strip of covers indicating each album's status:
  looking up, needs input, importing, imported, skipped, or failed. **Import &
  next** runs the import in the background (the page warns before you leave
  while imports are in progress) and advances to the next album, **Skip** leaves
  the album in the Inbox, and Alt+←/→ moves between albums without deciding.
  Lookups run ahead one at a time, prioritizing the current album. The
  suggestions quick-selection option (**Select all**, **Empty tags only**,
  **None**) carries over to the next album, as does the selected collection (see
  Collections). Quick-selection options apply only to releases matching the
  album's exact track count where every track pairs, like the default selections. **Stop** ends the
  batch while keeping the remaining albums selected. A summary lists each
  album's outcome with **Retry** for failed imports.
- **Editing several albums**: use **Select** in the Library's top bar, an
  album's context menu, or Ctrl/⌘-click or Shift-click to select albums, just as
  in the Inbox. **Collection ▾** assigns them to a collection (or **None**) in
  one step; on phones, this button is omitted from the bar and placed inside
  **Edit tags…**. **Edit tags…** sets Collection, Album artist, and Genre on
  every track of each selected album: each field displays how many albums share
  each value, and leaving a field unchanged preserves each album's existing
  value. The dialog prevents clearing tags required by rules or by every
  template branch, including setting a required Collection to None; each
  individual save also checks the requirements for that album's specific branch.
  Albums are saved sequentially using the same checks as the single-album tag
  editor (albums changed elsewhere since their tags were loaded aren't saved),
  and albums that already match the requested values are left untouched. The
  selection clears once saves begin; queued cards appear dimmed and a toast
  tracks progress (the page warns before you leave while saves are in progress).
  Albums that couldn't be saved as requested (failed, or saved but not moved)
  are listed via the toast's **Show** link, which stays open until dismissed;
  **Select these** re-selects failed albums so you can retry them.
- **Inbox setup**: configures Copy or Move mode; **Preserve modification date**,
  which uses an album's Inbox date (its newest file's modification time) as its
  Library date added instead of the import timestamp so Recently added keeps the
  Inbox's order (the import dialog displays the date it will use); autofill for
  empty tags that can be inferred safely (album artist from artist, track
  numbers from filenames, etc.); the uploads folder (see
  [Uploading albums](#uploading-albums)); and the trash folder for deleted
  albums and the originals of Move imports, along with retention days (see
  Delete).
- **Uploads**: drag and drop album folders or files onto the Inbox, or use the
  Upload button in the top bar, to upload them to the server's uploads folder
  and index them in the Inbox while preserving subfolders such as `CD1/` and
  `CD2/`. An upload panel shows each upload's progress with **Cancel**, and
  **Show** once the album appears in the Inbox (see
  [Uploading albums](#uploading-albums)). The desktop app uploads the same way;
  `tools/upload.py` uploads folders from a terminal.
- **Smart suggestions** (optional): looks up albums on MusicBrainz using
  Chromaprint fingerprints on AcoustID when available, falling back to tagged
  barcode/UPC and ISRCs or album title and artist. Artists credited under
  another name on MusicBrainz (such as 汐れいら for "Ushio Reira") are matched
  through sort names and aliases, with each name in a joint credit looked up
  separately. Among releases matched by fingerprint, those
  whose recordings credit the album's own artist rank first, so another artist's
  cover merged by AcoustID doesn't win solely by matching the track count. A
  release that credits none of the album's artists on paired tracks is flagged
  in the dialog, with none of its suggestions checked by default. The dialog
  offers selectable MusicBrainz tags (values for empty tags and corrections for
  differing ones) and lists release tracks that weren't paired with any file in
  the album (collapsing completely unpaired discs, such as a DVD, into a single
  line) so you can see what is missing if it's that release. **Prefer English**
  suggests romanized or English titles and artist names for releases in other
  scripts, and **Reverse first and last names** formats Chinese, Japanese, and
  Korean names family-name first. In the Release list, another release's title
  or artist is also shown romanized when it matches the selected release's
  title, a track title, a credit, or a credited artist (reusing the selected
  release's readings rather than looking up each release separately). AcoustID
  and MusicBrainz results are cached, so previously identified albums (such as
  re-imports) only need fingerprinting; the dialog displays when the lookup was
  run, and **Look up again** queries both services fresh. Lookups that find no
  matches aren't cached and are retried each time. With **Save lookups** off,
  every album is queried fresh and no cache entries are read or saved.
- **Appearance**: configures which sorts appear in the sort menu, which tags the
  sidebar filters by (plus its Library group: Needs attention and Collection),
  and cover size. Settings saved from older versions where Needs attention and
  Collection were sort options keep them enabled as filters.
- **Sync** (includes the server, the shared client engine, and the
  [sync agent](#sync-agent) for desktops and laptops; additional device apps are
  planned): devices pair with the server from Sync setup, each with its own
  token (see [Pairing devices](#pairing-devices)), and are listed in the
  sidebar's Sync section. Each device syncs the full Library using its own
  settings in Sync setup: either the Library's folder structure or a custom one,
  its audio files (the originals, or Opus at 128 to 256 kbit/s), its art
  settings (external cover file and maximum cover width), and automatic sync
  conditions. For a device that takes Opus, the server converts the Library's
  FLACs with `ffmpeg` ahead of its syncs, on every core at low priority, and
  keeps the results in the cache folder until no device uses them. Tags,
  pictures, and gapless lengths are preserved, a tag edit reaches the device
  without encoding again, and lossy files are sent as they are. The sync API
  (`/api/sync/v1/`, types in `crates/coversync-protocol`) plans every sync on
  the server: devices download new files concurrently by content hash and rename
  moved files without maintaining a local database. Because the server tracks
  what each device holds, routine syncs don't need to scan the device. Sync
  setup displays each device's last sync, remaining changes, failed files, and
  unrecognized files in its sync folder, along with **Sync now** and **Check
  files**. The sidebar Sync section can be disabled in Sync setup. The client
  sync engine (`crates/coversync-replica`), shared by all clients, executes
  server plans into a local folder using concurrent downloads, verifying hashes
  as data arrives, resuming interrupted transfers, and moving each file into
  place only once complete.
- **Live updates**: tag edits, imports, saved settings, and scans appear in all
  other open browser tabs immediately without reloading. Updates arrive over the
  daemon's event stream at `/api/events`; when the stream is unavailable (for
  example, while the daemon restarts), the page falls back to polling and
  catches up once the stream reconnects. The stream requires authentication like
  the rest of the API and closes within 20 seconds after its session ends (on
  sign-out or password reset); while signed out, the page waits and reconnects
  after sign-in. In-progress tag edits are preserved: if the album changes
  elsewhere while you're editing, the editor displays a notice with a reload
  option, and saving applies your edits on top of the updated state (see Tag
  editor). Each visible coversync tab holds an open connection for the event
  stream (tabs hidden for a few seconds release it). Over plain HTTP/1.1, such
  as at <http://127.0.0.1:8770/>, browsers limit connections to six per server
  across all tabs, so multiple visible tabs can block one another; placing an
  HTTPS (HTTP/2) reverse proxy in front removes this limit.

```text
crates/coversync-core   scanning (lofty), SQLite index, covers, tags, import, MusicBrainz
crates/coversync-protocol  sync API request and response types shared by server and clients;
                        `cargo run -p coversync-protocol --example sync_client` syncs a folder
crates/coversync-replica  shared client sync engine; `cargo run -p coversync-replica
                        --example replica` syncs a folder with it
crates/coversync-cli    `coversync`, the CLI for machines keeping a copy of the Library:
                        `coversync run` is the background sync agent
crates/coversyncd       axum HTTP API with the web UI embedded in the binary
crates/coversync-proxy  local 127.0.0.1 proxy used by the desktop and Android apps
crates/coversync-desktop-core  desktop app settings, server management, and launch logic (separate from the GUI)
crates/coversync-ffi    pairing, the sync engine and the proxy for the Android app, through UniFFI
crates/paste            stands in for the unmaintained `paste` crate (see Develop)
web/                    SvelteKit / Svelte 5 single-page app
apps/desktop-linux/     Linux desktop app (Qt 6, Qt WebEngine) wrapping a server's UI; separate Cargo workspace
apps/android/           Android app (Kotlin, Compose) that syncs the Library to a phone and plays it
tools/ui_smoke.py       headless Firefox (geckodriver) smoke test
tools/player_stall.py   tests the player's buffering spinner during audio stalls in headless Firefox
tools/upload.py         uploads an album folder through the upload API
tools/browser_upload.py timed upload test through the web UI in headless Firefox or Chromium
packaging/arch/         PKGBUILD, systemd user units, and package smoke check (`check.sh`) for pacman packages
packaging/notices/      third-party notices for packaged Rust crates and npm packages
```

## Install on Arch Linux

Each [release](https://github.com/brpjerry/coversync/releases) includes three
pacman packages: `coversync` (the server), `coversync-agent` (which syncs a
copy of a server's Library to another computer; see [Sync agent](#sync-agent)),
and `coversync-desktop` (a window for a server's UI; see
[Desktop app](#desktop-app)).
Install the server and enable it as a user service:

```sh
sudo pacman -U coversync-0.2.3-1-x86_64.pkg.tar.zst
sudo pacman -S --asdeps chromaprint                # optional: fpcalc for Smart suggestions
sudo pacman -S --asdeps ffmpeg                     # optional: converts WAV, AIFF, WavPack, … to FLAC on import, and FLAC to Opus for devices
systemctl --user enable --now coversyncd
coversyncd set-password                            # the password to sign in with
```

The service listens on <http://127.0.0.1:8770/>. Sign in, then select your Inbox
folder under Setup > Inbox (in the sidebar, below the tag filter). To build the
packages from the current commit on Arch Linux, run these commands from the
repository root:

```sh
commit=$(git rev-parse HEAD)
mkdir -p dist
git show "$commit:packaging/arch/PKGBUILD" > dist/PKGBUILD
git archive --prefix=source/ --add-virtual-file="source/.source-revision:$commit" \
  -o dist/source.tar "$commit"
(cd dist && makepkg --cleanbuild --syncdeps)
```

## Build and run

Building requires stable Rust and Node with pnpm. Smart suggestions also use
`fpcalc` (Chromaprint) for audio fingerprinting and a free AcoustID application
key from <https://acoustid.org/new-application>; without them, albums are
matched by barcode, ISRCs, or title and artist.

```sh
(cd web && pnpm install && pnpm build)   # the daemon embeds web/build
cargo build --release -p coversyncd
target/release/coversyncd set-password
target/release/coversyncd --inbox ~/Music
```

Then open <http://127.0.0.1:8770/> and sign in. Run `coversyncd --help` to list
all options:

- `--inbox` seeds the Inbox folder setting on first run; Inbox setup manages it
  afterward.
- `--listen` (default `127.0.0.1:8770`). `coversyncd` only serves plain HTTP, so
  put an HTTPS reverse proxy in front before accessing it from other machines
  (see [Signing in](#signing-in)); otherwise the password and session cookie are
  sent over the network unencrypted.
- `--state-dir` and `--cache-dir`: locations for the local database
  `inbox.sqlite3` (default `$XDG_STATE_HOME/coversync`) and for cover
  thumbnails, MusicBrainz cover images, files made for devices (for those that
  take Opus, about 85 MB per hour of FLACs at 192 kbit/s), and cached
  AcoustID/MusicBrainz lookups in `lookups.sqlite3` (default
  `$XDG_CACHE_HOME/coversync`). The local database stores the Inbox index,
  previously imported Inbox files, and local installation settings: Inbox setup,
  Appearance, Sync setup, the Library folder path, and the AcoustID key (which
  is never sent to the browser). A legacy `library.sqlite3` from before the
  Library had its own database is renamed automatically on first start; rename
  it back before downgrading to an older release. Everything in the cache
  directory is rebuilt automatically if missing.
- Tag edits are written only to Library files (never APE tags; see Import).
  Writes go to a temporary file alongside the target and are renamed into place,
  and all edits are validated before any file is modified.

To serve the UI under a path prefix behind a reverse proxy, build it with that
prefix: `(cd web && BASE_PATH=/coversync pnpm build)`. Use the exact URL form:
ASCII, with non-ASCII characters percent-encoded (`/m%C3%BCsik`, not `/müsik`).
The session cookie is scoped to that prefix so requests to other paths on the
same host don't receive it (note that cookies aren't isolated by port). The
reverse proxy must stream `/api/events` without buffering: Caddy does this by
default, and the endpoint sends `X-Accel-Buffering: no` for nginx.

### Signing in

coversync supports a single user with a password configured directly on the
server; there is no web-based way to set or reset it.

```sh
coversyncd set-password                       # prompts twice, without echo
printf '%s\n' "$PASSWORD" | coversyncd set-password   # or one line on stdin
coversyncd set-password --state-dir /path/to/state    # a service with its own
```

This writes the password's argon2id hash to the local database in the state
directory, so pass the same `--state-dir` used by the service if customized. It
works whether or not the service is running, since the daemon reads the hash on
each login. Running it again resets the password and signs out all active
browser sessions; paired apps keep their tokens.

**Until a password is set, only the login page is accessible.** The UI prompts
you to run `coversyncd set-password`, and the API returns HTTP 401 with code
`no_password`. Upgrading from a release without authentication therefore locks
the UI until you run the command on the server.

- **Browsers** sign in on the login page and receive a `coversync_session`
  cookie (`HttpOnly`, `SameSite=Lax`, and `Secure` when the proxy sends
  `X-Forwarded-Proto: https`). It is scoped to the UI's path prefix and expires
  after 90 days of inactivity or via **Sign out** in the sidebar. Cover art and
  audio streams authenticate with the cookie alone. State-changing API requests
  (except `POST /api/pair`, which authenticates via its pairing code) are
  rejected with 403 `cross_site` when the browser reports a cross-site or
  same-site origin (`Sec-Fetch-Site: cross-site` or `same-site`), such as
  another service on a different port of the same host. Browsers only send
  `Sec-Fetch-Site` over HTTPS or localhost, so always serve coversync over
  HTTPS. Pages on the same origin (such as another app at a sibling path behind
  the same proxy) share origin trust, so host untrusted services on separate
  hostnames.
- **Apps** authenticate with a bearer token (`Authorization: Bearer cst_…`)
  issued during pairing (see [Pairing devices](#pairing-devices)), one per
  device, with a scope of either `manage` (everything a browser can do except
  managing devices) or `sync` (syncing and browsing: `/api/sync/v1/`, `GET
  /api/session`, album covers from `GET /api/albums/{id}/cover`, and the
  device's own `GET /api/devices/{id}/sync/settings`, `/sync/paths`, and
  `/sync/state`; everything else returns 403). `POST
  /api/login/token` exchanges a token for a session cookie (for an app's web
  view); that session inherits the device's scope and does not count as a
  password login.
- **All endpoints under `/api` require authentication**, except `GET /api/hello`
  (server name, `coversyncd` version, and supported API versions for client
  discovery), `GET /api/hello/ca` (the CA certificate for apps), login and
  logout endpoints, and `POST /api/pair`. Static UI assets remain
  unauthenticated since they contain only application code and no user data.
- **Failed logins are rate-limited.** Each client gets 5 attempts, then 1 per
  minute; any client with remaining attempts is always checked, so the correct
  password always succeeds. Globally, 20 failures are allowed, then 1 every 6
  seconds; once the global limit is reached (for example, during a distributed
  attack), each attempt exhausts that client's remaining tries (a valid password
  restores one), restricting each IP to one guess per minute even if sent in
  bursts. At most two passwords are verified concurrently. Behind a reverse
  proxy on the same machine, the client IP is read from `X-Forwarded-For`, which
  is trusted only from loopback; loopback itself gets no special exemption since
  all proxied requests originate from it.
- **Authenticated API responses are never stored by shared caches**: they return
  `Cache-Control: private`, and `no-cache` unless an endpoint sets its own
  policy.

### Uploading albums

Albums can be uploaded into the Inbox through the API in resumable chunks that
survive dropped connections or restarts on either side. Each upload creates a
new folder in the **uploads folder** (`Uploads` inside the Inbox folder by
default, unless another path is configured in Inbox setup). Choose a folder
outside the Inbox when `coversyncd` doesn't have write access to the Inbox (for
example, a read-only synced folder): it is still scanned as part of the Inbox,
and its albums appear there like any other. The first upload creates the uploads
folder automatically if its parent directory exists. Uploads only add new files
and never overwrite existing ones; they require authentication like the rest of
the API.

If you change the uploads folder in Inbox setup, albums in the previous uploads
folder stay on disk but disappear from the Inbox on the next scan. Move them
into the new uploads folder or import them before changing the setting.

1. `POST /api/uploads` with `{"folder": "Album", "files": [{"path":
   "CD1/01 Intro.flac", "size": 12345}, …]}` starts an upload and returns `201`
   with its `id`. Paths must be relative, use `/` separators, and contain no
   `.`, `..`, empty, or hidden segments. Only audio formats supported by
   coversync, images, cue sheets, rip logs, and similar files are accepted
   (`GET /api/uploads` lists allowed extensions), up to 10,000 files. Paths that
   collide on a case-insensitive disk (`a.flac` and `A.flac`) are rejected. The
   upload must fit in available disk space alongside other active uploads, or
   the server returns `507`. If the uploads folder isn't writable by
   `coversyncd`, the server returns `403` with an explanation.
2. `PUT /api/uploads/{id}/files/{index}?offset=N` writes the request body bytes
   into file `index` (0-indexed in the order listed) starting at byte `N`.
   Chunks can be any size (16 MiB recommended), sent in any order and in
   parallel, and retried safely.
3. `GET /api/uploads/{id}` returns each file's `ranges`—the received byte ranges
   as `[start, end)` pairs—so a client can resume by uploading only the missing
   bytes. Interrupted chunks keep whatever bytes were received.
4. `POST /api/uploads/{id}/finish` moves the folder into the uploads folder and
   triggers a scan so the album appears in the Inbox. If the folder name is
   already taken, a numeric suffix is added (`Album (2)`); nothing is ever
   overwritten. If bytes are missing, the server returns `409` naming an
   incomplete file. Completion continues even if the client disconnects, and
   repeating the request (even while it is running) returns the same response
   for 24 hours (or until `coversyncd` restarts). `DELETE /api/uploads/{id}`
   cancels an upload.
5. `GET /api/uploads/albums?path=PATH` (using the `path` returned by finish)
   returns the Inbox album IDs containing files in that folder once indexed:
   `{"albums": [id, …]}`. Standalone subfolders such as `CD1` match too, even
   though the album is grouped under the parent folder.

While in progress, uploads are staged in `.coversync-uploads` inside the uploads
folder, which scans ignore. Chunks are written directly to their target offsets
and finishing is a directory rename, so data is never copied twice. Each
filename is flushed to disk when the upload starts, its contents are flushed
when complete, and finishing flushes any remaining data before the rename.
Progress is saved every few seconds. After a reboot, files that weren't flushed
yet restart from scratch since buffered writes may have been lost, as do files
that are missing or shorter than their recorded progress. Uploads that receive
no chunks for 24 hours are removed, as are in-progress uploads if the uploads
folder setting changes.

**From the browser**, drag and drop album folders or files onto the Inbox, or
click the top bar's Upload button (**Folder…** or **Files…**). Each folder
becomes one upload keeping its name and internal subdirectories; loose files are
grouped into a single upload named `Upload`. Hidden files and unsupported file
types are skipped, with the skipped count shown in the panel. The UI uploads
multiple chunks in parallel (up to 32 requests and 128 MiB over HTTP/2, or 4
requests over HTTP/1.1 to leave room for normal page requests), running queued
uploads back-to-back without pauses. If the connection drops or `coversyncd`
restarts, the UI checks server progress and resumes uploading the remaining
bytes for as long as the page stays open. Once an upload is indexed in the
Inbox, clicking **Show** in the panel opens its album. Because browsers can't
re-read local files after a reload, leaving the page prompts for confirmation
and cancels active uploads on the server if you proceed.

Any reverse proxy in front of `coversyncd` must permit and stream chunk-sized
request bodies. Caddy imposes no body limit and streams by default; nginx
defaults `client_max_body_size` to 1 MB unless increased.

### Pairing devices

Each app or device gets its own token, which can be revoked independently
without affecting other devices, and only the browser ever handles the password.

1. In Sync setup, click **Add device**, enter a name, and choose its permissions
   (**Manage and sync** for the desktop app or a phone, **Sync only** for a
   music player). The dialog displays a code such as `K7QM-4ZTD` and a QR code
   encoding `coversync://pair?server=<url>&code=<code>[&ca=<sha256>]`, where the
   server URL is the current page's address (including its path prefix). Codes
   are single-use, expire after 10 minutes, and are canceled if you close the
   dialog.
2. The device verifies the URL with `GET /api/hello`, then exchanges the code
   for a token via `POST /api/pair` with `{"code", "platform", "app_version",
   "hostname"}` (all fields except `code` are optional). The code can be entered
   in any case, with or without the hyphen. The response includes `device_id`,
   `token`, `name`, `scope`, `server` (name and version), and `library_id`. The
   dialog then displays the paired device with a **Didn't request this? Revoke** button.

- **Replace an existing device** (for example, after reinstalling the app or
  rebuilding a computer) issues a new token for that device entry while keeping
  its ID and associated settings; its previous token and any cookies exchanged
  from it stop working immediately. Removing the device while a pairing code is
  pending cancels the code. Removed device IDs are never reused.
- Sync setup lists all devices along with when and where each was last seen and
  its app version (from pairing or sent in a `Coversync-App-Version` header).
  Devices can be renamed, re-scoped, and revoked; revoked tokens immediately
  receive 401, and scope changes take effect immediately for both the token and
  cookies exchanged from it. Revoked devices stay listed so they can be replaced
  until explicitly removed.
- **Only a password login can add, modify, or revoke devices** or change the
  pairing settings below. App tokens (and cookies exchanged from them) can list
  devices but receive 403 `password_required` for all modifications, so a lost
  phone can't add devices or lock out other devices.
- **Invalid pairing codes are rate-limited** like logins (5 tries per client,
  then 1 per minute, tracked separately from logins). After 10 failed pairing
  attempts overall, all pending codes are canceled. Retrying an already-used
  code (for example, when a device lost the response) doesn't count as a guess.
- **Tokens never travel over the network in plain text.** `/api/pair` accepts
  only requests that reached a local reverse proxy over HTTPS
  (`X-Forwarded-Proto: https`, trusted from loopback only) or came directly from
  the local machine without a proxy. Any request forwarded by a proxy over plain
  HTTP is rejected regardless of client IP, so the proxy must set
  `X-Forwarded-Proto` (Caddy does; coversync checks the last value in case a
  proxy appends its header after a client-supplied one). Do not place a
  TCP-level forwarder on the same machine in front of `coversyncd` (such as
  `socat`, `ssh -R`, or certain container port forwarders): because it adds no
  HTTP headers, LAN clients appear local and would pair over plain HTTP.
  Rejected requests return 403 `https_required` and immediately cancel any code
  in the request—both the JSON `code` field and any code-shaped token in the
  first 4 KiB, regardless of formatting or client attempt count—since it may
  have been exposed in transit. Rejected requests also count against the invalid
  code rate limit. A request over 4 KiB, far longer than any app sends, gets 413
  unread; close the dialog to cancel a code sent in one. Sync setup includes an option to allow plain HTTP on networks
  that are already encrypted (such as Tailscale or WireGuard).
- **CA certificate for apps.** If your server uses a certificate signed by a
  private CA (such as mkcert), set Sync setup's CA certificate path to that CA's
  public certificate (for example, `~/.local/share/mkcert/rootCA.pem`).
  `coversyncd` serves it at `GET /api/hello/ca`, and new pairing QR codes
  include its lowercase hex SHA-256 fingerprint (`ca=`, matching `openssl x509
  -noout -fingerprint -sha256`), for an app that brings its own certificate
  store. The desktop and Android apps don't use it: they trust the CAs installed
  on the device. Files containing a private key (such as
  `rootCA-key.pem`) or anything other than a single PEM certificate are
  rejected. Leave this setting empty for publicly trusted certificates.

### MCP server

`coversyncd` exposes a stateless Streamable HTTP Model Context Protocol (MCP)
server at `/api/mcp` so LLM clients can browse, audit, identify, import, edit,
and organize the library while keeping open browser tabs updated live over
`/api/events`.

1. Pair a device in Sync setup (**Add device → Manage and sync**) to obtain a
   `manage`-scoped bearer token (`cst_…`). `sync`-only tokens are rejected with
   `403`, and revoking the device immediately cuts off MCP access.
2. Point any Streamable HTTP MCP client at `http://127.0.0.1:8770/api/mcp` (or
   your reverse-proxied address such as
   `https://n5pro.internal/coversync/api/mcp`):

```json
{
  "mcpServers": {
    "coversync": {
      "url": "https://n5pro.internal/coversync/api/mcp",
      "headers": {
        "Authorization": "Bearer cst_…"
      }
    }
  }
}
```

- **Proxy buffering**: Fast tool calls return `application/json`, while
  long-running calls (`identify_album`, `batch_update_albums`, `trigger_rescan`
  with `wait: true`) upgrade to `text/event-stream` when the client sends a
  `progressToken`. `/api/mcp` sends `X-Accel-Buffering: no` and
  `Cache-Control: private, no-store`; ensure any reverse proxy streams this path
  unbuffered (Caddy does by default).
- **Tools**:
  - *Discovery & inspection*: `get_status`, `get_setup`, `list_albums`
    (server-side search, tag/attention/incomplete/cover filters, sorting,
    pagination), `list_tag_values` (facet counts), `get_album` (compacted shared
    vs. per-track tags + `version`), `get_album_cover` (MCP image content),
    `get_inbox_coverage`, `preview_folder_structure`.
  - *Identification & art*: `identify_album` (awaits AcoustID/MusicBrainz Smart
    suggestions with progress notifications), `get_musicbrainz_cover` (scaled
    MCP image content).
  - *Import, editing & maintenance*: `plan_import`, `import_album`,
    `undo_import`, `undo_saves` (takes back tag saves and folder moves),
    `update_album_tags` (requires `version`, supports `dry_run`),
    `batch_update_albums` (up to 50 albums, supports `dry_run`),
    `delete_albums` (moves to trash when configured; requires
    `confirm_permanent: true` if no trash folder is set),
    `update_library_setup` and `update_inbox_setup` (partial patches; the
    AcoustID API key is never modified, and only its last four characters are
    shown), `restructure_library` (`dry_run: true` by default), `trigger_rescan`.
- **Resources & prompts**: Read-only resources `coversync://status`,
  `coversync://setup/library`, `coversync://setup/inbox`, and
  `coversync://catalog/tags`; workflow prompts `triage_inbox`, `audit_library`,
  and `organize_collection`.

### Moving the Library

The Library stores its own database inside the Library folder at
`.coversync/library.sqlite3`, containing Library setup's rules, folder
structure, separator, and file index with paths relative to the Library root.
This lets you move the entire Library folder to another path or machine without
the Inbox:

1. Stop `coversyncd`, then copy the Library folder while preserving modification
   times (`rsync -a`) so files don't need to be re-read.
2. On the destination server, select that folder in Library setup. coversync
   detects the existing Library database and loads its rules in place of the
   on-screen defaults when you save.

The database is created on the first import (along with the folder if needed).
Until then, rules are saved in the local database and any existing folder is
indexed in memory so selecting a folder by mistake writes nothing into it. A
folder `coversyncd` can't write to is indexed the same way, and Library setup
notes that imports are disabled. Rules saved while the Library folder is
unavailable (for example, on an unmounted disk) overwrite the Library's stored
rules once it becomes available again.

Stopping `coversyncd` before copying ensures no import or scan is writing to the
database. The database uses a rollback journal rather than a write-ahead log, so
all committed state lives directly inside the folder. Only one `coversyncd`
instance should access a Library folder at a time, and any backup or sync tool
can safely copy `.coversync` along with the music files.

The database also stores a random Library ID and a change counter, both reported
by `/api/status`. The counter increments once for each committed batch of
changes: an import, a tag edit, or a scan that detects added, modified, or
removed files (large scans and imports commit in multiple batches). Written
tracks and removed file records store the new counter value. There is no
endpoint to query changes since a specific counter; devices detect updates from
the sync API's `target`, which includes the counter. If a Library's counter is
ever lower than the highest value this installation previously recorded (for
example, after restoring an older backup), `coversyncd` assigns a new Library ID
so clients start fresh rather than trusting stale state. Moving a Library to
another installation keeps its existing ID. An older `coversyncd` version can
still open a database upgraded by a newer one, and its changes increment the
counter as well.

If a scan can't read a folder or file (for example, wrong permissions, a disk
error, or a link whose target is missing), its tracks keep their IDs, dates
added, and undo links, and devices keep their copies. The scan counts such paths
in `/api/status` (`scan.errors`), and the log names each one. This can't cover a
link to the mount point of a disk that isn't mounted: that is an empty folder
like any other, and a scan removes the tracks that were in it.

An MP3 with an ID3v2 field that `lofty` can't read, because it is too short or
holds a date such as `2010/08/25`, is listed without that field, and the log
names it. Editing other tags keeps the field in the file as it is. Where that
isn't possible (in an unsynchronized tag or a chapter, for example), the edit is
refused and the file stays unchanged. Setting or clearing such a date yourself
replaces it, while a damaged comment stays beside a new one. Autofill leaves such
fields alone.

After an update that reads tags differently, the next scan reads every file
again. If an unchanged file it indexed before can't be read, or a folder holding
such files, every scan reads the whole Inbox or Library again until it can. The
log names the path: repair or remove the file, or restore access to the folder.
New and changed files that can't be read don't cause this.

Library tracks also store a whole-file BLAKE3 digest (`blake3:` followed by 64
hexadecimal characters), paired with the file size and nanosecond modification
time it covers. Imports copy tracks in parallel, preserving filesystem reflinks
where available and otherwise hashing while streaming. Files whose tags are
rewritten are hashed after `lofty` finishes its seek-based writes. Tag edits
immediately invalidate the old digest and queue a rehash after writing. Scans
invalidate stale hashes and queue a separate parallel pass at low CPU and I/O
priority on Linux. That pass doesn't block scans, imports, or tag edits,
discards results from superseded rows or a different Library, and stops during
daemon shutdown. `/api/status` includes a `hashes` object with `running`,
`files_total`, `files_done`, `bytes_hashed`, `errors`, and `skipped` (files or
rows modified during the pass). Switching Libraries stops the previous pass at
its next batch boundary. Publishing a batch of hashes advances the Library's
change counter while leaving album tag-edit versions unchanged. Inbox files are
not hashed. Files with modification times outside the supported nanosecond range
remain indexed without a digest until their timestamp is representable. A
Library indexed only in memory keeps its hashes in memory too; the first import
persists both the index and existing hashes.

For a scratch Library, `cargo run --release -p coversync-core --example
hash_bench -- STATE read` benchmarks plain parallel reads; `hash` mode computes
and stores missing digests. Always use a scratch database and protect live
source files from writes when benchmarking.

### As a systemd user service

The Arch package installs this unit using `/usr/bin/coversyncd`:

```ini
[Unit]
Description=coversync music library daemon
After=network-online.target

[Service]
ExecStart=%h/.local/bin/coversyncd --listen 127.0.0.1:8770
Restart=on-failure
StateDirectory=coversync
CacheDirectory=coversync
# Optional: a folder coversync must never change, such as an Inbox that
# another program syncs. Imports from it can then only copy, and uploads
# need an uploads folder outside it.
#ReadOnlyPaths=/path/to/inbox
ProtectSystem=full
PrivateTmp=yes
NoNewPrivileges=yes

[Install]
WantedBy=default.target
```

## Desktop app

The desktop app (`apps/desktop-linux`) displays a coversync server's UI in a
dedicated Linux window using Qt 6 and Qt WebEngine (Chromium); there are no
Windows or macOS builds. Its settings, server management, and proxies live in
`crates/coversync-desktop-core`, separate from the GUI window, and its offline
fallback page lives in `apps/desktop-linux/ui`. Because the UI is served by the
server, updating the server doesn't require updating the desktop app. All
network traffic from the window goes through a local proxy inside the app on
`127.0.0.1` (`crates/coversync-proxy`):

- Request and response bodies stream in both directions, so cover art, playback
  and seeking, uploads, and server-sent events work just as in a browser.
- The server's path prefix is preserved: `https://n5pro.internal/coversync/` is
  served at `http://127.0.0.1:<port>/coversync/`.
- Each server is assigned a persistent port across runs, giving it an isolated
  browser origin for cached pages, covers, and UI settings (sort order, sidebar
  state). Ports are retained for the saved server and the 8 other most recently
  used servers; an evicted server loses its cookies too, and its port is never
  reassigned to another server. Rejected addresses also retain no cookies.
  Retained server origins keep their cookies regardless of path prefix, and one
  server's pages cannot send requests through another server's proxy.
- The proxy stores each server's cookies separately and sends them just like a
  browser, so logins work normally and cookies never leak between servers.
  Persistent cookies (such as logins) are saved in `cookies.json` in the app's
  config directory with user-only permissions.
- Only the app's own window can access the proxy. The window authenticates to
  the proxy using a per-launch secret exchanged for a cookie, and requests
  without that cookie are rejected.
- HTTPS servers are validated against the system certificate store, so a LAN
  server using a private CA (such as mkcert) works once that CA is installed in
  the system store.

When no server is configured, the server is unreachable, or the web renderer
process crashes, the window displays a bundled fallback page allowing you to
retry or switch servers. A new server URL entered there is validated before
being saved: its unauthenticated `/api/hello` endpoint must identify it as
coversync. Outdated servers without `/api/hello`, HTTP errors, redirects outside
the server's address, and servers behind external authentication (such as HTTP
Basic Auth on a reverse proxy returning 401) fail this check. Passing `--server`
or `COVERSYNC_SERVER` bypasses the check, whether starting a new instance or
targeting a running one. The saved server address and port assignments are
stored in `config.json` in the app's config directory
(`~/.config/io.github.brpjerry.coversync/`). `--server URL` or
`COVERSYNC_SERVER=URL` selects a server for a single run without saving it. Only
one instance runs at a time: launching the app again focuses the existing window
and switches to the server given by `--server` or `COVERSYNC_SERVER` if set (a
server that is already open isn't reloaded). Links that open a new window, such
as MusicBrainz links, open in your default browser. A lockfile in the config
directory prevents a second process from modifying settings even when the
single-instance handoff (over a socket in `$XDG_RUNTIME_DIR`) isn't available;
on filesystems that don't support locking, the app logs a warning and continues
without a lock.

On Arch Linux, install the `coversync-desktop` package from a
[release](https://github.com/brpjerry/coversync/releases):

```sh
sudo pacman -U coversync-desktop-0.2.3-1-x86_64.pkg.tar.zst
```

To build and run it yourself, you need Qt 6 with Qt WebEngine, a C++ compiler,
and Rust. It targets Qt 6.9's API and has been built and tested on Qt 6.12 with
Qt WebEngine 6.11:

```sh
sudo pacman -S --needed base-devel qt6-base qt6-declarative qt6-webengine
cd apps/desktop-linux
cargo run                    # or cargo run -- --server https://n5pro.internal/coversync/
cargo build --release        # builds target/release/coversync-desktop
```

The window is implemented in C++ and QML (`cpp/`, `src/*.qml`) and the rest
in Rust; `build.rs` locates Qt via `qmake` and builds both. It runs natively on
Wayland. Single-instance launches forward their arguments to the running process
over a socket and exit. The fallback page is served from `coversync://app/` and
communicates with the app through an isolated script world invisible to server
pages, with origin verification on every command. Debug builds forward web page
console output to stdout.

Desktop integration—light/dark theme preference and the file chooser behind
"Choose image"—uses `xdg-desktop-portal`, matching GTK apps and browsers. The
app forces Qt's `xdgdesktopportal` platform theme regardless of
`QT_QPA_PLATFORMTHEME` so widget-oriented themes (such as `qt6ct`) don't inject
their own palette into web pages instead of respecting the desktop preference.

The app can be paired with a server to give this computer a dedicated device
entry and token instead of signing in with a password in the window. The device
can later be removed in the server's Sync setup without changing the password.

- **By code:** after the server address is verified, the fallback page prompts
  for a code from the server's **Add device** dialog (or lets you sign in with
  the password instead, like in a browser).
- **By link:** **Add device** also provides a
  `coversync://pair?server=…&code=…` link. Opening it launches or focuses the
  app, displays the server name, and asks for confirmation before pairing.
  Because links can originate anywhere, nothing is sent before you confirm. The
  `ca=` parameter is ignored since the app trusts the system certificate store.
  Pages inside the app window cannot trigger `coversync://` or other external
  app links.
- **The token** is stored in the desktop keychain (Secret Service: GNOME
  Keyring, KeePassXC, KWallet) keyed by server URL and attached to every request
  to that server. It is never written to `config.json`, `cookies.json`, or logs.
  If no keychain is available, the app won't pair and displays an error before
  consuming the code.
- **Pairing again** after a reinstall or with a new keychain: generate the code
  using **Replace an existing device** so the computer keeps its existing entry.
- **If removed on the server**, the app returns to its fallback page explaining
  what happened, with options to pair again or sign in with the password.
- **Forget this server** on the fallback page deletes the server's keychain
  token, cookies, and port assignment.

The package installs a desktop entry, which has the desktop route pairing links
to the app. For a local build, install it yourself, with `coversync-desktop` on
your `PATH`:

```sh
install -Dm644 apps/desktop-linux/io.github.brpjerry.coversync.desktop \
  ~/.local/share/applications/io.github.brpjerry.coversync.desktop
xdg-mime default io.github.brpjerry.coversync.desktop x-scheme-handler/coversync
```

Because the UI is served by the server, it queries the desktop app for supported
features. The proxy adds a `Coversync-App` header to `/api/hello`; when present,
the UI calls `POST /__coversync-app/v1/capabilities` once on its own origin to
retrieve the capability list, showing app-dependent UI only when advertised so
older apps remain compatible with newer UIs and vice versa. The proxy handles
this path directly and never forwards it (`crates/coversync-proxy/src/app.rs`;
commands are in `crates/coversync-desktop-core/src/bridge.rs`), and `coversyncd`
serves nothing at that route. Only a page from the server's own UI can call it:
requests require the proxy cookie, `Sec-Fetch-Site: same-origin`, the proxy's
`Origin`, and a JSON body, blocking external pages, cross-origin or sandboxed
frames, and pages from another server in the same window. All exposed commands
are safe for page scripts: none accept file paths, expose credentials, or change
the active server. In a normal browser, `Coversync-App` is absent and the UI
never makes this request.

While the window is in the background, the app shows desktop notifications for
completed scans, imports, and suggestion lookups. The UI sends them via the
standard Web `Notification` API only when the app advertises `notify`; the app
grants permission automatically and forwards them to the desktop notification
service (`org.freedesktop.Notifications`) or the portal in a sandbox. Clicking a
notification raises the window where the desktop allows it.

The app includes a local settings view for settings stored on this computer
rather than on the server: **This app**, under Setup in the sidebar or via
`Ctrl+,`. It opens in an overlay view above the server page so the page
underneath remains intact and playback continues. The server UI opens it with
the `open-settings` command, offered only when `settings` is advertised.
Currently it configures sync:

- **Sync this device** toggles the [sync agent](#sync-agent) on and off
  (enabling and starting, or disabling and stopping, its systemd user unit) for
  the currently displayed server. It requires the `coversync-agent` package, a
  paired device, and a selected folder. The agent's status line appears beneath
  the switch.
- **Folder** sets where the local copy of the Library is stored, chosen with the
  desktop folder chooser. It is saved to the agent's local config on this
  computer and never sent to the server.
- What the computer syncs and its automatic sync schedule are configured under
  the device's settings in the server's Sync setup.
- If the app is launched with a custom `XDG_CONFIG_HOME`, sync settings are
  disabled with a notice because the agent reads the default config directory.

While sync is enabled, tracks that exist locally are played directly from the
local copy: the app's proxy serves audio requests from the sync folder without
requesting them from the server. The list of synced tracks is refreshed every 5
minutes from the server's inventory for this device; a local file is served only
if it exists inside the sync folder with the exact byte size recorded by the
server, falling back to streaming otherwise
(`crates/coversync-desktop-core/src/local.rs`). Local files are matched by path
and size (as the sync engine does) without re-hashing on playback, so a file
modified locally without changing its size plays as modified until **Check
files** in Sync setup catches it. Fetching the device inventory requires pairing
the app with the server rather than signing in with a password. Disabling sync
(from the settings page or a terminal) stops local playback within 10 seconds.

Qt WebEngine does not provide momentum for two-finger scrolling on Linux, so the
app implements scroll momentum directly (`cpp/momentum.h` documents the
environment variables for tuning it; set `COVERSYNC_MOMENTUM=0` to disable it).

Qt WebEngine does not report the display's refresh rate to Chromium
(QTBUG-123640), so stock Qt packages cap rendering at 60 FPS regardless of the
monitor. `patches/qt6-webengine-use-the-screens-refresh-rate.patch` forwards the
real refresh rate; it applies to Qt WebEngine 6.11.3 (for example, in
`prepare()` of Arch's `qt6-webengine` PKGBUILD). On a 120 Hz laptop, two-finger
drags across the album grid ran at 55 FPS on Arch's stock package and 111 FPS
with the patch. Without the patch, `COVERSYNC_FRAME_RATE=unlimited` removes
Chromium's cap so scrolling matches the display, but it is for testing only:
view transitions (such as opening an album) then fail to complete and stop page
repaints.

The desktop app uses its own Cargo workspace and lockfile, separate from the
root repository, so building and testing the rest of the project doesn't require
Qt. Set `RUST_LOG=coversync_proxy=debug` to log every request forwarded by the
proxy (warnings are always logged). The fallback page has no build step.

## Sync agent

`coversync run` keeps a folder on a desktop or laptop synced with a server's
Library in the background with no app open. It runs the shared client sync
engine (`crates/coversync-replica`); the CLI lives in `crates/coversync-cli`,
and the `coversync-agent` package bundles it with a systemd user unit:

```sh
sudo pacman -U coversync-agent-0.2.3-1-x86_64.pkg.tar.zst
coversync setup --server https://n5pro.internal/coversync --root ~/Music/Library
systemctl --user enable --now coversync-agent
systemctl --user status coversync-agent    # what it's doing, in a line
```

If you use the [desktop app](#desktop-app), you can replace the last three
commands with its settings page: pick the folder there and enable **Sync this
device**.

- **Pairing.** A computer already paired in the desktop app needs no extra
  setup: the agent reuses the app's keychain token so the computer appears as a
  single device in Sync setup. Without the desktop app, `coversync pair <server>
  <code>` pairs using a code from **Add device** and stores the token in the
  keychain—or, with `--token-file`, in a user-only file on machines without a
  keychain. If the desktop app is open, pair inside its window instead: because
  they share the keychain token, `coversync pair` waits until the app closes.
  Token files are tied to a single server: running `coversync setup --server`
  for a different server stops using the old token file, and `coversync run
  --server` refuses to send it to another server.
- **Local configuration** stores the server URL, sync folder path, and optional
  token file path in `~/.config/io.github.brpjerry.coversync/sync.json`, which
  `coversync setup` reads and updates. The folder path is never sent to the
  server. All other sync options live in the device's settings in the server's
  Sync setup.
- **When it syncs.** The agent holds the server's event stream open and syncs
  once the Library has been idle for the device's quiet period, immediately on
  **Sync now**, on startup, and on system wake. It also polls the server hourly
  in case the event stream dropped silently, and whenever network connectivity
  returns or changes.
- **Sync conditions** configured in Sync setup apply to automatic syncs:
  unmetered networks only (detected via NetworkManager) and charging only
  (detected via UPower, i.e., not on battery). An active automatic sync stops if
  these conditions stop being met—due to network, power, or settings changes—and
  resumes once they are met again. **Sync now** always runs immediately
  regardless of conditions. Machines without NetworkManager or UPower are
  treated as unmetered and on AC power. While waiting for those services to
  respond, dependent syncs wait up to 10 seconds; any service that doesn't
  respond in time is treated as absent and rechecked every minute.
- **Server and network outages** are retried automatically. Failed syncs retry
  after 30 seconds with doubling intervals up to 10 minutes (or 5 minutes up to
  1 hour for local folder errors).
- **The sync folder must already exist.** If the folder doesn't exist (for
  example, on an unmounted drive), the agent waits for it to appear rather than
  creating it. If a previously synced
  folder is missing coversync's marker (`.coversync-replica/`), the agent treats
  it as an empty mount point rather than downloading a duplicate copy; only
  **Sync now** will populate it.
- **A rejected token** (when the device is revoked or removed) causes the agent
  to exit with status 3, preventing systemd from restarting it; re-pair and then
  start the unit again. Exit status 2 means sync hasn't been configured yet.

## Android app

`apps/android` keeps a copy of a server's Library in a folder on an Android
phone (Android 11 or later), where any music app can play it, and shows and
plays the Library with or without the server. **Manage library** opens the
server's web UI.

- **Pairing.** In Sync setup on the server, choose **Add device** with **Manage
  and sync**, then scan the QR code with the phone's camera or the app's
  scanner, or type in the address and code. The token is stored encrypted with
  a key from the Android Keystore. If the server's certificate comes from a
  private CA (such as mkcert), install that CA on the phone first: Settings >
  Security > Install a certificate > CA certificate (the wording varies).
- **Library.** The app opens on the albums, with the web UI's search and the
  sorts and filters picked in Appearance. Pinch the albums for 2 to 4 columns,
  or more on a wider screen. The app shows its own copy of the catalog and small
  covers, about 70 kB an album, so all of this works offline; a line under the
  filters then says when the copy was last updated. With the server in reach,
  changes to the music show within seconds, and changes in Appearance when you
  return to the app. On a metered network, the app only downloads the covers you
  look at. A cloud on a cover means the album isn't on this phone, a ring that
  part of it is.
- **Menu.** The button beside the search field, or a swipe to the right over the
  albums, opens the menu: the server and whether it's in reach, **Manage
  library**, **Sync**, and **Settings** with the folder, auto sync, and the
  server.
- **Playback.** An album's page plays the album, or puts it or a track in the
  queue. Synced tracks play from their files, so they work offline. The rest is
  streamed, which takes a phone paired with **Manage and sync**. The queue is
  kept when the app or the phone is closed: Play on a headset or in Android's
  media controls goes on from there. Tracks that can't be played are skipped.
  Android Auto and casting aren't supported.
- **Files.** To sync, the app needs **All files access**, which it asks for,
  because the sync engine writes to the folder directly rather than through
  Android's slower file APIs. The folder is `Music/Coversync` unless you choose
  another, which can be on an SD card. Syncing replaces a file that has the path
  and name of one in the Library. Other files in the folder are left alone and
  listed in Sync setup.
- **Syncing** that starts with the app open continues with the screen off or
  another app open. A notification has its progress and a Stop button; Android
  asks whether to allow it the first time you choose **Sync now**. Stop lasts
  until the next automatic sync. Android allows this for 6 hours a day; opening
  the app resets the limit, and the next sync picks up where the last one
  stopped. The button at the top right opens the **Sync** page: how far a running
  sync is, its speed (the average of the last 20 seconds) and the files it's
  copying, or else what's waiting and why. It also shows what the last sync
  copied, what it couldn't, and how much room is left.
- **Auto sync** follows the phone's settings in Sync setup: on or off, the quiet
  period, and whether it needs an unmetered network or charging. With the app
  open, a change arrives once the quiet period is over, and **Sync now** in
  Sync setup works at once. With the app closed, it checks every 15 minutes, the
  shortest interval Android allows, for up to 10 minutes at a time. Android
  delays the checks of apps that are rarely opened, unless you choose **Allow in
  the background**. If the folder was emptied, only **Sync now** downloads the
  Library again. If it's on an SD card that was taken out, syncing goes on once
  the card is back.
- **Manage library** opens the server's web UI in the app, already signed in,
  for importing, tagging and setup. As in the desktop app, it comes through a
  proxy on the phone (`crates/coversync-proxy`), which only the app can use.
  You can upload one or more files at once, but not a folder, which Android's
  WebView can't choose. A phone added with **Sync only** doesn't have it.

Building it takes 64-bit x86 Linux, a JDK, the Android SDK with its NDK (r28 or
later), and Rust's Android targets:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cd apps/android
./bootstrap-wrapper.sh           # downloads Gradle's wrapper and checks it
./gradlew :app:installDebug :app:testDebugUnitTest
```

Gradle runs `build-rust.sh`, which builds `crates/coversync-ffi` and generates
its Kotlin bindings. The debug app has its own ID, name, and folder
(`Music/Coversync debug`), so it can be installed alongside a release. A release
build is signed when `keystore.properties` (`storeFile`, `storePassword`,
`keyAlias`, `keyPassword`) or the matching `RELEASE_*` environment variables
provide a key.

## Develop

```sh
(cd web && pnpm dev)        # Vite on :5173, proxying /api to 127.0.0.1:8770
cargo test --workspace && cargo clippy --workspace --all-targets
(cd web && pnpm check && pnpm test)
COVERSYNC_PASSWORD=… tools/ui_smoke.py http://127.0.0.1:8770/ shots/   # read-only tour of the UI
COVERSYNC_PASSWORD=… tools/player_stall.py http://127.0.0.1:8770/       # the player's spinner through stalls
COVERSYNC_PASSWORD=… tools/upload.py http://127.0.0.1:8770/ ~/Music/Album   # upload a folder
COVERSYNC_PASSWORD=… tools/browser_upload.py http://127.0.0.1:8770/ ~/Music/Album   # the same through the UI, timed
```

Set a password on a scratch daemon with
`coversyncd set-password --state-dir <scratch state dir>`. The smoke test signs
in using `COVERSYNC_PASSWORD` (or `--password`); `--auth` tests the login page
itself. Its other modes (`--save`, `--devices`, `--import`, `--suggest`, etc.,
listed at the top of the script) modify settings, pair devices, or import
albums—run them only against a daemon using a scratch `--state-dir` and Library
folder.

On every pull request, push to `main`, and manual `workflow_dispatch`, CI
(`.github/workflows/ci.yml`) verifies that `[workspace.package].version` in
`Cargo.toml`, `version` in `apps/desktop-linux/Cargo.toml`, and `pkgver` in
`packaging/arch/PKGBUILD` match, runs `pnpm lint`,
`pnpm check`, the UI tests (`pnpm test`), rustfmt, Clippy with warnings as
errors (with and without `server`), workspace tests (with `cargo-nextest`) and
cross-platform client builds. Everywhere but on pull requests, where it would
take longer than all the rest, it also builds and verifies the Arch packages
(`packaging/arch/check.sh`) via `brpjerry/workflows`.

Changes to the desktop app or its proxy also run
`.github/workflows/desktop.yml`, which runs rustfmt, Clippy, and the app's tests
against Qt in an Arch Linux container.

Changes to the Android app or the crates it uses also run
`.github/workflows/android.yml`, which builds the debug APK and runs the app's
unit tests and lint, and on `main` also builds an unsigned release APK.

`lofty` needs the crate `paste`, which is no longer maintained
(RUSTSEC-2024-0436), so `[patch.crates-io]` in the root `Cargo.toml` puts
`crates/paste` in its place: one line that passes the macro on to `pastey`, its
maintained successor. Once a `lofty` release no longer lists `paste` among its
dependencies, update `lofty` and remove `crates/paste` and the patch. Cargo warns
that the patch "was not used in the crate graph" if it stays behind.

### Release

1. Set `[workspace.package].version` in the root `Cargo.toml`, `version` in
   `apps/desktop-linux/Cargo.toml` (outside the workspace; the Linux app reports
   it when it pairs) and `pkgver` in `packaging/arch/PKGBUILD` to the new
   version, with `pkgrel=1`. Run
   `cargo metadata --format-version 1 > /dev/null` from the repository root and
   from `apps/desktop-linux/` to refresh both lockfiles. Commit the changes and
   merge them to `main`.
2. Tag that commit on `main` and push the tag:
   `git tag v0.2.3 && git push origin v0.2.3` (or trigger `.github/workflows/release.yml`
   via `workflow_dispatch` with a `tag` input). For an Arch packaging rebuild
   without a new upstream version, push a `vX.Y.Z-N` tag (for example
   `v0.2.3-2`), which overrides `pkgrel` and does not mark the release as latest.

The Release workflow (`brpjerry/workflows`) checks that the tag matches the
version, skips redundant test/client jobs and `makepkg` `check()` on minor,
patch, and Arch rebuild releases once prior commit/PR CI is green (unless
`run-ci` is enabled on manual dispatch), builds the Arch packages, and
publishes a GitHub release with the packages and their SHA-256 checksums.

## License

Copyright (C) 2026 Jerry Shen

coversync is free software: you can redistribute it and/or modify it under the
terms of the GNU Affero General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option) any
later version.

coversync is distributed in the hope that it will be useful, but WITHOUT ANY
WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A
PARTICULAR PURPOSE. See the GNU Affero General Public License in
[LICENSE](LICENSE) for more details.
