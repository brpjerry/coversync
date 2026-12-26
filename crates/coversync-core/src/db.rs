//! SQLite index of tracks and cover metadata, in two databases.
//!
//! The local one, in coversyncd's state directory, holds the Inbox: its
//! index, the files hidden from it, its setup, plus cover data and the
//! settings that belong to this installation. The Library's own one lives in
//! the Library folder (see [`LIBRARY_DB`]) and travels with it: the Library's
//! rules and its index, with paths relative to the folder. It is attached to
//! the same connection as `lib`, and temporary views give both collections'
//! tracks the same shape.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, ToSql, params, params_from_iter};

use crate::appearance::AppearanceSetup;
use crate::autofill::{self, Autofill, TrackInfo};
#[cfg(feature = "server")]
use crate::cover::Cover;
use crate::hashes::{FileHash, HashJob};
use crate::inbox::{HiddenStats, InboxSetup};
use crate::model::{
    Album, AlbumDetail, Attention, ChangedTrack, Collection, InboxVersion, IndexVersions,
    KindCoverage, LibraryChanges, LibraryVersion, RemovedTrack, Save, TagCoverage, Track,
};
use crate::rules::{self, LibrarySetup};
use crate::split::Splitter;
use crate::sync::{Catalog, CatalogTrack, Content, SyncSetup};
use crate::tags::TrackTags;
use crate::{Error, Result};

/// The local database's tables, the Inbox's tracks among them.
fn local_schema() -> String {
    format!(
        r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
{}
CREATE INDEX IF NOT EXISTS tracks_album ON tracks (album_id);
-- Inbox files already copied into the Library; kept by path so rescans keep them hidden.
-- `copy`: the file's copy in the Library (absolute; null from before v9), which
-- undoing its import deletes.
CREATE TABLE IF NOT EXISTS hidden (
    path      TEXT PRIMARY KEY,
    hidden_at INTEGER NOT NULL,
    copy      TEXT
);
-- Inbox files a Move import put in the trash folder, at `path` there; undoing
-- it takes them back to `original`, of the Inbox album `album_id` found in the
-- folder `root`. `copy`: as in `hidden`.
CREATE TABLE IF NOT EXISTS trashed (
    path     TEXT PRIMARY KEY,
    original TEXT NOT NULL,
    root     TEXT NOT NULL,
    album_id TEXT NOT NULL,
    copy     TEXT
);
CREATE INDEX IF NOT EXISTS trashed_copy ON trashed (copy);
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS covers (
    album_id  TEXT PRIMARY KEY,
    source    TEXT,
    color     TEXT,
    signature TEXT NOT NULL,
    version   TEXT
);
-- The highest change counter this installation has seen for each Library
-- database it attached, so that one restored from an older copy is noticed.
CREATE TABLE IF NOT EXISTS seen_libraries (
    id         TEXT PRIMARY KEY,
    generation INTEGER NOT NULL
);
"#,
        inbox_tracks_table("tracks")
    )
}

/// The Inbox's tracks table, made as `name`: `tracks`, or the copy
/// [`migrate`] rebuilds an older one in. A removed track's id is never
/// given to another file (AUTOINCREMENT): clients keep track ids, and one
/// given out again would point them at the wrong file.
fn inbox_tracks_table(name: &str) -> String {
    format!(
        r#"CREATE TABLE IF NOT EXISTS {name} (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    path         TEXT NOT NULL UNIQUE,
    root         TEXT NOT NULL,
    mtime        INTEGER NOT NULL,
    size         INTEGER NOT NULL,
    album_id     TEXT NOT NULL,
    album_dir    TEXT NOT NULL,
    title        TEXT NOT NULL,
    artist       TEXT NOT NULL,
    album        TEXT NOT NULL,
    album_artist TEXT,
    track_no     INTEGER,
    track_total  INTEGER,
    disc_no      INTEGER,
    disc_total   INTEGER,
    year         INTEGER,
    genre        TEXT,
    duration_ms  INTEGER NOT NULL,
    sample_rate  INTEGER,
    bit_depth    INTEGER,
    channels     INTEGER,
    bitrate      INTEGER,
    format       TEXT NOT NULL,
    tag_keys     TEXT NOT NULL DEFAULT '',
    collection   TEXT NOT NULL DEFAULT 'inbox',
    tag_values   TEXT NOT NULL DEFAULT '{{}}',
    -- The Inbox's change counter when the row was last written (see GENERATION).
    generation   INTEGER NOT NULL DEFAULT 0,
    -- Modification time in nanoseconds; -1 when unknown.
    mtime_ns     INTEGER NOT NULL DEFAULT -1
);"#
    )
}

/// The local database's file name, in the state directory.
pub const LOCAL_DB: &str = "inbox.sqlite3";

/// What the local database was called before the Library got its own.
const LEGACY_DB: &str = "library.sqlite3";

/// The Library's own database, relative to the Library folder.
pub const LIBRARY_DB: &str = ".coversync/library.sqlite3";

/// Track columns both databases store the same way. The Library's leaves
/// out `root` and `collection`, and its `path` and `album_dir` are relative
/// to the Library folder.
const DATA_COLUMNS: &[&str] = &[
    "mtime",
    "size",
    "album_id",
    "title",
    "artist",
    "album",
    "album_artist",
    "track_no",
    "track_total",
    "disc_no",
    "disc_total",
    "year",
    "genre",
    "duration_ms",
    "sample_rate",
    "bit_depth",
    "channels",
    "bitrate",
    "format",
    "tag_keys",
    "tag_values",
    "generation",
    "mtime_ns",
];

/// Change counters, under these keys in each database's settings: the
/// Library database's counts changes to the Library's tracks, and the local
/// database's those to the Inbox's (and to which Inbox files are hidden). A
/// counter only goes up. Each transaction that writes raises it by one, and
/// the rows it writes (and, in the Library, the removals it records) take
/// the new value as their `generation`, so in the Library "what changed
/// since N" is the rows above N. The Inbox keeps no removals, and hiding
/// files writes no track rows.
const GENERATION: &str = "generation";
const INBOX_GENERATION: &str = "inbox_generation";

/// Inbox changes an older coversyncd made that leave no stamped track behind
/// (deleted tracks, files hidden or shown again): triggers set it to one
/// above the Inbox's counter, which catches up with it when the local
/// database next opens. This build's own such writes raise the counter to
/// the same value themselves.
const INBOX_PENDING: &str = "inbox_pending_generation";

/// The Library database's own id: a random UUID created with its counter.
/// A different id is a different Library, whose counter means nothing to a
/// client that knew another. Separate from the track id prefix (see
/// [`ID_SPAN`]), which only has to tell Libraries apart within one
/// installation and is too short to be unique everywhere.
const LIBRARY_ID: &str = "library_id";

/// The value a write takes under `key`: one above its counter, in the
/// settings of the database the trigger using it belongs to.
fn next_generation_sql(key: &str) -> String {
    format!("COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = '{key}'), 0) + 1")
}

/// Triggers for writes to `schema`'s tracks that leave the generation as it
/// was, as an older coversyncd's do (it doesn't know the column): they set
/// it to one above the counter under `key`, the value this build's own
/// writes take, so those writes are counted too. The counter itself catches
/// up when this build next opens the local database or attaches the
/// Library's. A row already above the counter is left alone.
fn stamp_triggers(schema: &str, key: &str) -> String {
    let next = next_generation_sql(key);
    format!(
        "CREATE TRIGGER IF NOT EXISTS {schema}.tracks_stamp_insert AFTER INSERT ON tracks
            WHEN NEW.generation = 0
            BEGIN UPDATE tracks SET generation = {next} WHERE id = NEW.id; END;
         CREATE TRIGGER IF NOT EXISTS {schema}.tracks_stamp_update AFTER UPDATE ON tracks
            WHEN NEW.generation = OLD.generation AND NEW.generation < {next}
            BEGIN UPDATE tracks SET generation = {next} WHERE id = NEW.id; END;"
    )
}

/// What the Library database's change counter needs beyond the `generation`
/// column: indexes for asking what changed since a generation, a record of
/// every track removed (its row id and its path relative to the folder, as
/// the tracks have them), and triggers that keep both up to date whatever
/// writes or deletes a track. A file back at a removed path is a new track,
/// under a new id (no id is given out twice: see [`library_tracks_table`]);
/// its removal stays recorded, so a client applying the changes in order
/// (see [`LibraryChanges`]) sees the old track go before the new one arrives.
fn counter_schema(schema: &str) -> String {
    let next = next_generation_sql(GENERATION);
    let stamps = stamp_triggers(schema, GENERATION);
    format!(
        "CREATE INDEX IF NOT EXISTS {schema}.tracks_generation ON tracks (generation);
         CREATE TABLE IF NOT EXISTS {schema}.removed (
             track_id   INTEGER NOT NULL,
             path       TEXT NOT NULL,
             album_id   TEXT NOT NULL,
             generation INTEGER NOT NULL,
             -- Unix seconds.
             removed_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS {schema}.removed_generation ON removed (generation);
         {stamps}
         CREATE TRIGGER IF NOT EXISTS {schema}.tracks_removed AFTER DELETE ON tracks
            BEGIN INSERT INTO removed (track_id, path, album_id, generation, removed_at)
                VALUES (OLD.id, OLD.path, OLD.album_id, {next},
                    CAST(strftime('%s', 'now') AS INTEGER));
            END;"
    )
}

/// Triggers that keep an older coversyncd's Inbox changes that leave no
/// stamped track behind counted (see [`INBOX_PENDING`]).
fn inbox_pending_triggers() -> String {
    let next = next_generation_sql(INBOX_GENERATION);
    let set = format!("UPDATE settings SET value = {next} WHERE key = '{INBOX_PENDING}'");
    format!(
        "CREATE TRIGGER IF NOT EXISTS main.tracks_pending_delete AFTER DELETE ON tracks
            BEGIN {set}; END;
         CREATE TRIGGER IF NOT EXISTS main.hidden_pending_insert AFTER INSERT ON hidden
            BEGIN {set}; END;
         CREATE TRIGGER IF NOT EXISTS main.hidden_pending_delete AFTER DELETE ON hidden
            BEGIN {set}; END;"
    )
}

/// Raise the Inbox's counter past an older coversyncd's changes: tracks it
/// wrote (stamped one above the counter) and those it left pending.
fn settle_inbox_generation(conn: &Connection) -> Result<()> {
    let highest: i64 = conn.query_row(
        "SELECT COALESCE(MAX(generation), 0) FROM main.tracks",
        [],
        |r| r.get(0),
    )?;
    let current = generation(conn, "main", INBOX_GENERATION)?;
    let settled = highest.max(generation(conn, "main", INBOX_PENDING)?);
    if settled > current {
        put_setting(conn, "main", INBOX_GENERATION, &settled)?;
    }
    Ok(())
}

/// A random (version 4) UUID, from SQLite's generator, which the operating
/// system seeds.
fn new_library_id(conn: &Connection) -> rusqlite::Result<String> {
    let mut b: Vec<u8> = conn.query_row("SELECT randomblob(16)", [], |r| r.get(0))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// `schema`'s change counter under `key`.
fn generation(conn: &Connection, schema: &str, key: &str) -> Result<i64> {
    Ok(get_setting(conn, schema, key)?.unwrap_or(0))
}

/// Raise `schema`'s counter under `key` by one, for a transaction that has
/// written with the value one above it.
fn bump(conn: &Connection, schema: &str, key: &str) -> Result<()> {
    let next = generation(conn, schema, key)? + 1;
    put_setting(conn, schema, key, &next)
}

/// Raise the Library database's counter to the highest generation it holds:
/// rows an older coversyncd wrote are one above it (see [`stamp_triggers`]).
fn settle_generation(conn: &Connection, schema: &str) -> Result<()> {
    let highest: Option<i64> = conn.query_row(
        &format!(
            "SELECT MAX(g) FROM (SELECT MAX(generation) AS g FROM {schema}.tracks
                UNION ALL SELECT MAX(generation) FROM {schema}.removed)"
        ),
        [],
        |r| r.get(0),
    )?;
    if let Some(highest) = highest
        && highest > generation(conn, schema, GENERATION)?
    {
        put_setting(conn, schema, GENERATION, &highest)?;
    }
    Ok(())
}

/// The Library database's tables, in the database attached as `schema`.
/// It keeps a rollback journal rather than a write-ahead log, so a copy of
/// the folder taken while coversyncd is stopped holds every change.
fn library_schema(schema: &str) -> String {
    format!(
        r#"
PRAGMA {schema}.journal_mode = DELETE;
{}
CREATE INDEX IF NOT EXISTS {schema}.tracks_album ON tracks (album_id);
CREATE TABLE IF NOT EXISTS {schema}.settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#,
        library_tracks_table(schema, "tracks")
    )
}

/// The Library's tracks table, made as `name` in the database attached as
/// `schema`: `tracks`, or the copy [`migrate_library`] rebuilds an older one
/// in. A removed track's id is never given to another file (AUTOINCREMENT):
/// clients keep track ids, and one given out again would point them at the
/// wrong file.
fn library_tracks_table(schema: &str, name: &str) -> String {
    format!(
        r#"CREATE TABLE IF NOT EXISTS {schema}.{name} (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    path         TEXT NOT NULL UNIQUE,
    mtime        INTEGER NOT NULL,
    size         INTEGER NOT NULL,
    album_id     TEXT NOT NULL,
    album_dir    TEXT NOT NULL,
    title        TEXT NOT NULL,
    artist       TEXT NOT NULL,
    album        TEXT NOT NULL,
    album_artist TEXT,
    track_no     INTEGER,
    track_total  INTEGER,
    disc_no      INTEGER,
    disc_total   INTEGER,
    year         INTEGER,
    genre        TEXT,
    duration_ms  INTEGER NOT NULL,
    sample_rate  INTEGER,
    bit_depth    INTEGER,
    channels     INTEGER,
    bitrate      INTEGER,
    format       TEXT NOT NULL,
    tag_keys     TEXT NOT NULL DEFAULT '',
    tag_values   TEXT NOT NULL DEFAULT '{{}}',
    -- When the file joined the Library (Unix seconds): the import that
    -- wrote it, or for a file found there by a scan, its modification time.
    added_at     INTEGER NOT NULL DEFAULT 0,
    -- The change counter when the row was last written (see GENERATION).
    generation   INTEGER NOT NULL DEFAULT 0,
    -- Modification time in nanoseconds; -1 when unknown.
    mtime_ns     INTEGER NOT NULL DEFAULT -1,
    -- The file's digest, and the size and modification time it was taken at.
    hash         TEXT,
    hash_size    INTEGER,
    hash_mtime_ns INTEGER,
    -- The generation of the row's last content write, once publishing its
    -- digest has raised `generation` past it; NULL until then.
    content_generation INTEGER
);"#
    )
}

/// Library track ids are public as -(prefix * 2^32 + row id), with a prefix
/// chosen at random per Library (below 2^20, so ids stay exact in
/// JavaScript). An id from another Library then names no track here rather
/// than a different one, and never clashes with an Inbox id.
const ID_SPAN: i64 = 1 << 32;

/// The connection's temporary objects: the Library folder attached (no row
/// while there is none), and views that give Library tracks absolute paths
/// and public ids, alongside the Inbox's.
fn temp_schema() -> String {
    let data = DATA_COLUMNS.join(", ");
    let lib_data: Vec<String> = DATA_COLUMNS.iter().map(|c| format!("t.{c}")).collect();
    let lib_data = lib_data.join(", ");
    format!(
        "CREATE TEMP TABLE lib_root (
            root    TEXT NOT NULL,
            prefix  INTEGER NOT NULL,
            -- 1 when the Library's own database is attached; 0 while its
            -- folder is indexed in memory (no database yet, or none possible).
            stored  INTEGER NOT NULL,
            -- Why the folder can't hold its database, if it can't.
            problem TEXT
         );
         CREATE TEMP VIEW library_tracks AS
            SELECT -(r.prefix * {ID_SPAN} + t.id) AS id, r.root || '/' || t.path AS path,
                r.root AS root,
                CASE t.album_dir WHEN '' THEN r.root ELSE r.root || '/' || t.album_dir END
                    AS album_dir,
                'library' AS collection, {lib_data}, t.added_at,
                COALESCE(t.content_generation, t.generation) AS content_generation
            FROM lib.tracks t JOIN temp.lib_root r;
         -- An Inbox file counts as added when it was last modified.
         CREATE TEMP VIEW inbox_tracks AS SELECT *, mtime AS added_at,
            generation AS content_generation FROM main.tracks;
         CREATE TEMP VIEW indexed_tracks AS
            SELECT id, path, root, album_dir, collection, {data}, added_at, content_generation
                FROM temp.inbox_tracks
            UNION ALL
            SELECT id, path, root, album_dir, collection, {data}, added_at, content_generation
                FROM temp.library_tracks;"
    )
}

/// The tracks of `collection`, as a table or view with the local schema.
fn source(collection: Collection) -> &'static str {
    match collection {
        Collection::Inbox => "temp.inbox_tracks",
        Collection::Library => "temp.library_tracks",
    }
}

/// The Library folder attached, and how.
struct Attached {
    root: PathBuf,
    prefix: i64,
    stored: bool,
    problem: Option<String>,
}

fn attached(conn: &Connection) -> Result<Option<Attached>> {
    Ok(conn
        .query_row(
            "SELECT root, prefix, stored, problem FROM temp.lib_root",
            [],
            |r| {
                Ok(Attached {
                    root: PathBuf::from(r.get::<_, String>(0)?),
                    prefix: r.get(1)?,
                    stored: r.get(2)?,
                    problem: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// The Library folder whose tracks are indexed, if one is.
fn library_root(conn: &Connection) -> Result<Option<PathBuf>> {
    Ok(attached(conn)?.map(|a| a.root))
}

/// The attached Library's id and counter, if a Library folder is attached.
fn library_version(conn: &Connection) -> Result<Option<LibraryVersion>> {
    if attached(conn)?.is_none() {
        return Ok(None);
    }
    Ok(Some(LibraryVersion {
        id: get_setting(conn, "lib", LIBRARY_ID)?.unwrap_or_default(),
        generation: generation(conn, "lib", GENERATION)?,
    }))
}

/// `folder` as the existing directory it names, symlinks resolved.
fn existing_dir(folder: Option<&str>) -> Option<PathBuf> {
    let dir = Path::new(folder?).canonicalize().ok()?;
    dir.is_dir().then_some(dir)
}

/// A random track id prefix for a new Library index (see [`ID_SPAN`]). An
/// index rebuilt in memory gets a new one too: its rows are numbered afresh,
/// so ids from before must not name its tracks.
fn new_prefix() -> i64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    1 + (h.finish() % ((1 << 20) - 1)) as i64
}

/// A Library index started here (new, or in memory) is filled by this
/// build's tag reader (see [`Library::tag_reader`]); rows carried into a
/// new one come from an in-memory one, also started here.
fn start_reader(conn: &Connection, schema: &str) -> Result<()> {
    put_setting(conn, schema, TAG_READER, &crate::tags::READER)
}

/// Where `collection`'s tag reader marker is kept.
fn reader_schema(collection: Collection) -> &'static str {
    match collection {
        Collection::Inbox => "main",
        Collection::Library => "lib",
    }
}

/// Index `dir` (or nothing, with no `dir`) in an empty in-memory database.
/// It gets a Library id of its own, like the track id prefix: its rows and
/// counter start afresh, so what a client knew from before doesn't apply.
fn attach_memory(conn: &Connection, dir: Option<&Path>, problem: Option<&str>) -> Result<()> {
    let _ = conn.execute("DETACH DATABASE lib", []);
    conn.execute("ATTACH DATABASE ':memory:' AS lib", [])?;
    conn.execute_batch(&library_schema("lib"))?;
    migrate_library(conn, "lib")?;
    start_reader(conn, "lib")?;
    conn.execute("DELETE FROM temp.lib_root", [])?;
    if let Some(dir) = dir {
        conn.execute(
            "INSERT INTO temp.lib_root (root, prefix, stored, problem) VALUES (?1, ?2, 0, ?3)",
            params![dir.to_string_lossy(), new_prefix(), problem],
        )?;
    }
    Ok(())
}

/// Attach `dir`'s own database as `lib`, creating it if the folder has none.
/// Tracks of `carry`, the same folder indexed in memory, move into a
/// database created now. Returns whether the database is new. On failure the
/// database attached before stays attached.
fn attach_file(conn: &Connection, dir: &Path, carry: Option<i64>) -> Result<bool> {
    let db = dir.join(LIBRARY_DB);
    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent)?;
    }
    conn.execute("ATTACH DATABASE ?1 AS lib_new", [db.to_string_lossy()])?;
    let prepared = (|| -> Result<(i64, bool)> {
        conn.execute_batch(&library_schema("lib_new"))?;
        migrate_library(conn, "lib_new")?;
        // Before anything raises the counter: an older coversyncd's writes to
        // a restored copy could take it back up to what was seen.
        renew_if_restored(conn, "lib_new")?;
        // An older coversyncd, opening the folder elsewhere, adds files
        // without a time; date them by their modification time now.
        conn.execute(
            "UPDATE lib_new.tracks SET added_at = mtime WHERE added_at = 0 AND mtime != 0",
            [],
        )?;
        settle_generation(conn, "lib_new")?;
        // SQLite opens a file it can't write read-only without saying so;
        // writing the prefix (again) checks the file and its folder, which
        // holds the journal, take writes.
        if let Some(prefix) = get_setting::<i64>(conn, "lib_new", "track_id_prefix")? {
            put_setting(conn, "lib_new", "track_id_prefix", &prefix)?;
            return Ok((prefix, false));
        }
        let prefix = carry.unwrap_or_else(new_prefix);
        put_setting(conn, "lib_new", "track_id_prefix", &prefix)?;
        start_reader(conn, "lib_new")?;
        if carry.is_some() {
            // The index carries on, as clients may have seen it: the same
            // rows, generations and removals, under the same id and counter,
            // and no id it gave out, even to a track since removed, is given
            // out again.
            let cols = [
                "id",
                "path",
                "album_dir",
                "added_at",
                "hash",
                "hash_size",
                "hash_mtime_ns",
                "content_generation",
            ]
            .iter()
            .chain(DATA_COLUMNS)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
            let removed = "track_id, path, album_id, generation, removed_at";
            let given = track_ids_past(
                "lib_new",
                "(SELECT COALESCE(MAX(seq), 0) FROM lib.sqlite_sequence WHERE name = 'tracks')",
            );
            conn.execute_batch(&format!(
                "INSERT OR IGNORE INTO lib_new.tracks ({cols}) SELECT {cols} FROM lib.tracks;
                 INSERT INTO lib_new.removed ({removed}) SELECT {removed} FROM lib.removed;
                 INSERT INTO lib_new.saved_tracks SELECT * FROM lib.saved_tracks;
                 {given}
                 INSERT OR REPLACE INTO lib_new.settings
                    SELECT * FROM lib.settings
                    WHERE key IN ('{LIBRARY_ID}', '{GENERATION}', '{PARTLY_INDEXED}');"
            ))?;
        }
        Ok((prefix, true))
    })();
    let _ = conn.execute("DETACH DATABASE lib_new", []);
    let (prefix, created) = prepared?;
    conn.execute("DETACH DATABASE lib", [])?;
    if let Err(e) = conn.execute("ATTACH DATABASE ?1 AS lib", [db.to_string_lossy()]) {
        attach_memory(conn, Some(dir), Some(&e.to_string()))?;
        return Err(e.into());
    }
    conn.execute("DELETE FROM temp.lib_root", [])?;
    conn.execute(
        "INSERT INTO temp.lib_root (root, prefix, stored) VALUES (?1, ?2, 1)",
        params![dir.to_string_lossy(), prefix],
    )?;
    remember_library(conn);
    Ok(created)
}

/// Give the Library database in `schema` a new id if its counter is lower
/// than this installation has seen it reach. It was restored from an older
/// copy, so the generations clients saw beyond its counter will be reused
/// for other changes. Under a new id, clients start over. Raising the
/// counter instead wouldn't do: the generations between, which clients saw,
/// would still name other changes than the ones this copy holds. It reads
/// the counter as stored, so it runs before anything raises it: an older
/// coversyncd's writes to the copy, stamped one above, could otherwise take
/// it back up to what was seen.
fn renew_if_restored(conn: &Connection, schema: &str) -> Result<()> {
    let Some(id) = get_setting::<String>(conn, schema, LIBRARY_ID)? else {
        return Ok(());
    };
    let seen: Option<i64> = conn
        .query_row(
            "SELECT generation FROM main.seen_libraries WHERE id = ?1",
            [&id],
            |r| r.get(0),
        )
        .optional()?;
    let now = generation(conn, schema, GENERATION)?;
    if let Some(seen) = seen
        && seen > now
    {
        let new = new_library_id(conn)?;
        tracing::warn!(
            old = %id, new = %new, generation = now, seen,
            "the Library's change counter is behind what this installation saw, as after a restore from an older copy; it gets a new id, so clients start over"
        );
        put_setting(conn, schema, LIBRARY_ID, &new)?;
    }
    Ok(())
}

/// Note how far the attached Library's counter has got, if its database is
/// kept in its folder (see [`renew_if_restored`]). Run after the Library's
/// writes commit, so it never notes more than the database holds. A failure
/// only costs noticing a restore, so it is logged rather than returned.
fn remember_library(conn: &Connection) {
    let noted = (|| -> Result<()> {
        if !attached(conn)?.is_some_and(|a| a.stored) {
            return Ok(());
        }
        if let Some(v) = library_version(conn)? {
            conn.execute(
                "INSERT INTO main.seen_libraries (id, generation) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET generation = MAX(generation, excluded.generation)",
                params![v.id, v.generation],
            )?;
        }
        Ok(())
    })();
    if let Err(e) = noted {
        tracing::warn!("couldn't note the Library's change counter: {e}");
    }
}

/// The Library's trigger that drops a track's digest when its file changes.
/// An older daemon also invalidates hashes whenever it rewrites a row,
/// including tag edits that preserve size and the old second timestamp.
fn hash_trigger(schema: &str) -> String {
    format!(
        "CREATE TRIGGER IF NOT EXISTS {schema}.tracks_hash_invalidated
            AFTER UPDATE OF mtime, size, mtime_ns, tag_values ON tracks
            BEGIN UPDATE tracks SET hash = NULL, hash_size = NULL, hash_mtime_ns = NULL,
                content_generation = NULL WHERE id = NEW.id; END;"
    )
}

/// Add columns transactionally; checking each column also supports a database
/// whose schema version was reset by an older installation.
fn hash_schema(
    conn: &Connection,
    schema: &str,
    library: bool,
    version: i64,
) -> rusqlite::Result<()> {
    let mut columns = vec![("mtime_ns", "INTEGER NOT NULL DEFAULT -1")];
    if library {
        columns.extend([
            ("hash", "TEXT"),
            ("hash_size", "INTEGER"),
            ("hash_mtime_ns", "INTEGER"),
            ("content_generation", "INTEGER"),
        ]);
    }
    let mut sql = String::from("BEGIN;");
    for (name, ty) in columns {
        if !conn
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('tracks', '{schema}') WHERE name = ?1"
            ))?
            .exists([name])?
        {
            sql.push_str(&format!(
                "ALTER TABLE {schema}.tracks ADD COLUMN {name} {ty};"
            ));
        }
    }
    if library {
        sql.push_str(&hash_trigger(schema));
    }
    sql.push_str(&format!(
        "PRAGMA {schema}.user_version = {version}; COMMIT;"
    ));
    conn.execute_batch(&sql).inspect_err(|_| {
        let _ = conn.execute_batch("ROLLBACK");
    })
}

/// Rebuild `schema`'s tracks table if it was made without AUTOINCREMENT, as
/// before Library v5 and local v8: SQLite then gives the highest id to the
/// next new file once its track is removed. `table` makes the new table
/// under the name it is given, with every column the old one has; the rows
/// are copied over, ids and all. Dropping the old table drops its indexes
/// and triggers, so `after` makes them again. In one write transaction,
/// which also sets the version, so the rebuild is done once and in full. An
/// older coversyncd opening the database later finds the table as it is,
/// and its new rows get new ids too.
fn autoincrement_tracks(
    conn: &Connection,
    schema: &str,
    table: impl Fn(&str) -> String,
    after: &str,
    version: i64,
) -> rusqlite::Result<()> {
    conn.execute_batch("BEGIN")?;
    let done = (|| {
        // Setting the version first takes this database's write lock (and
        // only its own: BEGIN IMMEDIATE would lock every one attached), so
        // the table is looked at as no other connection can change it.
        conn.execute_batch(&format!("PRAGMA {schema}.user_version = {version}"))?;
        let sql: String = conn.query_row(
            &format!(
                "SELECT sql FROM {schema}.sqlite_schema WHERE type = 'table' AND name = 'tracks'"
            ),
            [],
            |r| r.get(0),
        )?;
        // A new database's table has it already, as has one another
        // connection rebuilt meanwhile.
        if !sql.to_ascii_uppercase().contains("AUTOINCREMENT") {
            let columns: Vec<String> = conn
                .prepare(&format!(
                    "SELECT name FROM pragma_table_info('tracks', '{schema}')"
                ))?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let columns = columns.join(", ");
            conn.execute_batch(&format!(
                "DROP TABLE IF EXISTS {schema}.tracks_rebuilt;
                 {}
                 INSERT INTO {schema}.tracks_rebuilt ({columns})
                    SELECT {columns} FROM {schema}.tracks;
                 DROP TABLE {schema}.tracks;
                 ALTER TABLE {schema}.tracks_rebuilt RENAME TO tracks;
                 {after}",
                table("tracks_rebuilt")
            ))?;
        }
        conn.execute_batch("COMMIT")
    })();
    done.inspect_err(|_| {
        let _ = conn.execute_batch("ROLLBACK");
    })
}

/// SQL that sets the Library database `schema`'s track id sequence past
/// `floor` (an SQL expression) and every id its tracks and removals hold.
/// AUTOINCREMENT gives out ids above it, so a removed track's id, even the
/// highest, doesn't come back.
fn track_ids_past(schema: &str, floor: &str) -> String {
    format!(
        "INSERT INTO {schema}.sqlite_sequence (name, seq)
            SELECT 'tracks', 0 WHERE NOT EXISTS
                (SELECT 1 FROM {schema}.sqlite_sequence WHERE name = 'tracks');
         UPDATE {schema}.sqlite_sequence SET seq = MAX(seq, {floor},
                (SELECT COALESCE(MAX(id), 0) FROM {schema}.tracks),
                (SELECT COALESCE(MAX(track_id), 0) FROM {schema}.removed))
            WHERE name = 'tracks';"
    )
}

/// Bring a Library database up to the current schema (its own `user_version`).
fn migrate_library(conn: &Connection, schema: &str) -> rusqlite::Result<()> {
    let version: i64 =
        conn.query_row(&format!("PRAGMA {schema}.user_version"), [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(&format!("PRAGMA {schema}.user_version = 1"))?;
    }
    if version < 2 {
        // v2 records when each file joined the Library. Earlier imports
        // wrote their files then, so their modification time stands in. One
        // transaction, so an interrupted upgrade is redone in full.
        let has_column = conn
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('tracks', '{schema}') WHERE name = 'added_at'"
            ))?
            .exists([])?;
        let add = if has_column {
            String::new()
        } else {
            format!("ALTER TABLE {schema}.tracks ADD COLUMN added_at INTEGER NOT NULL DEFAULT 0;")
        };
        conn.execute_batch(&format!(
            "BEGIN;
             {add}
             UPDATE {schema}.tracks SET added_at = mtime WHERE added_at = 0 AND mtime != 0;
             PRAGMA {schema}.user_version = 2;
             COMMIT;"
        ))
        .inspect_err(|_| {
            let _ = conn.execute_batch("ROLLBACK");
        })?;
    }
    if version < 3 {
        // v3 gives the Library an id and counts changes to it. The rows
        // already there start at generation 0, with the counter, and adding
        // the column doesn't rewrite them. An older coversyncd still opens
        // the database; its writes are counted by the triggers.
        let has_column = conn
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('tracks', '{schema}') WHERE name = 'generation'"
            ))?
            .exists([])?;
        let add = if has_column {
            String::new()
        } else {
            format!("ALTER TABLE {schema}.tracks ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;")
        };
        let id = serde_json::to_string(&new_library_id(conn)?).expect("ids serialize");
        conn.execute_batch(&format!(
            "BEGIN;
             {add}
             {}
             INSERT OR IGNORE INTO {schema}.settings (key, value)
                VALUES ('{LIBRARY_ID}', '{id}'), ('{GENERATION}', '0');
             PRAGMA {schema}.user_version = 3;
             COMMIT;",
            counter_schema(schema)
        ))
        .inspect_err(|_| {
            let _ = conn.execute_batch("ROLLBACK");
        })?;
    }
    if version < 4 {
        hash_schema(conn, schema, true, 4)?;
    }
    if version < 5 {
        // v5 gives no track's id out twice (see library_tracks_table). Its
        // sequence starts past every id the tracks and removals hold: a
        // client may know a removed track's id too.
        let after = format!(
            "CREATE INDEX IF NOT EXISTS {schema}.tracks_album ON tracks (album_id);
             {}
             {}
             {}",
            counter_schema(schema),
            hash_trigger(schema),
            track_ids_past(schema, "0")
        );
        autoincrement_tracks(
            conn,
            schema,
            |name| library_tracks_table(schema, name),
            &after,
            5,
        )?;
    }
    for (v, tables) in [(6, moves_schema(schema)), (7, saves_schema(schema))] {
        if version < v {
            conn.execute_batch(&format!(
                "BEGIN;
                 {tables}
                 PRAGMA {schema}.user_version = {v};
                 COMMIT;"
            ))
            .inspect_err(|_| {
                let _ = conn.execute_batch("ROLLBACK");
            })?;
        }
    }
    Ok(())
}

/// v6: what a tag save that moves an album's files needs (see
/// `relocate`). A moved track keeps its row, and so its id, at its new
/// path; `moved_from` keeps the paths it had, for a client that still knows
/// one. `moves` records a save's moves before it makes them, so files left
/// half moved (by a crash, say) can be put back; the index writes the new
/// paths and clears the record in one transaction.
fn moves_schema(schema: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {schema}.moved_from (
             track_id INTEGER NOT NULL,
             path     TEXT NOT NULL,
             PRIMARY KEY (track_id, path)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS {schema}.moves (
             batch  TEXT NOT NULL,
             seq    INTEGER NOT NULL,
             -- Relative to the Library folder.
             from_path TEXT NOT NULL,
             -- Where the file waits between the two (beside from_path),
             -- for files that do.
             staged TEXT,
             to_path TEXT NOT NULL,
             -- The file's device and inode: what is found at a path is
             -- only put back if it's the file moved.
             dev    INTEGER NOT NULL,
             ino    INTEGER NOT NULL,
             PRIMARY KEY (batch, seq)
         );
         CREATE TRIGGER IF NOT EXISTS {schema}.tracks_moved_from_removed AFTER DELETE ON tracks
            BEGIN DELETE FROM moved_from WHERE track_id = OLD.id; END;"
    )
}

/// v7: the tag saves that can be undone, by the tracks each wrote or moved:
/// where each was and what the save took from it (see
/// [`crate::kept`]; null when it only moved), and where and as what the save
/// left it. A save can be undone while they're all still so; a track gone
/// since is no part of it any more.
fn saves_schema(schema: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {schema}.saved_tracks (
             -- When it was made, in Unix milliseconds, after any before it:
             -- a client may hold one for a while, even as Libraries change.
             save_id   INTEGER NOT NULL,
             track_id  INTEGER NOT NULL,
             -- Relative to the Library folder.
             from_path TEXT NOT NULL,
             to_path   TEXT NOT NULL,
             size      INTEGER NOT NULL,
             mtime_ns  INTEGER NOT NULL,
             was_mtime_ns INTEGER,
             head      BLOB,
             run_from  INTEGER,
             run_len   INTEGER,
             tail      BLOB,
             PRIMARY KEY (save_id, track_id)
         );
         CREATE INDEX IF NOT EXISTS {schema}.saved_tracks_track ON saved_tracks (track_id);
         CREATE TRIGGER IF NOT EXISTS {schema}.saved_tracks_removed AFTER DELETE ON tracks
            BEGIN DELETE FROM saved_tracks WHERE track_id = OLD.id; END;"
    )
}

/// A Library file a save wrote or moved (absolute paths).
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFile {
    pub from: PathBuf,
    pub to: PathBuf,
    /// What the save took from it; None when it only moved.
    pub kept: Option<crate::kept::Kept>,
}

/// A track of a save that can be undone, and its file since the save.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTrack {
    pub id: i64,
    pub file: SavedFile,
    pub size: u64,
    pub mtime_ns: i64,
}

/// SQL condition: the save `{id}` left its tracks as they are now, and is
/// the last of each.
fn as_saved(id: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM lib.saved_tracks f JOIN lib.tracks t ON t.id = f.track_id
            WHERE f.save_id = {id} AND (t.path <> f.to_path OR t.size <> f.size
                OR t.mtime_ns <> f.mtime_ns OR EXISTS (SELECT 1 FROM lib.saved_tracks later
                    WHERE later.track_id = f.track_id AND later.save_id > f.save_id)))"
    )
}

/// A file a save is moving, as `moves` records it (see [`moves_schema`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveRecord {
    pub seq: i64,
    /// Relative to the Library folder.
    pub from: String,
    /// The name it waits under beside `from`, if it does.
    pub staged: Option<String>,
    /// Relative to the Library folder.
    pub to: String,
    pub dev: u64,
    pub ino: u64,
}

/// A copy a tag save is making beside a file (see `tags::prepare_owned`),
/// recorded in the local database while it exists, so one a coversyncd
/// that stopped left is found again, by this name and as this file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PreparedCopy {
    pub path: String,
    pub dev: u64,
    pub ino: u64,
}

/// Each [`PreparedCopy`] is a setting of its own, under this and its path.
const PREPARED_COPY: &str = "prepared_copy:";

/// The Library's setting holding [`Library::partly_indexed`].
const PARTLY_INDEXED: &str = "partly_indexed";
/// The setting holding [`Library::tag_reader`].
const TAG_READER: &str = "tag_reader";
/// The setting holding [`Library::custom_tag_reader`] (sorted custom tag ids).
const CUSTOM_TAG_READER: &str = "custom_tag_reader";

/// A setting stored in `schema` ("main" or "lib"). A value this build can't
/// parse (say, from a newer one) reads as unset.
fn get_setting<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    schema: &str,
    key: &str,
) -> Result<Option<T>> {
    Ok(raw_setting(conn, schema, key)?.and_then(|v| serde_json::from_str(&v).ok()))
}

fn raw_setting(conn: &Connection, schema: &str, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            &format!("SELECT value FROM {schema}.settings WHERE key = ?1"),
            [key],
            |r| r.get(0),
        )
        .optional()?)
}

fn put_setting<T: serde::Serialize>(
    conn: &Connection,
    schema: &str,
    key: &str,
    value: &T,
) -> Result<()> {
    let json = serde_json::to_string(value).expect("settings serialize");
    conn.execute(
        &format!(
            "INSERT INTO {schema}.settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value"
        ),
        params![key, json],
    )?;
    Ok(())
}

/// Per-item hidden flags grouped by album id (see [`crate::hide::TrackHider::hidden_mask`]).
fn hidden_flags<'a, T>(
    hider: &crate::hide::TrackHider,
    items: &'a [T],
    album_id: impl Fn(&'a T) -> &'a str,
    title: impl Fn(&'a T) -> &'a str,
) -> Vec<bool> {
    let mut flags = vec![false; items.len()];
    if !hider.is_active() {
        return flags;
    }
    let mut by_album: HashMap<&'a str, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        by_album.entry(album_id(item)).or_default().push(i);
    }
    for idx in by_album.values() {
        let mask = hider.hidden_mask(idx.iter().map(|&i| title(&items[i])));
        for (&i, is_hidden) in idx.iter().zip(mask) {
            flags[i] = is_hidden;
        }
    }
    flags
}

/// Library setup as stored across the local and attached Library databases.
fn library_setup_on(conn: &Connection) -> Result<LibrarySetup> {
    let mut setup: LibrarySetup = get_setting(conn, "main", "library_setup")?.unwrap_or_default();
    if attached(conn)?.is_some_and(|a| a.stored)
        && let Some(own) = get_setting::<LibrarySetup>(conn, "lib", "library_setup")?
    {
        setup = LibrarySetup {
            folder: setup.folder,
            ..own
        };
    }
    // A setup saved by a newer build may name kinds this one doesn't know.
    let custom = setup.rules.custom_tags.clone();
    setup
        .rules
        .required_tags
        .retain(|id| rules::is_known(id, &custom));
    Ok(setup)
}

/// Library setup as the Library's own database stores it: everything but
/// the folder, which is where the database itself is.
fn own_setup(setup: &LibrarySetup) -> LibrarySetup {
    LibrarySetup {
        folder: None,
        ..setup.clone()
    }
}

/// A file found on disk, with the stat data used to skip unchanged files.
#[derive(Debug, Clone)]
pub struct FileStat {
    pub mtime_ns: i64,
    pub hash: Option<FileHash>,
    pub path: PathBuf,
    pub root: PathBuf,
    pub mtime: i64,
    pub size: u64,
    pub collection: Collection,
    /// For Library files an import just wrote: the import time, which
    /// replaces any stored `added_at`. `None` keeps the stored value, or for
    /// a file not indexed yet, starts it at `mtime`.
    pub added: Option<i64>,
}

/// Hides an Inbox file (path, when, its copy in the Library).
const HIDE: &str = "INSERT INTO hidden (path, hidden_at, copy) VALUES (?1, ?2, ?3)
     ON CONFLICT (path) DO NOTHING";

/// SQL condition selecting tracks the Inbox shows (not hidden).
const VISIBLE: &str = "path NOT IN (SELECT path FROM hidden)";

/// Library tracks and removals after a generation. Both read their
/// generation index from that point on, so they cost the same however large
/// the Library is.
const CHANGED_TRACKS: &str = "SELECT id, path, album_id, generation FROM lib.tracks
    WHERE generation > ?1 ORDER BY generation, id";
const REMOVED_TRACKS: &str = "SELECT track_id, path, album_id, generation, removed_at
    FROM lib.removed WHERE generation > ?1 ORDER BY generation, rowid";

/// A file ready to index: its stat data, album id, album directory and tags.
pub type IndexedFile = (FileStat, String, PathBuf, TrackTags);

/// An album's stored cover source, colour and version (see `cover::Cover`).
type CoverRow = (Option<String>, Option<String>, Option<String>);

/// The tables linking an import's originals to their copies: those hidden
/// in the Inbox, and those in the trash folder.
const LINKED: [&str; 2] = ["hidden", "trashed"];

/// Take the Library file `copy` from any original it's linked to as its copy.
fn unlink_copy(tx: &Connection, copy: &Path) -> rusqlite::Result<()> {
    for table in LINKED {
        tx.prepare_cached(&format!(
            "UPDATE main.{table} SET copy = NULL WHERE copy = ?1"
        ))?
        .execute([copy.to_string_lossy()])?;
    }
    Ok(())
}

/// An Inbox file an import copied into the Library, hidden there or put in
/// the trash folder since (see [`Library::import_links`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportLink {
    pub original: PathBuf,
    /// Its copy, an absolute path in the Library folder.
    pub copy: PathBuf,
    /// The Inbox album the original is in, or was.
    pub inbox_album: String,
    /// Where the original is, if a Move import took it from the Inbox.
    pub trashed: Option<Trashed>,
}

/// An original in the trash folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    pub path: PathBuf,
    /// The folder scanned for the Inbox that it was in.
    pub root: PathBuf,
}

/// Where an album's cover comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverSource {
    File(PathBuf),
    Embedded(PathBuf),
}

impl CoverSource {
    #[cfg(feature = "server")]
    fn encode(&self) -> String {
        match self {
            CoverSource::File(p) => format!("file:{}", p.display()),
            CoverSource::Embedded(p) => format!("embedded:{}", p.display()),
        }
    }

    fn decode(s: &str) -> Option<Self> {
        if let Some(p) = s.strip_prefix("file:") {
            Some(CoverSource::File(p.into()))
        } else {
            s.strip_prefix("embedded:")
                .map(|p| CoverSource::Embedded(p.into()))
        }
    }
}

/// Cover bookkeeping for one album, as the cover pass sees it.
pub struct CoverJob {
    pub album_id: String,
    pub album_dir: PathBuf,
    pub first_track: PathBuf,
    pub signature: String,
}

pub struct Library {
    conn: Mutex<Connection>,
}

/// A track's path relative to the folder it was found in (`Track::rel_path`).
fn rel_path(path: &str, root: &str) -> String {
    Path::new(path)
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

fn track_from_row(row: &Row<'_>) -> rusqlite::Result<(Track, String)> {
    let path: String = row.get("path")?;
    let root: String = row.get("root")?;
    let rel = rel_path(&path, &root);
    Ok((
        Track {
            id: row.get("id")?,
            album_id: row.get("album_id")?,
            title: row.get("title")?,
            artist: row.get("artist")?,
            album: row.get("album")?,
            album_artist: row.get("album_artist")?,
            track_no: row.get("track_no")?,
            track_total: row.get("track_total")?,
            disc_no: row.get("disc_no")?,
            disc_total: row.get("disc_total")?,
            year: row.get("year")?,
            genre: row.get("genre")?,
            duration_ms: row.get::<_, i64>("duration_ms")? as u64,
            sample_rate: row.get("sample_rate")?,
            bit_depth: row.get("bit_depth")?,
            channels: row.get("channels")?,
            bitrate: row.get("bitrate")?,
            format: row.get("format")?,
            rel_path: rel,
            collection: Collection::parse(&row.get::<_, String>("collection")?),
            moved_from: Vec::new(),
            hidden: false,
        },
        row.get("album_dir")?,
    ))
}

/// The value most tracks agree on, preferring earlier tracks on ties.
fn consensus<'a>(values: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for v in values {
        match counts.iter_mut().find(|(k, _)| *k == v) {
            Some((_, n)) => *n += 1,
            None => counts.push((v, 1)),
        }
    }
    counts
        .iter()
        .enumerate()
        .max_by_key(|(i, (_, n))| (*n, std::cmp::Reverse(*i)))
        .map(|(_, (k, _))| *k)
}

/// When an album counts as added, from its tracks' times: in the Inbox, its
/// newest file; in the Library, its first import.
fn album_added(collection: Collection, times: impl Iterator<Item = i64>) -> i64 {
    match collection {
        Collection::Inbox => times.max(),
        Collection::Library => times.min(),
    }
    .unwrap_or(0)
}

fn summarize(id: &str, all_tracks: &[&Track], added: i64, cover: Option<&CoverRow>) -> Album {
    let hidden_tracks = all_tracks.iter().filter(|t| t.hidden).count() as u32;
    let visible: Vec<&Track> = all_tracks.iter().copied().filter(|t| !t.hidden).collect();
    let tracks: &[&Track] = if visible.is_empty() {
        all_tracks
    } else {
        &visible
    };
    let title = consensus(tracks.iter().map(|t| t.album.as_str())).unwrap_or_default();
    let album_artist = consensus(tracks.iter().filter_map(|t| t.album_artist.as_deref()));
    let artist = album_artist.map(str::to_string).unwrap_or_else(|| {
        let mut artists: Vec<&str> = tracks.iter().map(|t| t.artist.as_str()).collect();
        artists.sort_unstable();
        artists.dedup();
        if artists.len() > 3 {
            "Various Artists".to_string()
        } else {
            consensus(tracks.iter().map(|t| t.artist.as_str()))
                .unwrap_or_default()
                .to_string()
        }
    });
    Album {
        id: id.to_string(),
        title: title.to_string(),
        artist,
        year: tracks.iter().filter_map(|t| t.year).min(),
        genre: consensus(tracks.iter().filter_map(|t| t.genre.as_deref())).map(str::to_string),
        track_count: tracks.len() as u32,
        duration_ms: tracks.iter().map(|t| t.duration_ms).sum(),
        color: cover.and_then(|c| c.1.clone()),
        has_cover: cover.is_some_and(|c| c.0.is_some()),
        cover_version: cover.filter(|c| c.0.is_some()).and_then(|c| c.2.clone()),
        added_at: added,
        format: consensus(tracks.iter().map(|t| t.format.as_str()))
            .unwrap_or_default()
            .to_string(),
        collection: tracks.first().map(|t| t.collection).unwrap_or_default(),
        sort_values: BTreeMap::new(),
        filter_values: BTreeMap::new(),
        attention: None,
        // Completeness checks every track on the album so hidden tracks
        // (e.g. off-vocal versions) don't mark a complete album incomplete.
        incomplete: crate::incomplete::incomplete(all_tracks),
        hidden_tracks,
    }
}

/// Filter keys whose values come from the album summary, as the grid shows
/// it: the album artist (or the artist it falls back to) and the year; and
/// what the album needs.
const SUMMARY_FILTERS: &[&str] = &["album_artist", "date", crate::appearance::ATTENTION];

/// Every value of `key` an album has, in the order found and without repeats;
/// a value holding several is split as `split` says (names at its phrases
/// too). `tracks` are the album's stored tag values.
fn filter_values<'a>(
    key: &str,
    album: &Album,
    tracks: impl Iterator<Item = &'a HashMap<String, String>>,
    split: &Splitter,
    custom: &[rules::CustomTag],
) -> Vec<String> {
    let found: Vec<String> = match key {
        "album_artist" => vec![album.artist.clone()],
        "date" => album.year.map(|y| y.to_string()).into_iter().collect(),
        crate::appearance::ATTENTION => return needs(album, custom),
        _ => tracks.filter_map(|v| v.get(key).cloned()).collect(),
    };
    let mut out: Vec<String> = Vec::new();
    for value in &found {
        for part in split.parts(key, value) {
            if !out.contains(&part) {
                out.push(part);
            }
        }
    }
    out
}

/// What an album needs, as the Needs attention filter lists it: the labels
/// of the tags the rules want that its tracks miss, and Incomplete.
fn needs(album: &Album, custom: &[rules::CustomTag]) -> Vec<String> {
    let missing = album.attention.iter().flat_map(|a| &a.missing);
    let mut out: Vec<String> = missing
        .map(|id| match id.as_str() {
            crate::art::ART => "Album art".to_string(),
            id => rules::kind(id)
                .map(|k| k.label.to_string())
                .or_else(|| rules::custom_tag(id, custom).map(|c| c.label.clone()))
                .unwrap_or_else(|| id.to_string()),
        })
        .collect();
    if album.incomplete.is_some() {
        out.push("Incomplete".into());
    }
    out
}

/// An album's version (see [`AlbumDetail::version`]) from its tracks' ids
/// and content generations. Hash publication advances the sync counter but
/// preserves this value, so backfilling a digest cannot cause a tag-save
/// conflict. Every content write to a track gives it a higher generation,
/// and a track leaving or joining the album changes the ids, so the
/// digest changes with either, whichever of the tracks it was. (The
/// highest generation alone wouldn't: a track removed that wasn't the
/// latest written leaves it as it was.) Ids are unique across the Inbox
/// and Library, and in each the generation is that database's counter.
/// A Library album's also takes in the Library's id (`library`), which a
/// Library restored from an older copy is given anew: its counter goes
/// over the same generations again, so the same tracks can come back to
/// the same ids and generations with other contents.
fn album_version(mut tracks: Vec<(i64, i64)>, library: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    tracks.sort_unstable();
    let mut h = Sha256::new();
    if let Some(id) = library {
        h.update(id.as_bytes());
        h.update([0]);
    }
    for (id, generation) in tracks {
        h.update(id.to_le_bytes());
        h.update(generation.to_le_bytes());
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sort_tracks(tracks: &mut [Track]) {
    // Disc 0 is no disc: with the tracks that say none.
    tracks.sort_by(|a, b| {
        (
            a.disc_no.unwrap_or(1).max(1),
            a.track_no.unwrap_or(u32::MAX),
            &a.rel_path,
        )
            .cmp(&(
                b.disc_no.unwrap_or(1).max(1),
                b.track_no.unwrap_or(u32::MAX),
                &b.rel_path,
            ))
    });
}

/// A track as album listings load it.
struct TrackRow {
    track: Track,
    dir: String,
    /// When the file was added, as its collection counts it.
    added: i64,
    /// Tag values as stored (JSON object).
    values: String,
    /// Comma-separated kinds the file has.
    keys: String,
}

/// The kinds each track of an album (`idx` into `rows`) would have once
/// imported: what it has, plus whatever `autofill` fills in.
fn track_infos(
    rows: &[TrackRow],
    idx: &[usize],
    values: &[HashMap<String, String>],
) -> Vec<TrackInfo> {
    let name = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    idx.iter()
        .map(|i| {
            let rel = &rows[*i].track.rel_path;
            let file = name(rel);
            let parent = rel
                .rsplit_once('/')
                .map(|(dir, _)| name(dir))
                .unwrap_or_default();
            TrackInfo {
                stem: file
                    .rsplit_once('.')
                    .map(|(s, _)| s.to_string())
                    .unwrap_or(file),
                folder: parent,
                values: values[*i].clone(),
                // Not in the index: the import's plan reads the files.
                unreadable: Vec::new(),
            }
        })
        .collect()
}

fn after_autofill<'a>(
    rows: &[TrackRow],
    idx: &[usize],
    values: &[HashMap<String, String>],
    present: &[HashSet<&'a str>],
    autofill: Option<&Autofill>,
) -> Vec<HashSet<&'a str>> {
    let mut have: Vec<HashSet<&str>> = idx.iter().map(|i| present[*i].clone()).collect();
    if let Some(opts) = autofill {
        let name = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
        let mut infos = track_infos(rows, idx, values);
        let album_folder = name(&rows[idx[0]].dir);
        for (h, filled) in have
            .iter_mut()
            .zip(autofill::fill(opts, &album_folder, &mut infos))
        {
            h.extend(filled);
        }
    }
    have
}

/// What an album still lacks after autofill, if anything.
fn attention(have: &[HashSet<&str>], required: &[&str]) -> Option<Attention> {
    let lacking = have
        .iter()
        .filter(|h| required.iter().any(|k| !h.contains(k)))
        .count() as u32;
    (lacking > 0).then(|| Attention {
        missing: required
            .iter()
            .filter(|k| have.iter().any(|h| !h.contains(*k)))
            .map(|k| k.to_string())
            .collect(),
        tracks: lacking,
    })
}

/// Like [`attention`], also evaluating conditional branches of `structure`
/// against each track's indexed values (after autofill and splitter rewrites).
#[allow(clippy::too_many_arguments)]
fn attention_with_structure(
    rows: &[TrackRow],
    idx: &[usize],
    values: &[HashMap<String, String>],
    present: &[HashSet<&str>],
    has_cover: bool,
    required: &[&str],
    autofill: Option<&Autofill>,
    split: &Splitter,
    structure: &crate::template::Template,
) -> Option<Attention> {
    let mut have: Vec<HashSet<&str>> = idx.iter().map(|i| present[*i].clone()).collect();
    let mut infos = track_infos(rows, idx, values);
    if let Some(opts) = autofill {
        let album_folder = rows[idx[0]]
            .dir
            .rsplit('/')
            .next()
            .unwrap_or(&rows[idx[0]].dir);
        for (h, filled) in have
            .iter_mut()
            .zip(autofill::fill(opts, album_folder, &mut infos))
        {
            h.extend(filled);
        }
    }
    if has_cover {
        for h in &mut have {
            h.insert(crate::art::ART);
        }
    }
    let mut lacking = 0u32;
    let mut extra_missing: Vec<String> = Vec::new();
    for (h, info) in have.iter_mut().zip(&mut infos) {
        if autofill.is_some() {
            split.rewrite_all(&mut info.values);
        }
        let branch_missing = structure.missing_kinds(&info.values);
        for k in &branch_missing {
            if required.contains(&k.as_str()) {
                h.remove(k.as_str());
            } else if !extra_missing.contains(k) {
                extra_missing.push(k.clone());
            }
        }
        let static_missing = required.iter().any(|k| !h.contains(k));
        if static_missing || !branch_missing.is_empty() {
            lacking += 1;
        }
    }
    (lacking > 0).then(|| {
        let mut missing: Vec<String> = required
            .iter()
            .filter(|k| have.iter().any(|h| !h.contains(*k)))
            .map(|k| k.to_string())
            .collect();
        for k in rules::CATALOG.iter().map(|k| k.id) {
            if extra_missing.iter().any(|x| x == k) {
                missing.push(k.to_string());
            }
        }
        for k in &extra_missing {
            if !missing.contains(k) {
                missing.push(k.clone());
            }
        }
        Attention {
            missing,
            tracks: lacking,
        }
    })
}

/// Bring an older database up to the current schema (tracked in `user_version`).
fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        // v1 records which tag kinds each file has. Existing rows predate it,
        // so mark them stale and let the next scan re-read every file.
        let has_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'tag_keys'")?
            .exists([])?;
        if !has_column {
            conn.execute_batch(
                "ALTER TABLE tracks ADD COLUMN tag_keys TEXT NOT NULL DEFAULT '';
                 UPDATE tracks SET mtime = -1;",
            )?;
        }
        conn.execute_batch("PRAGMA user_version = 1")?;
    }
    if version < 2 {
        // v2 indexes the Library folder too; everything indexed before was Inbox.
        let has_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'collection'")?
            .exists([])?;
        if !has_column {
            conn.execute_batch(
                "ALTER TABLE tracks ADD COLUMN collection TEXT NOT NULL DEFAULT 'inbox'",
            )?;
        }
        conn.execute_batch("PRAGMA user_version = 2")?;
    }
    if version < 3 {
        // v3 keeps every tag's value so any tag can be a sort tab; existing
        // rows predate it, so the next scan re-reads every file.
        let has_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'tag_values'")?
            .exists([])?;
        if !has_column {
            conn.execute_batch(
                "ALTER TABLE tracks ADD COLUMN tag_values TEXT NOT NULL DEFAULT '{}';
                 UPDATE tracks SET mtime = -1;",
            )?;
        }
        conn.execute_batch("PRAGMA user_version = 3")?;
    }
    if version < 4 {
        // v4 moves the Library's index into the Library folder's own
        // database; the next scan reads its files into that one.
        conn.execute_batch(
            "DELETE FROM tracks WHERE collection = 'library';
             DELETE FROM covers WHERE album_id NOT IN (SELECT album_id FROM tracks);
             PRAGMA user_version = 4;",
        )?;
    }
    if version < 5 {
        // v5 versions each cover by its art; the next scan's cover pass looks
        // at every album again to record it.
        let has_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('covers') WHERE name = 'version'")?
            .exists([])?;
        if !has_column {
            conn.execute_batch("ALTER TABLE covers ADD COLUMN version TEXT")?;
        }
        conn.execute_batch(
            "UPDATE covers SET signature = '';
             PRAGMA user_version = 5;",
        )?;
    }
    if version < 6 {
        // v6 counts changes to the Inbox, as the Library database does its
        // own; rows already there start at generation 0, with the counter.
        // Triggers keep an older coversyncd's changes counted too.
        let has_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'generation'")?
            .exists([])?;
        let add = if has_column {
            ""
        } else {
            "ALTER TABLE tracks ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;"
        };
        conn.execute_batch(&format!(
            "BEGIN;
             {add}
             {}
             {}
             INSERT OR IGNORE INTO settings (key, value)
                VALUES ('{INBOX_GENERATION}', '0'), ('{INBOX_PENDING}', '0');
             PRAGMA user_version = 6;
             COMMIT;",
            stamp_triggers("main", INBOX_GENERATION),
            inbox_pending_triggers()
        ))
        .inspect_err(|_| {
            let _ = conn.execute_batch("ROLLBACK");
        })?;
    }
    if version < 7 {
        hash_schema(conn, "main", false, 7)?;
    }
    if version < 8 {
        // v8 gives no track's id out twice (see inbox_tracks_table). Copying
        // the rows starts its sequence past the highest id there; the Inbox
        // keeps no record of the tracks removed before.
        let after = format!(
            "CREATE INDEX IF NOT EXISTS main.tracks_album ON tracks (album_id);
             {}
             {}",
            stamp_triggers("main", INBOX_GENERATION),
            inbox_pending_triggers()
        );
        autoincrement_tracks(conn, "main", inbox_tracks_table, &after, 8)?;
    }
    if version < 9 {
        // v9 links each hidden file to its copy in the Library, so its
        // import can be undone; files hidden before have no link.
        let has_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('hidden') WHERE name = 'copy'")?
            .exists([])?;
        if !has_column {
            conn.execute_batch("ALTER TABLE hidden ADD COLUMN copy TEXT")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS hidden_copy ON hidden (copy);
             PRAGMA user_version = 9;",
        )?;
    }
    Ok(())
}

/// Once a Library's own database is attached: take its setup over the copy
/// kept locally, unless that copy holds edits saved while the database
/// wasn't open; a new database starts from the local copy.
fn adopt_or_store_setup(conn: &Connection, mirror: &LibrarySetup) -> Result<()> {
    let pending = get_setting::<bool>(conn, "main", PENDING)?.unwrap_or(false);
    let own = get_setting::<LibrarySetup>(conn, "lib", "library_setup")?;
    match own {
        Some(own) if !pending => {
            let setup = LibrarySetup {
                folder: mirror.folder.clone(),
                ..own
            };
            if setup != *mirror {
                tracing::info!("using the Library's own setup");
                put_setting(conn, "main", "library_setup", &setup)?;
            }
        }
        // One a newer build wrote is kept, even though this one can't read it.
        None if !pending && raw_setting(conn, "lib", "library_setup")?.is_some() => {}
        _ => put_setting(conn, "lib", "library_setup", &own_setup(mirror))?,
    }
    if pending {
        conn.execute("DELETE FROM main.settings WHERE key = ?1", [PENDING])?;
    }
    Ok(())
}

/// Local setting: Library setup was saved for the same folder while its
/// database wasn't open, so the local copy wins when it is.
const PENDING: &str = "library_setup_pending";

/// An upsert into `table` of the `head` columns, the data columns, then the
/// `kept` columns, which an existing row only takes when the parameter after
/// all of them is true.
fn upsert_sql(table: &str, head: &[&str], kept: &[&str]) -> String {
    let cols: Vec<&str> = head
        .iter()
        .chain(DATA_COLUMNS)
        .chain(kept)
        .copied()
        .collect();
    let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
    let replace = cols.len() + 1;
    let set: Vec<String> = cols
        .iter()
        .filter(|c| **c != "path")
        .map(|c| match kept.contains(c) {
            true => format!("{c} = CASE WHEN ?{replace} THEN excluded.{c} ELSE {c} END"),
            false => format!("{c} = excluded.{c}"),
        })
        .collect();
    format!(
        "INSERT INTO {table} ({}) VALUES ({}) ON CONFLICT (path) DO UPDATE SET {}",
        cols.join(", "),
        marks.join(", "),
        set.join(", ")
    )
}

impl Library {
    /// Open the local database in `state_dir`, taking over the one from
    /// before the Library had its own, then attach the Library folder's.
    pub fn open_in(state_dir: &Path) -> Result<Self> {
        let path = state_dir.join(LOCAL_DB);
        let legacy = state_dir.join(LEGACY_DB);
        let migrated = !path.exists() && legacy.exists();
        if migrated {
            // Fold the write-ahead log into the file first, so a single rename
            // moves everything and can't leave committed changes behind.
            let conn = Connection::open(&legacy)?;
            let mode: String = conn.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
            drop(conn);
            if !mode.eq_ignore_ascii_case("delete") {
                return Err(Error::Invalid(format!(
                    "Couldn't checkpoint {} before renaming it (journal mode {mode}).",
                    legacy.display()
                )));
            }
            std::fs::rename(&legacy, &path)?;
            tracing::info!(from = %legacy.display(), to = %path.display(), "renamed the local database");
        }
        let lib = Self::open(&path)?;
        lib.refresh_library()?;
        if migrated
            && let Some(folder) = lib.library_setup()?.folder
            && Path::new(&folder).is_dir()
        {
            // That folder already was this installation's Library: keep its
            // index in its own database rather than re-reading it every start.
            if let Err(e) = lib.prepare_library(Path::new(&folder)) {
                tracing::warn!(folder = %folder, "couldn't create the Library database: {e}");
            }
        }
        Ok(lib)
    }

    /// Open a local database, with no Library folder attached yet (see
    /// [`Library::refresh_library`]).
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(&local_schema())?;
        migrate(&conn)?;
        settle_inbox_generation(&conn)?;
        conn.execute_batch(&temp_schema())?;
        attach_memory(&conn, None, None)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Follow Library setup's folder: attach its own database if it has one,
    /// or else index it in memory. The database is only created by an import
    /// (see [`Library::prepare_library`]), so choosing a folder by mistake
    /// leaves nothing behind in it. Run this exclusively with scans, imports
    /// and tag writes, since it can switch the Library they work on.
    pub fn refresh_library(&self) -> Result<()> {
        self.follow_library(false)
    }

    /// Before an import: create the Library folder and its database if need
    /// be, and fail, before anything is copied, if the database can't be kept
    /// there.
    pub fn prepare_library(&self, folder: &Path) -> Result<()> {
        std::fs::create_dir_all(folder)?;
        self.follow_library(true)?;
        let conn = self.conn();
        let here = folder.canonicalize()?;
        match attached(&conn)? {
            Some(a) if a.stored && a.root == here => Ok(()),
            Some(Attached {
                problem: Some(p), ..
            }) => Err(Error::Invalid(format!(
                "Can't store the Library database in {}: {p}",
                folder.display()
            ))),
            _ => Err(Error::Invalid(format!(
                "{} doesn't match the Library folder configured in Library setup.",
                folder.display()
            ))),
        }
    }

    /// The Library folder attached, if one is.
    pub fn library_folder(&self) -> Result<Option<PathBuf>> {
        library_root(&self.conn())
    }

    /// Whether the Library folder attached has its own database (rather
    /// than being indexed in memory, before its first import).
    pub fn library_stored(&self) -> Result<bool> {
        Ok(attached(&self.conn())?.is_some_and(|a| a.stored))
    }

    /// Why the Library folder can't hold its database, if it can't: it is
    /// then indexed for this session only, and imports are refused.
    pub fn library_problem(&self) -> Result<Option<String>> {
        Ok(attached(&self.conn())?.and_then(|a| a.problem))
    }

    fn follow_library(&self, create: bool) -> Result<()> {
        let conn = self.conn();
        let mirror: LibrarySetup = get_setting(&conn, "main", "library_setup")?.unwrap_or_default();
        let target = existing_dir(mirror.folder.as_deref());
        let current = attached(&conn)?;
        let Some(dir) = target else {
            if current.is_some() {
                attach_memory(&conn, None, None)?;
            }
            return Ok(());
        };
        let has_db = dir.join(LIBRARY_DB).is_file();
        let carry = match current {
            Some(a) if a.root == dir => {
                // Indexed in memory: move to the folder's database once there
                // is one to open, or one is wanted. One that failed is tried
                // again, in case it has been fixed.
                if a.stored || !(create || has_db) {
                    return Ok(());
                }
                Some(a.prefix)
            }
            _ => None,
        };
        if create || has_db {
            match attach_file(&conn, &dir, carry) {
                Ok(created) => {
                    adopt_or_store_setup(&conn, &mirror)?;
                    tracing::info!(folder = %dir.display(), created, "Library database attached");
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!(folder = %dir.display(), "Library database unavailable: {e}");
                    let problem = e.to_string();
                    if carry.is_some() {
                        conn.execute("UPDATE temp.lib_root SET problem = ?1", [&problem])?;
                    } else {
                        attach_memory(&conn, Some(&dir), Some(&problem))?;
                    }
                    return Ok(());
                }
            }
        }
        attach_memory(&conn, Some(&dir), None)?;
        Ok(())
    }

    /// Tracks in a coversync Library database in `folder`, if it holds one.
    /// Reads it without attaching it, so any folder can be checked.
    pub fn library_in(folder: &Path) -> Option<u64> {
        let db = folder.join(LIBRARY_DB);
        if !db.is_file() {
            return None;
        }
        let count = Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|c| c.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get::<_, i64>(0)));
        match count {
            Ok(n) => Some(n as u64),
            Err(e) => {
                tracing::debug!(db = %db.display(), "can't read Library database: {e}");
                None
            }
        }
    }

    /// The attached Library's id and change counter, and the Inbox's counter.
    pub fn index_versions(&self) -> Result<IndexVersions> {
        let conn = self.conn();
        Ok(IndexVersions {
            library: library_version(&conn)?,
            inbox: InboxVersion {
                generation: generation(&conn, "main", INBOX_GENERATION)?,
            },
        })
    }

    /// What changed in the Library after generation `since`: the tracks
    /// written since, and the files removed since. None without a Library
    /// folder.
    pub fn library_changes(&self, since: i64) -> Result<Option<LibraryChanges>> {
        let conn = self.conn();
        let (Some(library), Some(a)) = (library_version(&conn)?, attached(&conn)?) else {
            return Ok(None);
        };
        let mut stmt = conn.prepare_cached(CHANGED_TRACKS)?;
        let tracks = stmt
            .query_map([since], |r| {
                Ok(ChangedTrack {
                    id: -(a.prefix * ID_SPAN + r.get::<_, i64>(0)?),
                    path: r.get(1)?,
                    album_id: r.get(2)?,
                    generation: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = conn.prepare_cached(REMOVED_TRACKS)?;
        let removed = stmt
            .query_map([since], |r| {
                Ok(RemovedTrack {
                    id: -(a.prefix * ID_SPAN + r.get::<_, i64>(0)?),
                    path: r.get(1)?,
                    album_id: r.get(2)?,
                    generation: r.get(3)?,
                    removed_at: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(LibraryChanges {
            library,
            tracks,
            removed,
        }))
    }

    /// The attached Library's version and folder, read together, while the
    /// folder is there. None without one, or with one that's gone (a disk
    /// not mounted).
    pub fn sync_location(&self) -> Result<Option<(LibraryVersion, PathBuf)>> {
        let conn = self.conn();
        Ok(library_version(&conn)?
            .zip(library_root(&conn)?)
            .filter(|(_, root)| root.is_dir()))
    }

    /// Every Library track's id, album, path and content, and with `values`
    /// its tag values, read at once with the Library version they belong to
    /// (see [`crate::sync::device_paths`]). None without a Library folder.
    /// A hash counts only while it's for the file's size and time as indexed.
    pub fn sync_catalog(&self, values: bool) -> Result<Option<Catalog>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let (Some(library), Some(a)) = (library_version(&tx)?, attached(&tx)?) else {
            return Ok(None);
        };
        let hide_tracks = library_setup_on(&tx)?.rules.hide_tracks;
        let hider = hide_tracks.matcher();
        let rows: Vec<(CatalogTrack, String)> = tx
            .prepare(
                "SELECT id, path, album_id, CASE WHEN ?1 THEN tag_values ELSE '' END,
                    size, mtime_ns, added_at,
                    CASE WHEN hash_size = size AND hash_mtime_ns = mtime_ns THEN hash END,
                    title, format = 'FLAC'
                FROM lib.tracks ORDER BY path",
            )?
            .query_map([values], |r| {
                Ok((
                    CatalogTrack {
                        id: -(a.prefix * ID_SPAN + r.get::<_, i64>(0)?),
                        path: r.get(1)?,
                        album_id: r.get(2)?,
                        values: r.get(3)?,
                        flac: r.get(9)?,
                        content: Content {
                            size: r.get::<_, i64>(4)? as u64,
                            mtime_ns: r.get(5)?,
                            added_at: r.get(6)?,
                            hash: r
                                .get::<_, Option<String>>(7)?
                                .and_then(|h| h.strip_prefix("blake3:").map(str::to_string)),
                        },
                    },
                    r.get::<_, String>(8)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        let tracks = if hider.is_active() {
            let hidden = hidden_flags(
                &hider,
                &rows,
                |(t, _)| t.album_id.as_str(),
                |(_, s)| s.as_str(),
            );
            rows.into_iter()
                .zip(hidden)
                .filter_map(|((t, _), is_hidden)| (!is_hidden).then_some(t))
                .collect()
        } else {
            rows.into_iter().map(|(t, _)| t).collect()
        };
        Ok(Some(Catalog {
            library,
            root: a.root,
            hide_tracks,
            tracks,
        }))
    }

    /// The content of every Library file, hidden tracks' too, by hash. None
    /// without a Library folder, or while a file isn't hashed yet.
    pub fn content_hashes(&self) -> Result<Option<HashSet<String>>> {
        let conn = self.conn();
        if attached(&conn)?.is_none() {
            return Ok(None);
        }
        let hashes = conn
            .prepare(
                "SELECT CASE WHEN hash_size = size AND hash_mtime_ns = mtime_ns THEN hash END
                FROM lib.tracks",
            )?
            .query_map([], |r| {
                Ok(r.get::<_, Option<String>>(0)?
                    .and_then(|h| h.strip_prefix("blake3:").map(str::to_string)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(hashes)
    }

    /// Path -> (mtime, size, collection) for every indexed file.
    pub fn file_stats(&self) -> Result<HashMap<PathBuf, (i64, u64, Collection)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT path, mtime, size, collection FROM temp.indexed_tracks")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                (
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u64,
                    Collection::parse(&r.get::<_, String>(3)?),
                ),
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Nanosecond timestamps for incremental scanning, including old rows (-1).
    pub fn file_mtimes_ns(&self) -> Result<HashMap<PathBuf, i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT path, mtime_ns FROM temp.indexed_tracks")?;
        Ok(stmt
            .query_map([], |r| {
                Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Whether jobs captured together still belong to the attached Library.
    /// Generation changes are expected during a pass; identity/root changes
    /// mean its remaining reads cannot be published and should stop.
    pub(crate) fn hash_library_matches(&self, job: &HashJob) -> Result<bool> {
        let conn = self.conn();
        Ok(
            library_version(&conn)?.is_some_and(|v| v.id == job.library_id)
                && library_root(&conn)?.as_ref() == Some(&job.root),
        )
    }

    /// Missing or stale digests, read as one snapshot with their row leases.
    pub fn hash_jobs(&self) -> Result<Vec<HashJob>> {
        let conn = self.conn();
        let (Some(version), Some(root)) = (library_version(&conn)?, library_root(&conn)?) else {
            return Ok(Vec::new());
        };
        let mut stmt = conn.prepare("SELECT id, path, generation, size, mtime_ns FROM lib.tracks
            WHERE mtime_ns >= 0 AND (hash IS NULL OR hash_size IS NOT size OR hash_mtime_ns IS NOT mtime_ns)
            ORDER BY path")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(HashJob {
                    library_id: version.id.clone(),
                    root: root.clone(),
                    id: r.get(0)?,
                    path: root.join(r.get::<_, String>(1)?),
                    generation: r.get(2)?,
                    size: r.get::<_, i64>(3)? as u64,
                    mtime_ns: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Publish a batch only while each row still names the file hashed. A
    /// generation bump makes newly available digests visible to sync clients.
    pub fn store_hashes(&self, batch: &[(&HashJob, FileHash)]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let (Some(version), Some(root)) = (library_version(&tx)?, library_root(&tx)?) else {
            return Ok(0);
        };
        let mut count = 0;
        for (job, hash) in batch {
            if job.library_id != version.id
                || job.root != root
                || hash.size != job.size
                || hash.mtime_ns != job.mtime_ns
            {
                continue;
            }
            let Ok(meta) = job.path.metadata() else {
                continue;
            };
            if meta.len() != job.size || crate::hashes::mtime_ns(&meta).ok() != Some(job.mtime_ns) {
                continue;
            }
            count += tx.execute(
                "UPDATE lib.tracks SET hash = ?1, hash_size = ?2,
                hash_mtime_ns = ?3, content_generation = COALESCE(content_generation, generation),
                generation = ?4 WHERE id = ?5 AND path = ?6
                AND generation = ?7 AND size = ?2 AND mtime_ns = ?3",
                params![
                    hash.hash,
                    hash.size as i64,
                    hash.mtime_ns,
                    version.generation + 1,
                    job.id,
                    job.path
                        .strip_prefix(&root)
                        .map_err(|e| Error::Invalid(e.to_string()))?
                        .to_string_lossy(),
                    job.generation
                ],
            )?;
        }
        if count > 0 {
            bump(&tx, "lib", GENERATION)?;
        }
        tx.commit()?;
        if count > 0 {
            remember_library(&conn);
        }
        Ok(count)
    }

    /// Stored digests with the size and timestamp they cover, keyed by relative
    /// path. Consumers must still check disk metadata before serving a file.
    pub fn library_hashes(&self) -> Result<HashMap<PathBuf, FileHash>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT path, hash, hash_size, hash_mtime_ns FROM lib.tracks
            WHERE hash IS NOT NULL AND hash_size = size AND hash_mtime_ns = mtime_ns",
        )?;
        Ok(stmt
            .query_map([], |r| {
                Ok((
                    PathBuf::from(r.get::<_, String>(0)?),
                    FileHash {
                        hash: r.get(1)?,
                        size: r.get::<_, i64>(2)? as u64,
                        mtime_ns: r.get(3)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Store indexed files, each in its collection's database. Library files
    /// are stored relative to the folder they were found in, which must be
    /// the attached one: a scan of a folder Library setup has since moved
    /// away from leaves its files out. Each database that takes a row counts
    /// one change, which every row it took carries.
    pub fn upsert(&self, batch: &[IndexedFile]) -> Result<()> {
        self.write_rows(batch, &[], None, false)
    }

    /// [`upsert`](Self::upsert), after giving the Library tracks at each
    /// `moved` pair's first path the second (absolute paths, in the attached
    /// Library): a track moved keeps its row and id, and remembers the path
    /// it had (see [`moves_schema`]). Tracks can trade paths. A row already at
    /// a path a track moves to, for a file gone meanwhile, goes. With
    /// `batch_id`, the record of those moves (see [`Self::record_moves`])
    /// goes in the same transaction. For a tag save: the covers of albums
    /// left with no track (a new title is a new id) go too.
    pub fn upsert_moving(
        &self,
        batch: &[IndexedFile],
        moved: &[(PathBuf, PathBuf)],
        batch_id: Option<&str>,
    ) -> Result<()> {
        self.write_rows(batch, moved, batch_id, true)
    }

    fn write_rows(
        &self,
        batch: &[IndexedFile],
        moved: &[(PathBuf, PathBuf)],
        batch_id: Option<&str>,
        tidy_covers: bool,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let library = library_root(&tx)?;
        let mut attached: HashMap<&Path, bool> = HashMap::new();
        let inbox_next = generation(&tx, "main", INBOX_GENERATION)? + 1;
        let lib_next = generation(&tx, "lib", GENERATION)? + 1;
        let (mut inbox_wrote, mut lib_wrote) = (false, false);
        if !moved.is_empty() {
            let root = library.as_deref().ok_or(Error::NotFound)?;
            let rel = |p: &Path| -> Result<String> {
                Ok(p.strip_prefix(root)
                    .map_err(|_| {
                        Error::Invalid(format!("{} isn't in the Library folder", p.display()))
                    })?
                    .to_string_lossy()
                    .into_owned())
            };
            let pairs: Vec<(String, String)> = moved
                .iter()
                .map(|(from, to)| Ok((rel(from)?, rel(to)?)))
                .collect::<Result<_>>()?;
            // Imports' originals stay linked to their copies (see
            // `hide_copied` and `trash_copied`): each link found before any
            // is changed, so tracks trading paths keep their own.
            let mut links = Vec::new();
            for table in LINKED {
                let mut copied =
                    tx.prepare_cached(&format!("SELECT path FROM main.{table} WHERE copy = ?1"))?;
                for (from, to) in &pairs {
                    let from = root.join(from);
                    for original in
                        copied.query_map([from.to_string_lossy()], |r| r.get::<_, String>(0))?
                    {
                        links.push((table, original?, root.join(to)));
                    }
                }
            }
            // A link to a file gone from a path a copy moves to goes.
            for (_, to) in &pairs {
                unlink_copy(&tx, &root.join(to))?;
            }
            for (table, original, to) in links {
                tx.execute(
                    &format!("UPDATE main.{table} SET copy = ?1 WHERE path = ?2"),
                    params![to.to_string_lossy(), original],
                )?;
            }
            let leaving: HashSet<&str> = pairs.iter().map(|(f, _)| f.as_str()).collect();
            // Out of the way first, under paths no file has (a NUL can't be
            // in one), so tracks can trade paths.
            let mut aside = Vec::new();
            for (i, (from, _)) in pairs.iter().enumerate() {
                let tmp = format!("\0moving\0{i}");
                let id: Option<i64> = tx
                    .query_row(
                        "UPDATE lib.tracks SET path = ?1 WHERE path = ?2 RETURNING id",
                        params![tmp, from],
                        |r| r.get(0),
                    )
                    .optional()?;
                aside.push(id.map(|id| (id, tmp)));
            }
            for ((from, to), aside) in pairs.iter().zip(aside) {
                if !leaving.contains(to.as_str()) {
                    tx.execute("DELETE FROM lib.tracks WHERE path = ?1", [to])?;
                }
                let Some((id, tmp)) = aside else { continue };
                tx.execute(
                    "UPDATE lib.tracks SET path = ?1, generation = ?2 WHERE path = ?3",
                    params![to, lib_next, tmp],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO lib.moved_from (track_id, path) VALUES (?1, ?2)",
                    params![id, from],
                )?;
                tx.execute(
                    "DELETE FROM lib.moved_from WHERE track_id = ?1 AND path = ?2",
                    params![id, to],
                )?;
                lib_wrote = true;
            }
        }
        if let Some(id) = batch_id {
            tx.execute("DELETE FROM lib.moves WHERE batch = ?1", [id])?;
        }
        {
            let mut inbox = tx.prepare_cached(&upsert_sql(
                "main.tracks",
                &["path", "root", "album_dir", "collection"],
                &[],
            ))?;
            let mut lib = tx.prepare_cached(&upsert_sql(
                "lib.tracks",
                &["path", "album_dir"],
                &["added_at"],
            ))?;
            for (stat, album_id, album_dir, t) in batch {
                let title = t.title.clone().unwrap_or_else(|| {
                    stat.path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                });
                let artist = t.artist.clone().unwrap_or_else(|| "Unknown Artist".into());
                let album = t.album.clone().unwrap_or_else(|| {
                    album_dir
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                });
                let size = stat.size as i64;
                let duration = t.duration_ms as i64;
                let keys = t.tag_keys.join(",");
                let values = serde_json::to_string(&t.values).expect("tag values serialize");
                let generation = match stat.collection {
                    Collection::Inbox => inbox_next,
                    Collection::Library => lib_next,
                };
                let data: [&dyn ToSql; 23] = [
                    &stat.mtime,
                    &size,
                    album_id,
                    &title,
                    &artist,
                    &album,
                    &t.album_artist,
                    &t.track_no,
                    &t.track_total,
                    &t.disc_no,
                    &t.disc_total,
                    &t.year,
                    &t.genre,
                    &duration,
                    &t.sample_rate,
                    &t.bit_depth,
                    &t.channels,
                    &t.bitrate,
                    &t.format,
                    &keys,
                    &values,
                    &generation,
                    &stat.mtime_ns,
                ];
                debug_assert_eq!(data.len(), DATA_COLUMNS.len());
                match stat.collection {
                    Collection::Inbox => {
                        let path = stat.path.to_string_lossy();
                        let root = stat.root.to_string_lossy();
                        let dir = album_dir.to_string_lossy();
                        let head: [&dyn ToSql; 4] = [&path, &root, &dir, &"inbox"];
                        inbox.execute(params_from_iter(head.iter().chain(&data)))?;
                        inbox_wrote = true;
                    }
                    Collection::Library => {
                        let here = *attached.entry(stat.root.as_path()).or_insert_with(|| {
                            library.is_some() && stat.root.canonicalize().ok() == library
                        });
                        let (true, Ok(rel), Ok(rel_dir)) = (
                            here,
                            stat.path.strip_prefix(&stat.root),
                            album_dir.strip_prefix(&stat.root),
                        ) else {
                            tracing::debug!(path = %stat.path.display(), "not in the attached Library folder");
                            continue;
                        };
                        let path = rel.to_string_lossy();
                        let dir = rel_dir.to_string_lossy();
                        let head: [&dyn ToSql; 2] = [&path, &dir];
                        // An import's time replaces what a scan may have
                        // recorded; otherwise the first time recorded stays.
                        let added = stat.added.unwrap_or(stat.mtime);
                        let tail: [&dyn ToSql; 2] = [&added, &stat.added.is_some()];
                        lib.execute(params_from_iter(head.iter().chain(&data).chain(&tail)))?;
                        if let Some(hash) = &stat.hash
                            && hash.size == stat.size
                            && hash.mtime_ns == stat.mtime_ns
                        {
                            tx.execute(
                                "UPDATE lib.tracks SET hash = ?1, hash_size = ?2,
                                hash_mtime_ns = ?3 WHERE path = ?4",
                                params![hash.hash, hash.size as i64, hash.mtime_ns, path],
                            )?;
                        }
                        lib_wrote = true;
                    }
                }
            }
        }
        if inbox_wrote {
            put_setting(&tx, "main", INBOX_GENERATION, &inbox_next)?;
        }
        if lib_wrote {
            put_setting(&tx, "lib", GENERATION, &lib_next)?;
        }
        // Albums a save left with no track (a new title is a new id).
        if tidy_covers {
            tx.execute(
                "DELETE FROM covers WHERE album_id NOT IN (SELECT album_id FROM temp.indexed_tracks)",
                [],
            )?;
        }
        // Rows this reader wrote into an index a newer one filled: its
        // marker comes down to this reader, so the newer one reads them again.
        for (wrote, schema) in [(inbox_wrote, "main"), (lib_wrote, "lib")] {
            if wrote
                && get_setting::<u32>(&tx, schema, TAG_READER)?
                    .is_some_and(|r| r > crate::tags::READER)
            {
                put_setting(&tx, schema, TAG_READER, &crate::tags::READER)?;
            }
        }
        tx.commit()?;
        if lib_wrote {
            remember_library(&conn);
        }
        Ok(())
    }

    /// Forget files, from whichever database holds them. Each database
    /// that loses a row counts one change; the Library's records each file
    /// it lost as removed then (see `counter_schema`).
    pub fn remove_paths(&self, paths: &[PathBuf]) -> Result<()> {
        self.forget(paths, &[])
    }

    /// Undo imports: forget each link's copy, deleted from the Library
    /// folder, and show its original in the Inbox again (see
    /// [`Self::import_links`]).
    pub fn unimport(&self, links: &[ImportLink]) -> Result<()> {
        let (copies, originals): (Vec<PathBuf>, Vec<PathBuf>) = links
            .iter()
            .map(|l| (l.copy.clone(), l.original.clone()))
            .unzip();
        self.forget(&copies, &originals)
    }

    /// [`Self::remove_paths`], and show the Inbox files at `shown` again
    /// (see [`Self::hide_copied`]), in the same transaction.
    fn forget(&self, paths: &[PathBuf], shown: &[PathBuf]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let library = library_root(&tx)?;
        let (mut inbox_gone, mut lib_gone) = (0, 0);
        {
            let mut inbox = tx.prepare_cached("DELETE FROM main.tracks WHERE path = ?1")?;
            let mut lib = tx.prepare_cached("DELETE FROM lib.tracks WHERE path = ?1")?;
            let mut show = tx.prepare_cached("DELETE FROM main.hidden WHERE path = ?1")?;
            for p in paths {
                inbox_gone += inbox.execute([p.to_string_lossy()])?;
                if let Some(rel) = library.as_deref().and_then(|r| p.strip_prefix(r).ok()) {
                    lib_gone += lib.execute([rel.to_string_lossy()])?;
                    // A copy forgotten is no import's any more: a file put
                    // at its path later isn't one to undo.
                    unlink_copy(&tx, p)?;
                }
            }
            for p in shown {
                inbox_gone += show.execute([p.to_string_lossy()])?;
            }
        }
        if inbox_gone > 0 {
            bump(&tx, "main", INBOX_GENERATION)?;
        }
        if lib_gone > 0 {
            bump(&tx, "lib", GENERATION)?;
        }
        tx.execute(
            "DELETE FROM covers WHERE album_id NOT IN (SELECT album_id FROM temp.indexed_tracks)",
            [],
        )?;
        tx.commit()?;
        if lib_gone > 0 {
            remember_library(&conn);
        }
        Ok(())
    }

    /// Visible tracks of a collection, with what album listings need beyond `Track`.
    fn all_tracks(&self, collection: Collection) -> Result<Vec<TrackRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT * FROM {} WHERE {VISIBLE}",
            source(collection)
        ))?;
        let rows = stmt.query_map([], |r| {
            let (track, dir) = track_from_row(r)?;
            Ok(TrackRow {
                track,
                dir,
                added: r.get("added_at")?,
                values: r.get("tag_values")?,
                keys: r.get("tag_keys")?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn covers(&self) -> Result<HashMap<String, CoverRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT album_id, source, color, version FROM covers")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A bounded sample of visible albums for the folder-structure preview.
    pub fn preview_album_ids(&self, collection: Collection, limit: i64) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT album_id FROM {} WHERE {VISIBLE} ORDER BY album_id LIMIT ?1",
            source(collection)
        ))?;
        let rows = stmt.query_map([limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Albums of a collection. `sort_keys` are tag kinds whose album-wide
    /// value (what most tracks agree on) each album should carry;
    /// `filter_keys` are kinds whose every value, on any track, it should
    /// carry, with values that hold several split as `split` says. Albums with
    /// tracks missing any `required` kind are flagged for attention, after
    /// `autofill` fills what it can (as an import would). `art::ART` among
    /// them requires album art.
    pub fn albums(
        &self,
        collection: Collection,
        sort_keys: &[&str],
        filter_keys: &[&str],
        split: &Splitter,
        required: &[&str],
        autofill: Option<&Autofill>,
    ) -> Result<Vec<Album>> {
        let albums = self.albums_and_tracks(
            collection,
            sort_keys,
            filter_keys,
            split,
            required,
            autofill,
            None,
        )?;
        Ok(albums.into_iter().map(|(album, _)| album).collect())
    }

    /// Like [`Self::albums`], also evaluating conditional branches of
    /// `structure` so Needs attention includes branch-specific missing tags,
    /// and with each album's tracks in order, hidden ones left out.
    #[allow(clippy::too_many_arguments)]
    pub fn albums_and_tracks(
        &self,
        collection: Collection,
        sort_keys: &[&str],
        filter_keys: &[&str],
        split: &Splitter,
        required: &[&str],
        autofill: Option<&Autofill>,
        structure: Option<&crate::template::Template>,
    ) -> Result<Vec<(Album, Vec<Track>)>> {
        let mut rows = self.all_tracks(collection)?;
        let covers = self.covers()?;
        let conditional = structure.filter(|t| t.has_conditionals());
        // Only parse the stored values when a sort tab, filter, autofill or
        // conditional folder structure needs them.
        let needs_values = !sort_keys.is_empty()
            || filter_keys.iter().any(|k| !SUMMARY_FILTERS.contains(k))
            || (autofill.is_some() && !required.is_empty())
            || conditional.is_some();
        let values: Vec<HashMap<String, String>> = if needs_values {
            rows.iter()
                .map(|r| serde_json::from_str(&r.values).unwrap_or_default())
                .collect()
        } else {
            Vec::new()
        };
        let lib_setup = (collection == Collection::Library
            || filter_keys.contains(&crate::appearance::ATTENTION))
        .then(|| self.library_setup().ok())
        .flatten();
        if collection == Collection::Library
            && let Some(hider) = lib_setup
                .as_ref()
                .map(|s| s.rules.track_hider())
                .filter(|h| h.is_active())
        {
            let hidden = hidden_flags(
                &hider,
                &rows,
                |r| r.track.album_id.as_str(),
                |r| r.track.title.as_str(),
            );
            for (row, is_hidden) in rows.iter_mut().zip(hidden) {
                row.track.hidden = is_hidden;
            }
        }
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            groups.entry(r.track.album_id.as_str()).or_default().push(i);
        }
        let present: Vec<HashSet<&str>> =
            rows.iter().map(|r| r.keys.split(',').collect()).collect();
        let custom = if filter_keys.contains(&crate::appearance::ATTENTION) {
            lib_setup.map(|s| s.rules.custom_tags).unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut albums: Vec<(Album, Vec<usize>)> = groups
            .into_iter()
            .map(|(id, idx)| {
                let mut ts: Vec<&Track> = idx.iter().map(|i| &rows[*i].track).collect();
                // As `sort_tracks` sorts them, so the album's summary is the same.
                ts.sort_by_key(|t| {
                    (
                        t.disc_no.unwrap_or(1).max(1),
                        t.track_no.unwrap_or(u32::MAX),
                        t.rel_path.as_str(),
                    )
                });
                let visible_idx: Vec<usize> = idx
                    .iter()
                    .copied()
                    .filter(|&i| !rows[i].track.hidden)
                    .collect();
                let shown_idx: &[usize] = if visible_idx.is_empty() {
                    &idx
                } else {
                    &visible_idx
                };
                let added = album_added(collection, idx.iter().map(|i| rows[*i].added));
                let mut album = summarize(id, &ts, added, covers.get(id));
                for key in sort_keys {
                    let found = shown_idx
                        .iter()
                        .filter_map(|i| values[*i].get(*key).map(String::as_str));
                    if let Some(v) = consensus(found) {
                        album.sort_values.insert(key.to_string(), v.to_string());
                    }
                }
                if let Some(tmpl) = conditional {
                    album.attention = attention_with_structure(
                        &rows,
                        &idx,
                        &values,
                        &present,
                        album.has_cover,
                        required,
                        autofill,
                        split,
                        tmpl,
                    );
                } else if !required.is_empty() {
                    let mut have = after_autofill(&rows, &idx, &values, &present, autofill);
                    if album.has_cover {
                        for h in &mut have {
                            h.insert(crate::art::ART);
                        }
                    }
                    album.attention = attention(&have, required);
                }
                for key in filter_keys {
                    // Empty too: the page tells no value from a key not asked for.
                    let found = filter_values(
                        key,
                        &album,
                        shown_idx.iter().map(|i| &values[*i]),
                        split,
                        &custom,
                    );
                    album.filter_values.insert(key.to_string(), found);
                }
                (album, shown_idx.to_vec())
            })
            .collect();
        // The ID keeps two editions of an album in the same order each time.
        albums.sort_by(|(a, _), (b, _)| {
            (
                a.artist.to_lowercase(),
                a.year,
                a.title.to_lowercase(),
                &a.id,
            )
                .cmp(&(
                    b.artist.to_lowercase(),
                    b.year,
                    b.title.to_lowercase(),
                    &b.id,
                ))
        });
        let mut tracks: Vec<Option<Track>> = rows.into_iter().map(|r| Some(r.track)).collect();
        Ok(albums
            .into_iter()
            .map(|(album, shown)| {
                let mut shown: Vec<Track> =
                    shown.iter().filter_map(|i| tracks[*i].take()).collect();
                sort_tracks(&mut shown);
                (album, shown)
            })
            .collect())
    }

    /// Album IDs in `collection` with every word of `query` (whatever its
    /// case) on their visible tracks: in a title, artist, album, album artist,
    /// genre, path under the collection's folder, or indexed tag value. The
    /// words can be on different tracks, so that an artist and a title find an
    /// album of several artists.
    pub fn search_album_ids(&self, collection: Collection, query: &str) -> Result<HashSet<String>> {
        let query = query.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut rows = self.all_tracks(collection)?;
        if collection == Collection::Library {
            let hider = self.library_setup()?.rules.track_hider();
            let hidden = hidden_flags(
                &hider,
                &rows,
                |r| r.track.album_id.as_str(),
                |r| r.track.title.as_str(),
            );
            for (row, is_hidden) in rows.iter_mut().zip(hidden) {
                row.track.hidden = is_hidden;
            }
        }
        // The words not found yet, by album.
        let mut missing: HashMap<String, Vec<&str>> = HashMap::new();
        for r in rows.into_iter().filter(|r| !r.track.hidden) {
            let t = r.track;
            let missing = missing.entry(t.album_id).or_insert_with(|| words.clone());
            if missing.is_empty() {
                continue;
            }
            let values: HashMap<String, String> =
                serde_json::from_str(&r.values).unwrap_or_default();
            let mut texts = vec![t.album, t.title, t.artist, t.rel_path];
            texts.extend(t.album_artist.into_iter().chain(t.genre));
            texts.extend(values.into_values());
            let text = texts.join("\n").to_lowercase();
            missing.retain(|word| !text.contains(word));
        }
        missing.retain(|_, missing| missing.is_empty());
        Ok(missing.into_keys().collect())
    }

    /// The Inbox albums with a file in `dir` or under it, as the last scan
    /// found them: the albums an upload became, its disc folders and all,
    /// including one in a `CD1` folder, whose album is the folder above.
    pub fn inbox_albums_under(&self, dir: &Path) -> Result<Vec<String>> {
        let dir = dir.to_string_lossy();
        let dir = dir.trim_end_matches('/');
        // From `dir/` up to `dir0` ('0' follows '/'): the paths under it, as
        // a range of the path index.
        let (from, to) = (format!("{dir}/"), format!("{dir}0"));
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT album_id FROM main.tracks
                WHERE path >= ?1 AND path < ?2 AND {VISIBLE} ORDER BY album_id"
        ))?;
        let ids = stmt.query_map([&from, &to], |r| r.get(0))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    pub fn album(&self, id: &str) -> Result<Option<AlbumDetail>> {
        let (mut tracks, dir, added, version) = {
            let conn = self.conn();
            let mut stmt = conn.prepare(&format!(
                "SELECT * FROM temp.indexed_tracks WHERE album_id = ?1 AND {VISIBLE}"
            ))?;
            let mut dir = String::new();
            let mut added = Vec::new();
            let mut generations = Vec::new();
            let mut tracks = Vec::new();
            let mut rows = stmt.query([id])?;
            while let Some(r) = rows.next()? {
                let (t, d) = track_from_row(r)?;
                dir = d;
                added.push(r.get::<_, i64>("added_at")?);
                generations.push((t.id, r.get::<_, i64>("content_generation")?));
                tracks.push(t);
            }
            // Read with the tracks, so a Library attached meanwhile can't
            // pair its id with another's tracks.
            let library: Option<String> = match tracks.first() {
                Some(t) if t.collection == Collection::Library => {
                    get_setting(&conn, "lib", LIBRARY_ID)?
                }
                _ => None,
            };
            let version = album_version(generations, library.as_deref());
            (tracks, dir, added, version)
        };
        let Some(collection) = tracks.first().map(|t| t.collection) else {
            return Ok(None);
        };
        if collection == Collection::Library {
            let conn = self.conn();
            let mut moved = conn.prepare_cached(
                "SELECT m.path FROM lib.moved_from m JOIN temp.lib_root r
                 WHERE r.prefix = ?1 AND m.track_id = ?2 ORDER BY m.path",
            )?;
            for t in &mut tracks {
                let Some(public) = t.id.checked_neg() else {
                    continue;
                };
                t.moved_from = moved
                    .query_map([public / ID_SPAN, public % ID_SPAN], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
            }
        }
        sort_tracks(&mut tracks);
        if collection == Collection::Library {
            let hider = self.library_setup()?.rules.track_hider();
            let mask = hider.hidden_mask(tracks.iter().map(|t| t.title.as_str()));
            for (t, is_hidden) in tracks.iter_mut().zip(mask) {
                t.hidden = is_hidden;
            }
        }
        let cover: Option<CoverRow> = self
            .conn()
            .query_row(
                "SELECT source, color, version FROM covers WHERE album_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let refs: Vec<&Track> = tracks.iter().collect();
        let added = album_added(collection, added.into_iter());
        let album = summarize(id, &refs, added, cover.as_ref());
        // Not once the trash folder has been emptied of its originals.
        let undo_import = collection == Collection::Library
            && self.import_links(id)?.is_some_and(|links| {
                links
                    .iter()
                    .all(|l| l.trashed.as_ref().is_none_or(|t| t.path.is_file()))
            });
        let undo_save = match collection {
            Collection::Library => self.undoable_save(id)?,
            Collection::Inbox => None,
        };
        Ok(Some(AlbumDetail {
            album,
            dir,
            tracks,
            version,
            undo_import,
            undo_save,
        }))
    }

    /// The Inbox originals of Library album `album_id`'s tracks, when its
    /// import can be undone: every one of its tracks is the copy an import
    /// made of an Inbox file, either hidden and indexed there still (not
    /// shown again by Show hidden files), or put in the trash folder (which
    /// may have been emptied of it since). None otherwise.
    pub fn import_links(&self, album_id: &str) -> Result<Option<Vec<ImportLink>>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT t.path, h.path, i.album_id, x.original, x.album_id, x.path, x.root
             FROM temp.library_tracks t
                LEFT JOIN main.hidden h ON h.copy = t.path
                LEFT JOIN main.tracks i ON i.path = h.path
                LEFT JOIN main.trashed x ON x.copy = t.path
             WHERE t.album_id = ?1",
        )?;
        let rows = stmt.query_map([album_id], |r| {
            let copy = PathBuf::from(r.get::<_, String>(0)?);
            if let (Some(original), Some(inbox_album)) = (r.get::<_, Option<String>>(1)?, r.get(2)?)
            {
                return Ok(Some(ImportLink {
                    original: original.into(),
                    copy,
                    inbox_album,
                    trashed: None,
                }));
            }
            let Some(original) = r.get::<_, Option<String>>(3)? else {
                return Ok(None);
            };
            Ok(Some(ImportLink {
                original: original.into(),
                copy,
                inbox_album: r.get(4)?,
                trashed: Some(Trashed {
                    path: r.get::<_, String>(5)?.into(),
                    root: r.get::<_, String>(6)?.into(),
                }),
            }))
        })?;
        let mut links = Vec::new();
        for row in rows {
            let Some(link) = row? else {
                return Ok(None);
            };
            links.push(link);
        }
        Ok((!links.is_empty()).then_some(links))
    }

    /// Remember a save made at `now` (Unix milliseconds) that wrote or moved
    /// `files`, once they're indexed as it left them. Returns its id; None
    /// when it did nothing.
    #[cfg(unix)]
    pub fn record_save(&self, files: &[SavedFile], now: i64) -> Result<Option<i64>> {
        if files.is_empty() {
            return Ok(None);
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let root = library_root(&tx)?.ok_or(Error::NotFound)?;
        let rel = |p: &Path| -> Result<String> {
            let rel = p.strip_prefix(&root);
            let rel = rel.map_err(|e| Error::Invalid(e.to_string()))?;
            Ok(rel.to_string_lossy().into_owned())
        };
        let id: i64 = tx.query_row(
            "SELECT MAX(?1, (SELECT COALESCE(MAX(save_id), 0) + 1 FROM lib.saved_tracks))",
            [now],
            |r| r.get(0),
        )?;
        let mut recorded = 0;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO lib.saved_tracks (save_id, track_id, from_path, to_path, size,
                    mtime_ns, was_mtime_ns, head, run_from, run_len, tail)
                 SELECT ?1, id, ?2, path, size, mtime_ns, ?4, ?5, ?6, ?7, ?8
                    FROM lib.tracks WHERE path = ?3",
            )?;
            for f in files {
                let k = f.kept.as_ref();
                recorded += stmt.execute(params![
                    id,
                    rel(&f.from)?,
                    rel(&f.to)?,
                    k.map(|k| k.mtime_ns),
                    k.map(|k| &k.head),
                    k.map(|k| k.from as i64),
                    k.map(|k| k.len as i64),
                    k.map(|k| &k.tail),
                ])?;
            }
        }
        if recorded == 0 {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(id))
    }

    /// The last save of any of Library album `album_id`'s tracks, if it can
    /// be undone: all the tracks it wrote or moved are as it left them.
    pub fn undoable_save(&self, album_id: &str) -> Result<Option<Save>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT s.id, EXISTS (SELECT 1 FROM lib.saved_tracks
                    WHERE save_id = s.id AND was_mtime_ns IS NOT NULL)
             FROM (SELECT MAX(f.save_id) AS id FROM lib.saved_tracks f
                    JOIN lib.tracks t ON t.id = f.track_id WHERE t.album_id = ?1) s
             WHERE s.id IS NOT NULL AND {}",
            as_saved("s.id")
        ))?;
        Ok(stmt
            .query_row([album_id], |r| {
                let id: i64 = r.get(0)?;
                Ok(Save {
                    id,
                    saved_at: id / 1000,
                    wrote: r.get(1)?,
                })
            })
            .optional()?)
    }

    /// The tracks save `id` wrote or moved, by id. Refused when it's no
    /// longer kept, or any has changed since.
    #[cfg(unix)]
    pub fn saved_tracks(&self, id: i64) -> Result<Vec<SavedTrack>> {
        let conn = self.conn();
        let root = library_root(&conn)?.ok_or(Error::NotFound)?;
        let mut stmt = conn.prepare_cached(
            "SELECT r.prefix, f.track_id, from_path, to_path, was_mtime_ns, head, run_from,
                run_len, tail, size, mtime_ns FROM lib.saved_tracks f JOIN temp.lib_root r
             WHERE save_id = ?1 ORDER BY f.track_id",
        )?;
        let files = stmt
            .query_map([id], |r| {
                let kept = match r.get::<_, Option<i64>>(4)? {
                    Some(mtime_ns) => Some(crate::kept::Kept {
                        mtime_ns,
                        head: r.get(5)?,
                        from: r.get::<_, i64>(6)? as u64,
                        len: r.get::<_, i64>(7)? as u64,
                        tail: r.get(8)?,
                    }),
                    None => None,
                };
                let track = -(r.get::<_, i64>(0)? * ID_SPAN + r.get::<_, i64>(1)?);
                let file = SavedFile {
                    from: root.join(r.get::<_, String>(2)?),
                    to: root.join(r.get::<_, String>(3)?),
                    kept,
                };
                Ok(SavedTrack {
                    id: track,
                    file,
                    size: r.get::<_, i64>(9)? as u64,
                    mtime_ns: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if files.is_empty() {
            return Err(Error::Invalid(
                "This save can't be undone: it was undone already, or its files are gone or no longer kept.".into(),
            ));
        }
        let same: bool =
            conn.query_row(&format!("SELECT {}", as_saved("?1")), [id], |r| r.get(0))?;
        if !same {
            return Err(Error::Conflict(format!(
                "Files saved with {} have changed since, so that save wasn't undone.",
                files[0].file.to.display()
            )));
        }
        Ok(files)
    }

    /// Forget a save, undone.
    pub fn forget_save(&self, id: i64) -> Result<()> {
        self.conn()
            .execute("DELETE FROM lib.saved_tracks WHERE save_id = ?1", [id])?;
        Ok(())
    }

    /// Forget the saves made before `time` (Unix seconds): they can't be
    /// undone any more.
    pub fn forget_saves_before(&self, time: i64) -> Result<()> {
        self.conn().execute(
            "DELETE FROM lib.saved_tracks WHERE save_id < ?1 * 1000",
            [time],
        )?;
        Ok(())
    }

    /// The album most of `tracks` (ids, with their `rel_path`s) are in now
    /// (the earliest listed on a tie), counting those still indexed and
    /// shown under the same id and at the same path, or one a save moved
    /// them from: a database restored from an older copy can give a removed
    /// track's id to a new file. None
    /// when none of them is. An album's tracks can be found this way after
    /// an edit elsewhere has given it a new id, as a new title does.
    pub fn album_of_tracks(&self, tracks: &[(i64, String)]) -> Result<Option<String>> {
        let conn = self.conn();
        let mut inbox = conn.prepare_cached(&format!(
            "SELECT album_id, path, root FROM main.tracks WHERE id = ?1 AND {VISIBLE}"
        ))?;
        // A Library id names its prefix and row (see ID_SPAN), as in
        // track_root; its path is already relative to the Library folder.
        let mut lib = conn.prepare_cached(
            "SELECT t.album_id, t.path FROM lib.tracks t JOIN temp.lib_root r
             WHERE r.prefix = ?1 AND t.id = ?2",
        )?;
        // A save that moved a Library track kept its id (see moves_schema).
        let mut moved = conn.prepare_cached(
            "SELECT 1 FROM lib.moved_from m JOIN temp.lib_root r
             WHERE r.prefix = ?1 AND m.track_id = ?2 AND m.path = ?3",
        )?;
        let mut counts: Vec<(String, usize)> = Vec::new();
        for (id, path) in tracks {
            let found: Option<(String, String)> = if *id >= 0 {
                inbox
                    .query_row([id], |r| {
                        Ok((
                            r.get(0)?,
                            rel_path(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?),
                        ))
                    })
                    .optional()?
            } else {
                // No Library id is i64::MIN, which has no negation.
                let Some(public) = id.checked_neg() else {
                    continue;
                };
                let (prefix, row) = (public / ID_SPAN, public % ID_SPAN);
                let found: Option<(String, String)> = lib
                    .query_row([prefix, row], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                match found {
                    Some((album, at))
                        if at != *path && moved.exists(params![prefix, row, path])? =>
                    {
                        Some((album, path.clone()))
                    }
                    found => found,
                }
            };
            let Some((album, _)) = found.filter(|(_, at)| at == path) else {
                continue;
            };
            match counts.iter_mut().find(|(a, _)| *a == album) {
                Some((_, n)) => *n += 1,
                None => counts.push((album, 1)),
            }
        }
        Ok(counts
            .iter()
            .enumerate()
            .max_by_key(|(i, (_, n))| (*n, std::cmp::Reverse(*i)))
            .map(|(_, (album, _))| album.clone()))
    }

    /// Record the moves a save is about to make, as one batch (see
    /// [`moves_schema`]), before it makes any.
    pub fn record_moves(&self, batch: &str, moves: &[MoveRecord]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO lib.moves (batch, seq, from_path, staged, to_path, dev, ino)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for m in moves {
                insert.execute(params![
                    batch,
                    m.seq,
                    m.from,
                    m.staged,
                    m.to,
                    m.dev as i64,
                    m.ino as i64
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves recorded and not yet written to the index, by batch, each in
    /// the order recorded.
    pub fn recorded_moves(&self) -> Result<Vec<(String, Vec<MoveRecord>)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT batch, seq, from_path, staged, to_path, dev, ino FROM lib.moves
             ORDER BY batch, seq",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                MoveRecord {
                    seq: r.get(1)?,
                    from: r.get(2)?,
                    staged: r.get(3)?,
                    to: r.get(4)?,
                    dev: r.get::<_, i64>(5)? as u64,
                    ino: r.get::<_, i64>(6)? as u64,
                },
            ))
        })?;
        let mut batches: Vec<(String, Vec<MoveRecord>)> = Vec::new();
        for row in rows {
            let (batch, m) = row?;
            match batches.last_mut() {
                Some((b, ms)) if *b == batch => ms.push(m),
                _ => batches.push((batch, vec![m])),
            }
        }
        Ok(batches)
    }

    /// Record a copy a save is making (see [`PreparedCopy`]): a setting of
    /// its own, so a save of many files writes each once.
    pub fn record_copy(&self, copy: PreparedCopy) -> Result<()> {
        put_setting(
            &self.conn(),
            "main",
            &format!("{PREPARED_COPY}{}", copy.path),
            &copy,
        )
    }

    /// The copies recorded and not yet forgotten: a save's under way, or,
    /// before one starts (saves take turns), ones a stopped coversyncd left.
    pub fn recorded_copies(&self) -> Result<Vec<PreparedCopy>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT value FROM main.settings WHERE substr(key, 1, length(?1)) = ?1")?;
        let mut copies = Vec::new();
        for value in stmt.query_map([PREPARED_COPY], |r| r.get::<_, String>(0))? {
            if let Ok(copy) = serde_json::from_str(&value?) {
                copies.push(copy);
            }
        }
        Ok(copies)
    }

    /// Forget recorded copies, by path: in place, gone, or not the file
    /// they were.
    pub fn forget_copies(&self, paths: &[String]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM main.settings WHERE key = ?1")?;
            for path in paths {
                stmt.execute([format!("{PREPARED_COPY}{path}")])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget the covers of albums with no track left (a tag save's new
    /// title is a new id), as [`Self::upsert_moving`] does with its rows.
    pub fn forget_orphan_covers(&self) -> Result<()> {
        self.conn().execute(
            "DELETE FROM covers WHERE album_id NOT IN (SELECT album_id FROM temp.indexed_tracks)",
            [],
        )?;
        Ok(())
    }

    /// Forget recorded moves: `seqs` of `batch`, or all of it.
    pub fn forget_moves(&self, batch: &str, seqs: Option<&[i64]>) -> Result<()> {
        let conn = self.conn();
        match seqs {
            None => {
                conn.execute("DELETE FROM lib.moves WHERE batch = ?1", [batch])?;
            }
            Some(seqs) => {
                let mut stmt =
                    conn.prepare_cached("DELETE FROM lib.moves WHERE batch = ?1 AND seq = ?2")?;
                for seq in seqs {
                    stmt.execute(params![batch, seq])?;
                }
            }
        }
        Ok(())
    }

    /// The album a track is in now (found by its row, as in `track_root`).
    pub fn track_album(&self, id: i64) -> Result<Option<String>> {
        let conn = self.conn();
        if id >= 0 {
            return Ok(conn
                .query_row(
                    "SELECT album_id FROM main.tracks WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?);
        }
        let Some(public) = id.checked_neg() else {
            return Ok(None);
        };
        Ok(conn
            .query_row(
                "SELECT t.album_id FROM lib.tracks t JOIN temp.lib_root r
                 WHERE r.prefix = ?1 AND t.id = ?2",
                [public / ID_SPAN, public % ID_SPAN],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn track_path(&self, id: i64) -> Result<Option<PathBuf>> {
        Ok(self.track_root(id)?.map(|(path, _)| path))
    }

    /// A track's file and the folder it was found in.
    pub fn track_root(&self, id: i64) -> Result<Option<(PathBuf, PathBuf)>> {
        let conn = self.conn();
        let row = |r: &Row<'_>| {
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                PathBuf::from(r.get::<_, String>(1)?),
            ))
        };
        if id >= 0 {
            return Ok(conn
                .query_row(
                    "SELECT path, root FROM main.tracks WHERE id = ?1",
                    [id],
                    row,
                )
                .optional()?);
        }
        // A Library id names its Library's prefix and the stored row (see
        // ID_SPAN); one from another Library names nothing here, nor does
        // i64::MIN, which no Library id is.
        let Some(public) = id.checked_neg() else {
            return Ok(None);
        };
        let (prefix, row_id) = (public / ID_SPAN, public % ID_SPAN);
        Ok(conn
            .query_row(
                "SELECT r.root || '/' || t.path, r.root FROM lib.tracks t JOIN temp.lib_root r
                 WHERE r.prefix = ?1 AND t.id = ?2",
                [prefix, row_id],
                row,
            )
            .optional()?)
    }

    pub fn album_track_ids(&self, album_id: &str) -> Result<Vec<i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM temp.indexed_tracks WHERE album_id = ?1 AND {VISIBLE}"
        ))?;
        let rows = stmt.query_map([album_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Albums whose cover data is missing or stale.
    pub fn cover_jobs(&self) -> Result<Vec<CoverJob>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT t.album_id, t.album_dir, MIN(t.path),
                    MAX(t.mtime) || ':' || COUNT(*)
                        -- Album ids survive a move (of the Library, or of
                        -- files a save or a rename elsewhere moved, which
                        -- keeps their times); the cover's paths don't, and
                        -- files that trade names keep the paths' set too,
                        -- but not the rows' content generations.
                        || ':' || MIN(t.path)
                        || ':' || MAX(t.content_generation) AS sig,
                    c.signature
             FROM temp.indexed_tracks t LEFT JOIN covers c ON c.album_id = t.album_id
             GROUP BY t.album_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                CoverJob {
                    album_id: r.get(0)?,
                    album_dir: PathBuf::from(r.get::<_, String>(1)?),
                    first_track: PathBuf::from(r.get::<_, String>(2)?),
                    signature: r.get(3)?,
                },
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        let mut jobs = Vec::new();
        for row in rows {
            let (job, existing) = row?;
            if existing.as_deref() != Some(job.signature.as_str()) {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    /// What the cover pass found for an album (nothing, if it has no art).
    #[cfg(feature = "server")]
    pub fn set_cover(&self, album_id: &str, cover: Option<&Cover>, signature: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO covers (album_id, source, color, version, signature)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (album_id) DO UPDATE SET source = excluded.source,
                color = excluded.color, version = excluded.version, signature = excluded.signature",
            params![
                album_id,
                cover.map(|c| c.source.encode()),
                cover.map(|c| c.color.as_str()),
                cover.map(|c| c.version.as_str()),
                signature
            ],
        )?;
        Ok(())
    }

    /// An album's art changed after the cover pass looked: record its version.
    pub fn set_cover_version(&self, album_id: &str, version: &str, color: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE covers SET version = ?2, color = ?3 WHERE album_id = ?1",
            params![album_id, version, color],
        )?;
        Ok(())
    }

    /// An album's cover source and recorded version, if the cover pass has looked.
    pub fn cover(&self, album_id: &str) -> Result<Option<(Option<CoverSource>, Option<String>)>> {
        let row: Option<(Option<String>, Option<String>)> = self
            .conn()
            .query_row(
                "SELECT source, version FROM covers WHERE album_id = ?1",
                [album_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(source, version)| (source.as_deref().and_then(CoverSource::decode), version)))
    }

    /// Whether the Library folder may have files its index lacks: from the
    /// start of a new index's first scan until one has read every folder.
    /// Kept in the Library's database, as a scan can be cut short.
    pub fn partly_indexed(&self) -> Result<bool> {
        Ok(get_setting(&self.conn(), "lib", PARTLY_INDEXED)?.unwrap_or(false))
    }

    pub fn set_partly_indexed(&self, partly: bool) -> Result<()> {
        put_setting(&self.conn(), "lib", PARTLY_INDEXED, &partly)
    }

    /// The tag reader `collection`'s index was last filled by (see
    /// [`crate::tags::READER`]); 0 before one was kept. The Inbox's is kept
    /// in the local database, the Library's in its own (which can be
    /// another's, a folder switched to; one started here starts current).
    pub fn tag_reader(&self, collection: Collection) -> Result<u32> {
        Ok(get_setting(&self.conn(), reader_schema(collection), TAG_READER)?.unwrap_or(0))
    }

    pub fn set_tag_reader(&self, collection: Collection, reader: u32) -> Result<()> {
        put_setting(&self.conn(), reader_schema(collection), TAG_READER, &reader)
    }

    /// Sorted custom tag ids `collection`'s index was last filled with.
    pub fn custom_tag_reader(&self, collection: Collection) -> Result<String> {
        Ok(
            get_setting(&self.conn(), reader_schema(collection), CUSTOM_TAG_READER)?
                .unwrap_or_default(),
        )
    }

    pub fn set_custom_tag_reader(&self, collection: Collection, sig: &str) -> Result<()> {
        put_setting(
            &self.conn(),
            reader_schema(collection),
            CUSTOM_TAG_READER,
            &sig,
        )
    }

    /// A setting of this installation, kept in the local database.
    fn setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        get_setting(&self.conn(), "main", key)
    }

    fn put_setting<T: serde::Serialize>(&self, key: &str, value: &T) -> Result<()> {
        put_setting(&self.conn(), "main", key, value)
    }

    /// Library setup: the folder from the local database, everything else
    /// from the Library's own database once one is attached (the local
    /// database keeps a copy for while none is).
    pub fn library_setup(&self) -> Result<LibrarySetup> {
        library_setup_on(&self.conn())
    }

    /// Save Library setup. Pointing it at another folder that already holds
    /// a coversync Library opens that Library with its own rules, which
    /// replace the ones given; the saved setup is returned. Like
    /// [`Library::refresh_library`], run it exclusively with scans, imports
    /// and tag writes.
    pub fn set_library_setup(&self, setup: LibrarySetup) -> Result<LibrarySetup> {
        let setup = setup.normalize()?;
        {
            let conn = self.conn();
            let before: Option<LibrarySetup> = get_setting(&conn, "main", "library_setup")?;
            put_setting(&conn, "main", "library_setup", &setup)?;
            let target = existing_dir(setup.folder.as_deref());
            let open = attached(&conn)?.filter(|a| a.stored).map(|a| a.root);
            if target.is_some() && open == target {
                put_setting(&conn, "lib", "library_setup", &own_setup(&setup))?;
            } else if before.is_some_and(|b| b.folder == setup.folder) {
                // The same folder, with its database not open (the disk is
                // away, say): these edits win over its rules once it is.
                put_setting(&conn, "main", PENDING, &true)?;
            } else {
                // Another folder: a Library already there keeps its own rules.
                conn.execute("DELETE FROM main.settings WHERE key = ?1", [PENDING])?;
            }
        }
        self.refresh_library()?;
        self.library_setup()
    }

    pub fn appearance(&self) -> Result<AppearanceSetup> {
        let custom = self
            .library_setup()
            .map(|s| s.rules.custom_tags)
            .unwrap_or_default();
        // Tabs saved by another build (or for a custom tag since removed) are dropped.
        let saved: Option<AppearanceSetup> = self.setting("appearance")?;
        Ok(saved
            .and_then(|s| s.prune_unknown(&custom).normalize_with_custom(&custom).ok())
            .unwrap_or_default())
    }

    pub fn set_appearance(&self, setup: AppearanceSetup) -> Result<AppearanceSetup> {
        let custom = self.library_setup()?.rules.custom_tags;
        let setup = setup.normalize_with_custom(&custom)?;
        self.put_setting("appearance", &setup)?;
        Ok(setup)
    }

    pub fn inbox_setup(&self) -> Result<InboxSetup> {
        Ok(self.setting("inbox_setup")?.unwrap_or_default())
    }

    /// The AcoustID application API key smart suggestions use, if one is set.
    pub fn acoustid_key(&self) -> Result<Option<String>> {
        self.setting("acoustid_key")
    }

    pub fn set_acoustid_key(&self, key: Option<&str>) -> Result<()> {
        match key {
            Some(k) => self.put_setting("acoustid_key", &k),
            None => {
                self.conn()
                    .execute("DELETE FROM settings WHERE key = 'acoustid_key'", [])?;
                Ok(())
            }
        }
    }

    pub fn set_inbox_setup(&self, setup: InboxSetup) -> Result<InboxSetup> {
        self.put_setting("inbox_setup", &setup)?;
        Ok(setup)
    }

    pub fn sync_setup(&self) -> Result<SyncSetup> {
        Ok(self.setting("sync_setup")?.unwrap_or_default())
    }

    pub fn set_sync_setup(&self, setup: SyncSetup) -> Result<SyncSetup> {
        self.put_setting("sync_setup", &setup)?;
        Ok(setup)
    }

    /// Hide the Inbox originals an import copied into the Library, each
    /// linked to its copy (an absolute path in the attached Library folder)
    /// for [`Self::import_links`]. Hiding any counts as a change to the Inbox.
    pub fn hide_copied(&self, copied: &[(PathBuf, PathBuf)], now: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut hidden = 0;
        {
            // A copy is one original's: another's link to its path is stale.
            let mut unlink =
                tx.prepare_cached("UPDATE hidden SET copy = NULL WHERE copy = ?1 AND path <> ?2")?;
            let mut unlink_trashed =
                tx.prepare_cached("UPDATE trashed SET copy = NULL WHERE copy = ?1")?;
            let mut stmt = tx.prepare_cached(HIDE)?;
            for (original, copy) in copied {
                unlink.execute([copy.to_string_lossy(), original.to_string_lossy()])?;
                unlink_trashed.execute([copy.to_string_lossy()])?;
                hidden += stmt.execute(params![
                    original.to_string_lossy(),
                    now,
                    copy.to_string_lossy()
                ])?;
            }
        }
        if hidden > 0 {
            bump(&tx, "main", INBOX_GENERATION)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget the Inbox originals a Move import put in the trash folder, and
    /// keep where each went, linked to its copy, for [`Self::import_links`].
    pub fn trash_copied(&self, links: &[ImportLink]) -> Result<()> {
        let originals: Vec<PathBuf> = links.iter().map(|l| l.original.clone()).collect();
        self.remove_paths(&originals)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO trashed (path, original, root, album_id, copy)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for l in links {
                let Some(t) = &l.trashed else { continue };
                unlink_copy(&tx, &l.copy)?;
                stmt.execute(params![
                    t.path.to_string_lossy(),
                    l.original.to_string_lossy(),
                    t.root.to_string_lossy(),
                    l.inbox_album,
                    l.copy.to_string_lossy()
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The originals of `links`, back in the Inbox from the trash folder:
    /// hidden there, each linked to its copy, as a Copy import leaves them.
    pub fn restore_trashed(&self, links: &[ImportLink], now: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut hide = tx.prepare_cached(HIDE)?;
            let mut forget = tx.prepare_cached("DELETE FROM trashed WHERE path = ?1")?;
            for l in links {
                let Some(t) = &l.trashed else { continue };
                forget.execute([t.path.to_string_lossy()])?;
                hide.execute(params![
                    l.original.to_string_lossy(),
                    now,
                    l.copy.to_string_lossy()
                ])?;
            }
        }
        bump(&tx, "main", INBOX_GENERATION)?;
        tx.commit()?;
        Ok(())
    }

    /// Forget the originals that were in `emptied`, albums gone from the
    /// trash folder: their imports can't be undone any more.
    pub fn forget_trashed(&self, emptied: &[PathBuf]) -> Result<()> {
        let conn = self.conn();
        for entry in emptied {
            conn.execute(
                "DELETE FROM trashed WHERE substr(path, 1, length(?1) + 1) = ?1 || '/'",
                [entry.to_string_lossy()],
            )?;
        }
        Ok(())
    }

    pub fn hidden_stats(&self) -> Result<HiddenStats> {
        let conn = self.conn();
        Ok(conn.query_row(
            "SELECT (SELECT COUNT(*) FROM hidden),
                    (SELECT COUNT(DISTINCT t.album_id) FROM main.tracks t JOIN hidden h ON h.path = t.path)",
            [],
            |r| Ok(HiddenStats { files: r.get(0)?, albums: r.get(1)? }),
        )?)
    }

    /// Show every hidden file in the Inbox again. Returns how many were hidden.
    pub fn unhide_all(&self) -> Result<u32> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let shown = tx.execute("DELETE FROM hidden", [])?;
        if shown > 0 {
            bump(&tx, "main", INBOX_GENERATION)?;
        }
        tx.commit()?;
        Ok(shown as u32)
    }

    /// How many tracks and whole albums have each rule tag kind.
    /// How common each kind is in the Inbox, counting what `autofill` would
    /// fill in on import.
    /// Inbox tracks with a value longer than its limit in `limits` (kind,
    /// characters), as (album id, track id), the most shortened first.
    pub fn overlong(&self, limits: &[(String, usize)]) -> Result<Vec<(String, i64)>> {
        let mut out: Vec<(usize, String, i64)> = self
            .all_tracks(Collection::Inbox)?
            .into_iter()
            .filter_map(|r| {
                let values: HashMap<String, String> =
                    serde_json::from_str(&r.values).unwrap_or_default();
                let cut: usize = limits
                    .iter()
                    .filter_map(|(kind, max)| {
                        let len = values.get(kind.as_str())?.trim().chars().count();
                        Some(len.saturating_sub(*max))
                    })
                    .sum();
                (cut > 0).then_some((cut, r.track.album_id, r.track.id))
            })
            .collect();
        out.sort_by_key(|(cut, _, _)| std::cmp::Reverse(*cut));
        Ok(out
            .into_iter()
            .map(|(_, album, track)| (album, track))
            .collect())
    }

    /// Check indexed Library and Inbox albums against `template` (with optional
    /// `collection_override` for preview scenarios). Returns
    /// `Some((album_count, sample_title, sample_folders))` when any album whose
    /// album-wide tags agree would still scatter into multiple `scan::album_dir`
    /// folders.
    pub fn splitting_albums(
        &self,
        template: &crate::template::Template,
        collection_override: Option<&str>,
    ) -> Result<Option<(usize, String, usize)>> {
        if !template.folders_can_vary_within_album() {
            return Ok(None);
        }
        let mut splitting = 0usize;
        let mut sample: Option<(String, usize)> = None;
        for col in [Collection::Library, Collection::Inbox] {
            let rows = self.all_tracks(col)?;
            type Seen = (
                String,
                std::collections::BTreeSet<PathBuf>,
                Vec<HashMap<String, String>>,
            );
            let mut by_album: std::collections::BTreeMap<String, Seen> =
                std::collections::BTreeMap::new();
            for r in rows {
                let mut values: HashMap<String, String> =
                    serde_json::from_str(&r.values).unwrap_or_default();
                if let Some(ov) = collection_override {
                    let ov = ov.trim();
                    if ov.is_empty() {
                        values.remove(rules::COLLECTION);
                    } else {
                        values.insert(rules::COLLECTION.to_string(), ov.to_string());
                    }
                }
                let ext = Path::new(&r.track.rel_path)
                    .extension()
                    .map(|e| e.to_string_lossy())
                    .unwrap_or_default();
                let Ok(dest) = template.render(&values, &ext) else {
                    continue;
                };
                let entry = by_album.entry(r.track.album_id).or_insert_with(|| {
                    (r.track.album, std::collections::BTreeSet::new(), Vec::new())
                });
                entry.1.insert(crate::scan::album_dir(&dest));
                entry.2.push(values);
            }
            for (_, (title, dirs, values)) in by_album {
                // Album-wide tags that disagree are a tag problem, which import reports itself.
                if dirs.len() > 1
                    && template
                        .disagreeing(&values.iter().collect::<Vec<_>>())
                        .is_empty()
                {
                    splitting += 1;
                    if sample.is_none() {
                        sample = Some((title, dirs.len()));
                    }
                }
            }
        }
        Ok(sample.map(|(title, folders)| (splitting, title, folders)))
    }

    /// Distinct non-empty values currently used in the Library for each
    /// configured custom tag, sorted case-insensitively.
    pub fn custom_tag_values(&self) -> Result<BTreeMap<String, Vec<String>>> {
        let custom = self.library_setup()?.rules.custom_tags;
        if custom.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut seen: BTreeMap<String, BTreeSet<String>> = custom
            .iter()
            .map(|c| (c.id.clone(), BTreeSet::new()))
            .collect();
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT tag_values FROM {} WHERE {VISIBLE} AND tag_values != '' AND tag_values != '{{}}'",
            source(Collection::Library)
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let raw_json: String = row.get(0)?;
            let values: HashMap<String, String> =
                serde_json::from_str(&raw_json).unwrap_or_default();
            for (id, set) in &mut seen {
                if let Some(raw) = values.get(id) {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        set.insert(trimmed.to_string());
                    }
                }
            }
        }
        Ok(seen
            .into_iter()
            .map(|(id, set)| {
                let mut list: Vec<String> = set.into_iter().collect();
                list.sort_by_cached_key(|s| (s.to_lowercase(), s.clone()));
                (id, list)
            })
            .collect())
    }

    pub fn tag_coverage(&self, autofill: Option<&Autofill>) -> Result<TagCoverage> {
        let custom = self.library_setup()?.rules.custom_tags;
        let all_kinds = rules::all_kinds(&custom);
        let rows = self.all_tracks(Collection::Inbox)?;
        let values: Vec<HashMap<String, String>> = if autofill.is_some() {
            rows.iter()
                .map(|r| serde_json::from_str(&r.values).unwrap_or_default())
                .collect()
        } else {
            Vec::new()
        };
        let present: Vec<HashSet<&str>> =
            rows.iter().map(|r| r.keys.split(',').collect()).collect();
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            groups.entry(r.track.album_id.as_str()).or_default().push(i);
        }
        let index: HashMap<&str, usize> = all_kinds
            .iter()
            .enumerate()
            .map(|(i, k)| (k.id.as_str(), i))
            .collect();
        let n = all_kinds.len();
        let mut track_counts = vec![0u32; n];
        // Per album: how many tracks it has, and per kind how many have it.
        let mut albums: HashMap<String, (u32, Vec<u32>)> = HashMap::new();
        for (album_id, idx) in &groups {
            let album = albums
                .entry(album_id.to_string())
                .or_insert_with(|| (0, vec![0; n]));
            for have in after_autofill(&rows, idx, &values, &present, autofill) {
                album.0 += 1;
                for i in have.iter().filter_map(|k| index.get(k)) {
                    track_counts[*i] += 1;
                    album.1[*i] += 1;
                }
            }
        }
        let covers = self.covers()?;
        let without_art = groups
            .keys()
            .filter(|id| covers.get(**id).is_none_or(|c| c.0.is_none()))
            .count() as u32;
        let mut album_counts = vec![0u32; n];
        let album_kinds = albums
            .into_iter()
            .map(|(id, (tracks, per_kind))| {
                let complete: Vec<u16> = (0..n)
                    .filter(|i| per_kind[*i] == tracks)
                    .map(|i| i as u16)
                    .collect();
                for i in &complete {
                    album_counts[*i as usize] += 1;
                }
                (id, complete)
            })
            .collect::<HashMap<_, _>>();
        Ok(TagCoverage {
            tracks: rows.len() as u32,
            albums: album_kinds.len() as u32,
            kinds: all_kinds
                .into_iter()
                .enumerate()
                .map(|(i, k)| KindCoverage {
                    id: k.id,
                    tracks: track_counts[i],
                    albums: album_counts[i],
                })
                .collect(),
            album_kinds,
            without_art,
        })
    }

    pub fn cover_source(&self, album_id: &str) -> Result<Option<CoverSource>> {
        let conn = self.conn();
        let s: Option<Option<String>> = conn
            .query_row(
                "SELECT source FROM covers WHERE album_id = ?1",
                [album_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(s.flatten().as_deref().and_then(CoverSource::decode))
    }

    /// Every album's art as the cover pass last found it: where it is, and
    /// its version (a digest of the art). Albums without art are left out.
    pub fn cover_versions(&self) -> Result<HashMap<String, (CoverSource, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT album_id, source, version FROM covers
             WHERE source IS NOT NULL AND version IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut covers = HashMap::new();
        for row in rows {
            let (album, source, version) = row?;
            if let Some(source) = CoverSource::decode(&source) {
                covers.insert(album, (source, version));
            }
        }
        Ok(covers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Rules;
    use crate::tags::TrackTags;

    fn temp_db(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("coversync-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("library.sqlite3")
    }

    fn file(path: &str, album: &str, keys: &[&'static str]) -> IndexedFile {
        let stat = FileStat {
            mtime_ns: -1,
            hash: None,
            path: path.into(),
            root: "/m".into(),
            mtime: 1,
            size: 1,
            collection: Collection::Inbox,
            added: None,
        };
        let tags = TrackTags {
            tag_keys: keys.iter().map(|k| (*k).to_string()).collect(),
            format: "FLAC".into(),
            ..Default::default()
        };
        (stat, album.into(), PathBuf::from("/m/a"), tags)
    }

    #[cfg(feature = "server")]
    fn found(source: CoverSource, version: &str) -> Cover {
        Cover {
            source,
            color: "#000000".into(),
            version: version.into(),
        }
    }

    #[test]
    fn migrating_v0_marks_rows_for_rescan() {
        let path = temp_db("migrate");
        let conn = Connection::open(&path).unwrap();
        // The v0 table had neither tag_keys nor collection, and gave out
        // ids without AUTOINCREMENT; there was no record of Libraries seen.
        let schema = local_schema();
        let v0 = schema[..schema.find("-- The highest change counter").unwrap()]
            .replace(" AUTOINCREMENT", "")
            .replace(",\n    tag_keys     TEXT NOT NULL DEFAULT ''", "")
            .replace(",\n    collection   TEXT NOT NULL DEFAULT 'inbox'", "")
            .replace(",\n    tag_values   TEXT NOT NULL DEFAULT '{}'", "")
            .replace(
                ",\n    -- The Inbox's change counter when the row was last written (see GENERATION).\n    generation   INTEGER NOT NULL DEFAULT 0",
                "",
            )
            .replace(
                ",\n    -- Modification time in nanoseconds; -1 when unknown.\n    mtime_ns     INTEGER NOT NULL DEFAULT -1",
                "",
            );
        assert!(
            !v0.contains("tag_keys")
                && !v0.contains("collection")
                && !v0.contains("tag_values")
                && !v0.contains("generation")
                && !v0.contains("mtime_ns")
                && !v0.contains("AUTOINCREMENT")
        );
        conn.execute_batch(&v0).unwrap();
        conn.execute(
            "INSERT INTO tracks (path, root, mtime, size, album_id, album_dir, title, artist, album,
                duration_ms, format) VALUES ('/m/a/1.flac', '/m', 5, 1, 'a', '/m/a', 't', 'a', 'b', 0, 'FLAC')",
            [],
        )
        .unwrap();
        drop(conn);
        let lib = Library::open(&path).unwrap();
        let stats = lib.file_stats().unwrap();
        let row = stats[Path::new("/m/a/1.flac")];
        assert_eq!((row.0, row.2), (-1, Collection::Inbox));
        let version: i64 = lib
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 9);
        // The Inbox's counter starts with the rows already there.
        assert_eq!(lib.index_versions().unwrap().inbox.generation, 0);
        let generation: i64 = lib
            .conn()
            .query_row("SELECT generation FROM main.tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(generation, 0);
        lib.upsert(&[file("/m/a/1.flac", "a", &[])]).unwrap();
        assert_eq!(lib.index_versions().unwrap().inbox.generation, 1);
    }

    #[test]
    fn migrating_v4_versions_covers_on_the_next_cover_pass() {
        let path = temp_db("migratecovers");
        let conn = Connection::open(&path).unwrap();
        let v4 = local_schema().replace(",\n    version   TEXT", "");
        assert!(!v4.contains("version   TEXT"));
        conn.execute_batch(&v4).unwrap();
        conn.execute_batch(
            "INSERT INTO covers (album_id, source, color, signature)
                 VALUES ('a', 'file:/m/a/cover.jpg', '#000000', '5:1');
             PRAGMA user_version = 4;",
        )
        .unwrap();
        drop(conn);
        let lib = Library::open(&path).unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[])]).unwrap();
        // The cover row stays, unversioned, and its album is looked at again.
        assert_eq!(lib.cover("a").unwrap().unwrap().1, None);
        assert_eq!(lib.cover_jobs().unwrap().len(), 1);
    }

    #[test]
    fn albums_carry_requested_sort_values() {
        let lib = Library::open(&temp_db("sortvalues")).unwrap();
        let mut a = file("/m/a/1.flac", "a", &["label"]);
        a.3.values.insert("label".into(), "Maltine".into());
        let mut b = file("/m/a/2.flac", "a", &["label"]);
        b.3.values.insert("label".into(), "Maltine".into());
        let c = file("/m/b/1.flac", "b", &[]);
        lib.upsert(&[a, b, c]).unwrap();
        let albums = lib
            .albums(
                Collection::Inbox,
                &["label"],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        let get = |id: &str| albums.iter().find(|x| x.id == id).unwrap();
        assert_eq!(
            get("a").sort_values.get("label").map(String::as_str),
            Some("Maltine")
        );
        assert!(get("b").sort_values.is_empty());
        assert!(
            lib.albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
                .unwrap()
                .iter()
                .all(|x| x.sort_values.is_empty())
        );
    }

    #[test]
    fn albums_carry_every_filter_value() {
        let lib = Library::open(&temp_db("filtervalues")).unwrap();
        let mut a = file("/m/a/1.flac", "a", &["genre", "artist"]);
        a.3.values.insert("genre".into(), "Rock; Pop".into());
        a.3.values.insert("artist".into(), "Kano".into());
        a.3.artist = Some("Kano".into());
        a.3.year = Some(2003);
        let mut b = file("/m/a/2.flac", "a", &["genre", "artist"]);
        b.3.values.insert("genre".into(), "Pop;Jazz;".into());
        b.3.values.insert("artist".into(), "Guest".into());
        b.3.artist = Some("Kano".into());
        b.3.year = Some(2005);
        let c = file("/m/b/1.flac", "b", &[]);
        let mut d = file("/m/d/1.flac", "d", &["genre", "artist"]);
        d.3.values.insert("genre".into(), "Pop feat. Jazz".into());
        d.3.values.insert("artist".into(), "Ado feat. Eve".into());
        d.3.artist = Some("Ado feat. Eve".into());
        lib.upsert(&[a, b, c, d]).unwrap();
        let keys = ["genre", "artist", "album_artist", "date"];
        let split = Splitter::new(";", &["feat.".to_string()]);
        let albums = lib
            .albums(Collection::Inbox, &[], &keys, &split, &[], None)
            .unwrap();
        let get = |id: &str| &albums.iter().find(|x| x.id == id).unwrap().filter_values;
        let values = |id: &str, key: &str| get(id).get(key).cloned().unwrap_or_default();
        // Every track's values, split at the separator, without repeats.
        assert_eq!(values("a", "genre"), ["Rock", "Pop", "Jazz"]);
        assert_eq!(values("a", "artist"), ["Kano", "Guest"]);
        // Album artist and year are the ones the grid shows.
        assert_eq!(values("a", "album_artist"), ["Kano"]);
        assert_eq!(values("a", "date"), ["2003"]);
        // An untagged album only has the artist the grid shows for it; the
        // other keys asked for are there, empty.
        assert_eq!(values("b", "album_artist"), ["Unknown Artist"]);
        for key in ["genre", "artist", "date"] {
            assert!(get("b")[key].is_empty(), "{key}");
        }
        // Names are split at the phrases too; other tags only at the separator.
        assert_eq!(values("d", "artist"), ["Ado", "Eve"]);
        assert_eq!(values("d", "album_artist"), ["Ado", "Eve"]);
        assert_eq!(values("d", "genre"), ["Pop feat. Jazz"]);
        // Another separator leaves the values whole.
        let whole = lib
            .albums(
                Collection::Inbox,
                &[],
                &["genre"],
                &Splitter::new(" / ", &[]),
                &[],
                None,
            )
            .unwrap();
        let a = whole.iter().find(|x| x.id == "a").unwrap();
        assert_eq!(a.filter_values["genre"], ["Rock; Pop", "Pop;Jazz;"]);
    }

    #[test]
    fn albums_missing_required_tags_need_attention() {
        let lib = Library::open(&temp_db("attention")).unwrap();
        lib.upsert(&[
            file("/m/a/1.flac", "a", &["title", "genre"]),
            file("/m/a/2.flac", "a", &["title"]),
            file("/m/b/1.flac", "b", &["title", "genre"]),
        ])
        .unwrap();
        let albums = lib
            .albums(
                Collection::Inbox,
                &[],
                &[],
                &Splitter::default(),
                &["title", "genre"],
                None,
            )
            .unwrap();
        let get = |id: &str| {
            albums
                .iter()
                .find(|x| x.id == id)
                .unwrap()
                .attention
                .clone()
        };
        assert_eq!(
            get("a"),
            Some(Attention {
                missing: vec!["genre".into()],
                tracks: 1
            })
        );
        assert_eq!(get("b"), None);
        // With autofill, a single-artist album gets its album artist assumed.
        let mut c = file("/m/c/01 Song.flac", "c", &["title", "artist"]);
        c.3.values.insert("artist".into(), "Kano".into());
        c.3.values.insert("title".into(), "Song".into());
        lib.upsert(&[c]).unwrap();
        let req = ["title", "album_artist"];
        let plain = lib
            .albums(
                Collection::Inbox,
                &[],
                &[],
                &Splitter::default(),
                &req,
                None,
            )
            .unwrap();
        let filled = lib
            .albums(
                Collection::Inbox,
                &[],
                &[],
                &Splitter::default(),
                &req,
                Some(&Autofill::default()),
            )
            .unwrap();
        let flag =
            |list: &[Album], id: &str| list.iter().find(|x| x.id == id).unwrap().attention.clone();
        assert!(flag(&plain, "c").is_some());
        assert_eq!(flag(&filled, "c"), None);
        let none = lib
            .albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
            .unwrap();
        assert!(none.iter().all(|x| x.attention.is_none()));
    }

    #[test]
    #[cfg(feature = "server")]
    fn albums_without_art_need_attention_when_art_is_required() {
        let lib = Library::open(&temp_db("art")).unwrap();
        // Track 2 alone: track 1 is missing.
        let mut b = file("/m/b/1.flac", "b", &[]);
        b.3.track_no = Some(2);
        lib.upsert(&[file("/m/a/1.flac", "a", &["title"]), b])
            .unwrap();
        let cover = found(CoverSource::File("/m/a/folder.jpg".into()), "1");
        lib.set_cover("a", Some(&cover), "sig").unwrap();
        lib.set_cover("b", None, "sig").unwrap();
        let albums = lib
            .albums(
                Collection::Inbox,
                &[],
                &[crate::appearance::ATTENTION],
                &Splitter::default(),
                &["title", crate::art::ART],
                None,
            )
            .unwrap();
        let get = |id: &str| {
            albums
                .iter()
                .find(|x| x.id == id)
                .unwrap()
                .attention
                .clone()
        };
        assert_eq!(get("a"), None);
        assert_eq!(
            get("b"),
            Some(Attention {
                missing: vec!["title".into(), crate::art::ART.into()],
                tracks: 1
            })
        );
        // The Needs attention filter lists what each needs, by its label.
        let needs = |id: &str| {
            let album = albums.iter().find(|x| x.id == id).unwrap();
            album.filter_values[crate::appearance::ATTENTION].clone()
        };
        assert!(needs("a").is_empty());
        assert_eq!(needs("b"), ["Title", "Album art", "Incomplete"]);
        assert_eq!(lib.tag_coverage(None).unwrap().without_art, 1);
    }

    #[test]
    fn coverage_counts_tracks_and_complete_albums() {
        let lib = Library::open(&temp_db("coverage")).unwrap();
        lib.upsert(&[
            file("/m/a/1.flac", "a", &["title", "genre"]),
            file("/m/a/2.flac", "a", &["title"]),
            file("/m/b/1.flac", "b", &["title", "genre"]),
        ])
        .unwrap();
        let cov = lib.tag_coverage(None).unwrap();
        let get = |id: &str| cov.kinds.iter().find(|k| k.id == id).unwrap();
        assert_eq!((cov.tracks, cov.albums), (3, 2));
        assert_eq!((get("title").tracks, get("title").albums), (3, 2));
        assert_eq!((get("genre").tracks, get("genre").albums), (2, 1));
        let genre = cov.kinds.iter().position(|k| k.id == "genre").unwrap() as u16;
        assert!(!cov.album_kinds["a"].contains(&genre));
        assert!(cov.album_kinds["b"].contains(&genre));
        // Autofill counts too: b's one track becomes track 1 of 1.
        let track = cov
            .kinds
            .iter()
            .position(|k| k.id == "track_number")
            .unwrap() as u16;
        assert!(!cov.album_kinds["b"].contains(&track));
        let filled = lib.tag_coverage(Some(&Autofill::default())).unwrap();
        assert_eq!(filled.tracks, 3);
        assert!(filled.album_kinds["b"].contains(&track));
    }

    #[test]
    fn setup_round_trips_normalized() {
        let lib = Library::open(&temp_db("setup")).unwrap();
        assert_eq!(lib.library_setup().unwrap(), LibrarySetup::default());
        let saved = lib
            .set_library_setup(LibrarySetup {
                rules: Rules {
                    required_tags: vec!["genre".into(), "title".into()],
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        assert_eq!(saved.rules.required_tags, ["title", "genre"]);
        assert_eq!(lib.library_setup().unwrap(), saved);
    }

    #[test]
    fn hidden_files_leave_the_inbox_until_unhidden() {
        let lib = Library::open(&temp_db("hidden")).unwrap();
        lib.upsert(&[
            file("/m/a/1.flac", "a", &["title"]),
            file("/m/a/2.flac", "a", &["title"]),
            file("/m/b/1.flac", "b", &["title"]),
        ])
        .unwrap();
        lib.hide_copied(
            &[
                ("/m/a/1.flac".into(), "/lib/A/1.flac".into()),
                ("/m/a/2.flac".into(), "/lib/A/2.flac".into()),
                ("/m/gone.flac".into(), "/lib/A/3.flac".into()),
            ],
            1,
        )
        .unwrap();
        assert_eq!(
            lib.hidden_stats().unwrap(),
            HiddenStats {
                files: 3,
                albums: 1
            }
        );
        assert_eq!(
            lib.albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
                .unwrap()
                .len(),
            1
        );
        assert!(lib.album("a").unwrap().is_none());
        assert_eq!(lib.tag_coverage(None).unwrap().tracks, 1);
        // Hiding is by path, so it survives the file being re-indexed.
        lib.upsert(&[file("/m/a/1.flac", "a", &["title"])]).unwrap();
        assert_eq!(
            lib.albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(lib.unhide_all().unwrap(), 3);
        assert_eq!(
            lib.albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(lib.hidden_stats().unwrap(), HiddenStats::default());
    }

    #[test]
    fn inbox_setup_defaults_to_copy_and_round_trips() {
        use crate::inbox::IngestMode;
        let lib = Library::open(&temp_db("inbox")).unwrap();
        assert_eq!(lib.inbox_setup().unwrap().ingest, IngestMode::Copy);
        lib.set_inbox_setup(InboxSetup {
            ingest: IngestMode::Move,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(lib.inbox_setup().unwrap().ingest, IngestMode::Move);
    }

    #[test]
    fn sync_setup_defaults_to_on_and_round_trips() {
        let lib = Library::open(&temp_db("sync")).unwrap();
        assert!(lib.sync_setup().unwrap().enabled);
        lib.set_sync_setup(SyncSetup { enabled: false }).unwrap();
        assert!(!lib.sync_setup().unwrap().enabled);
    }

    #[test]
    fn consensus_prefers_majority_then_first() {
        assert_eq!(consensus(["a", "b", "b"].into_iter()), Some("b"));
        assert_eq!(consensus(["a", "b"].into_iter()), Some("a"));
        assert_eq!(consensus(std::iter::empty()), None);
    }

    /// A fresh folder for a test, holding `parts` as empty folders.
    fn temp_dir(name: &str, parts: &[&str]) -> PathBuf {
        let dir = temp_db(name).parent().unwrap().canonicalize().unwrap();
        for p in parts {
            std::fs::create_dir_all(dir.join(p)).unwrap();
        }
        dir
    }

    /// A Library file at `rel` under `root`.
    fn library_file(root: &Path, rel: &str, album: &str, mtime: i64) -> IndexedFile {
        let path = root.join(rel);
        let dir = path.parent().unwrap().to_path_buf();
        let stat = FileStat {
            mtime_ns: -1,
            hash: None,
            path,
            root: root.to_path_buf(),
            mtime,
            size: 1,
            collection: Collection::Library,
            added: None,
        };
        let tags = TrackTags {
            album: Some(album.into()),
            format: "FLAC".into(),
            ..Default::default()
        };
        let id = crate::scan::album_id_in(Collection::Library, root, &dir, Some(album));
        (stat, id, dir, tags)
    }

    fn with_folder(folder: &Path, required: &[&str]) -> LibrarySetup {
        LibrarySetup {
            folder: Some(folder.display().to_string()),
            rules: Rules {
                required_tags: required.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn library_tracks_live_in_the_library_folder() {
        let dir = temp_dir("libdb", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &["title", "genre"]))
            .unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 7),
            file("/m/a/1.flac", "a", &["title"]),
        ])
        .unwrap();

        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        assert_eq!(albums.len(), 1);
        let detail = lib.album(&albums[0].id).unwrap().unwrap();
        assert_eq!(detail.dir, root.join("A").display().to_string());
        let id = detail.tracks[0].id;
        assert!(id < -ID_SPAN, "Library ids carry a prefix: {id}");
        assert!(id > -(1 << 53), "and stay exact in JavaScript: {id}");
        assert_eq!(detail.tracks[0].rel_path, "A/1.flac");
        assert_eq!(lib.track_path(id).unwrap(), Some(root.join("A/1.flac")));
        assert_eq!(lib.album_track_ids(&albums[0].id).unwrap(), [id]);
        assert_eq!(
            lib.file_stats().unwrap()[&root.join("A/1.flac")],
            (7, 1, Collection::Library)
        );
        assert_eq!(
            lib.albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
                .unwrap()
                .len(),
            1
        );

        // The local database holds only the Inbox; the Library's stores
        // paths relative to its folder, and its own setup.
        let local: i64 = lib
            .conn()
            .query_row("SELECT COUNT(*) FROM main.tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(local, 1);
        drop(lib);
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        let row: (String, String) = own
            .query_row("SELECT path, album_dir FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(row, ("A/1.flac".into(), "A".into()));
        let setup: String = own
            .query_row(
                "SELECT value FROM settings WHERE key = 'library_setup'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let setup: LibrarySetup = serde_json::from_str(&setup).unwrap();
        assert_eq!(setup.folder, None);
        assert_eq!(setup.rules.required_tags, ["title", "genre"]);
        assert_eq!(Library::library_in(&root), Some(1));
        assert_eq!(Library::library_in(&dir.join("state")), None);
    }

    #[test]
    fn library_albums_count_as_added_when_imported() {
        let dir = temp_dir("libadded", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        let imported = |rel: &str, album: &str, mtime: i64, at: i64| {
            let mut f = library_file(&root, rel, album, mtime);
            f.0.added = Some(at);
            f
        };
        let added = |title: &str| {
            let albums = lib
                .albums(
                    Collection::Library,
                    &[],
                    &[],
                    &Splitter::default(),
                    &[],
                    None,
                )
                .unwrap();
            let album = albums.iter().find(|a| a.title == title).unwrap();
            let detail = lib.album(&album.id).unwrap().unwrap();
            assert_eq!(detail.album.added_at, album.added_at);
            album.added_at
        };

        lib.upsert(&[imported("A/1.flac", "A", 100, 500)]).unwrap();
        assert_eq!(added("A"), 500);
        // A tag edit rewrites the file; the album was still added at the import.
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 900)])
            .unwrap();
        assert_eq!(added("A"), 500);
        // A track imported into the album later doesn't make it new.
        lib.upsert(&[imported("A/2.flac", "A", 800, 800)]).unwrap();
        assert_eq!(added("A"), 500);
        // Files found in the folder by a scan count from their modification time.
        lib.upsert(&[library_file(&root, "B/1.flac", "B", 300)])
            .unwrap();
        assert_eq!(added("B"), 300);

        // The Inbox goes by its newest file.
        lib.upsert(&[file("/m/a/1.flac", "a", &[]), {
            let mut f = file("/m/a/2.flac", "a", &[]);
            f.0.mtime = 40;
            f
        }])
        .unwrap();
        let inbox = lib
            .albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
            .unwrap();
        assert_eq!(inbox[0].added_at, 40);
    }

    #[test]
    fn an_older_library_database_gets_added_times_from_its_files() {
        let dir = temp_dir("libv1", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 70)])
            .unwrap();
        drop(lib);
        // As the first version of the Library database left it.
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        as_v2(&own);
        own.execute_batch(
            "ALTER TABLE tracks DROP COLUMN added_at;
             UPDATE tracks SET mtime = 70;
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(own);

        let lib = Library::open_in(&dir.join("state")).unwrap();
        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        assert_eq!(albums[0].added_at, 70);
        let version: i64 = lib
            .conn()
            .query_row("PRAGMA lib.user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 7);
    }

    /// Turn a Library database this build made into what v2 left: no
    /// counter, id, removed tracks or generations.
    fn as_v2(own: &Connection) {
        own.execute_batch(
            "DROP TRIGGER tracks_stamp_insert;
             DROP TRIGGER tracks_stamp_update;
             DROP TRIGGER tracks_removed;
             DROP TABLE removed;
             DROP INDEX tracks_generation;
             ALTER TABLE tracks DROP COLUMN generation;
             DELETE FROM settings WHERE key IN ('library_id', 'generation');
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }

    /// A Library folder in a fresh test folder, set up and with its database.
    fn new_library(name: &str) -> (PathBuf, PathBuf, Library) {
        let dir = temp_dir(name, &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        (dir, root, lib)
    }

    fn library_version(lib: &Library) -> LibraryVersion {
        lib.index_versions().unwrap().library.unwrap()
    }

    fn changes(lib: &Library, since: i64) -> LibraryChanges {
        lib.library_changes(since).unwrap().unwrap()
    }

    /// The paths and generations of the Library's tracks changed since `since`.
    fn changed(lib: &Library, since: i64) -> Vec<(String, i64)> {
        changes(lib, since)
            .tracks
            .into_iter()
            .map(|t| (t.path, t.generation))
            .collect()
    }

    fn removed(lib: &Library, since: i64) -> Vec<(String, i64)> {
        changes(lib, since)
            .removed
            .into_iter()
            .map(|t| (t.path, t.generation))
            .collect()
    }

    /// The public id of the track indexed at `path`, Inbox or Library.
    fn track_id(lib: &Library, path: impl AsRef<Path>) -> Option<i64> {
        lib.conn()
            .query_row(
                "SELECT id FROM temp.indexed_tracks WHERE path = ?1",
                [path.as_ref().to_string_lossy()],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
    }

    /// The indexes and triggers on `schema`'s tracks table.
    fn tracks_objects(conn: &Connection, schema: &str) -> Vec<String> {
        conn.prepare(&format!(
            "SELECT type || ' ' || name FROM {schema}.sqlite_schema
             WHERE tbl_name = 'tracks' AND type IN ('index', 'trigger') ORDER BY 1"
        ))
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    /// Turn a database this build made into what an older build left at
    /// `version`: its tracks table without AUTOINCREMENT, so that SQLite
    /// gives the highest id out again once its track is removed. The
    /// keyword changes nothing else on disk, so the table's definition is
    /// edited in place.
    fn without_autoincrement(conn: &Connection, version: i64) {
        conn.execute_batch(&format!(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET sql = replace(sql, ' AUTOINCREMENT', '')
                WHERE type = 'table' AND name = 'tracks';
             PRAGMA writable_schema = OFF;
             DELETE FROM sqlite_sequence WHERE name = 'tracks';
             PRAGMA user_version = {version};"
        ))
        .unwrap();
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'tracks'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!sql.contains("AUTOINCREMENT"), "{sql}");
    }

    #[test]
    fn ids_of_removed_tracks_are_never_given_out_again() {
        let (_dir, root, lib) = new_library("libreuse");
        let inbox = PathBuf::from("/m/a");
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 1),
            library_file(&root, "A/2.flac", "A", 1),
            file("/m/a/1.flac", "a", &[]),
            file("/m/a/2.flac", "a", &[]),
        ])
        .unwrap();
        // The tracks written last have the highest ids, which SQLite would
        // give the next files without AUTOINCREMENT.
        let gone = [root.join("A/2.flac"), inbox.join("2.flac")];
        let gone_ids = gone.each_ref().map(|p| track_id(&lib, p).unwrap());
        lib.remove_paths(&gone).unwrap();
        lib.upsert(&[
            library_file(&root, "A/3.flac", "A", 1),
            file("/m/a/3.flac", "a", &[]),
        ])
        .unwrap();
        for (path, gone) in [root.join("A/3.flac"), inbox.join("3.flac")]
            .iter()
            .zip(gone_ids)
        {
            // Further on, not just another: Library ids are negative.
            let id = track_id(&lib, path).unwrap();
            assert!(id.abs() > gone.abs(), "{id} after {gone}");
        }
    }

    #[test]
    fn each_write_to_the_library_counts_one_change() {
        let (_dir, root, lib) = new_library("libcount");
        let start = library_version(&lib);
        assert_eq!(start.generation, 0);
        let id = &start.id;
        assert_eq!(id.len(), 36, "{id}");
        assert_eq!(&id[14..15], "4", "a version 4 UUID: {id}");

        // One transaction, one change, which every row it wrote carries.
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 1),
            library_file(&root, "A/2.flac", "A", 1),
        ])
        .unwrap();
        assert_eq!(library_version(&lib).generation, 1);
        assert_eq!(
            changed(&lib, 0),
            [("A/1.flac".into(), 1), ("A/2.flac".into(), 1)]
        );
        lib.upsert(&[library_file(&root, "A/2.flac", "A", 2)])
            .unwrap();
        assert_eq!(library_version(&lib).generation, 2);
        assert_eq!(changed(&lib, 1), [("A/2.flac".into(), 2)]);
        assert!(changed(&lib, 2).is_empty());

        // The Inbox counts its own changes.
        lib.upsert(&[file("/m/a/1.flac", "a", &[])]).unwrap();
        assert_eq!(library_version(&lib).generation, 2);
        assert_eq!(lib.index_versions().unwrap().inbox.generation, 1);

        // A removed file is recorded, with its album, and leaves the tracks.
        let album = changes(&lib, 0).tracks[0].album_id.clone();
        lib.remove_paths(&[root.join("A/1.flac")]).unwrap();
        assert_eq!(library_version(&lib).generation, 3);
        let gone = changes(&lib, 2);
        assert!(gone.tracks.is_empty());
        assert_eq!(gone.removed.len(), 1);
        assert_eq!(
            (
                gone.removed[0].path.as_str(),
                gone.removed[0].album_id.as_str()
            ),
            ("A/1.flac", album.as_str())
        );
        assert_eq!(gone.removed[0].generation, 3);
        assert!(gone.removed[0].removed_at > 0);
        let old_id = gone.removed[0].id;
        assert!(old_id < -ID_SPAN, "a public track id: {old_id}");
        // Nothing removed, nothing counted.
        lib.remove_paths(&[root.join("A/9.flac"), "/m/b/1.flac".into()])
            .unwrap();
        lib.remove_paths(&[]).unwrap();
        assert_eq!(library_version(&lib).generation, 3);

        // A file back at a removed path is a new track, after the removal,
        // which stays: in order, the old id goes and the new one arrives.
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 3)])
            .unwrap();
        assert_eq!(library_version(&lib).generation, 4);
        let back = changes(&lib, 2);
        assert_eq!(
            (back.removed[0].id, back.removed[0].generation),
            (old_id, 3)
        );
        assert_eq!(back.tracks.len(), 1);
        assert_eq!(
            (back.tracks[0].path.as_str(), back.tracks[0].generation),
            ("A/1.flac", 4)
        );
        assert_ne!(back.tracks[0].id, old_id);
        // Public track ids, as the rest of the API has them.
        let ids: HashSet<i64> = changes(&lib, 0).tracks.iter().map(|t| t.id).collect();
        let listed: HashSet<i64> = lib.album_track_ids(&album).unwrap().into_iter().collect();
        assert_eq!(ids, listed);
        assert_eq!(library_version(&lib).id, start.id);
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn a_library_from_before_the_counter_gets_one() {
        let (dir, root, lib) = new_library("libv2");
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 70)])
            .unwrap();
        drop(lib);
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        as_v2(&own);
        drop(own);

        let lib = Library::open_in(&dir.join("state")).unwrap();
        let conn = lib.conn();
        let version: i64 = conn
            .query_row("PRAGMA lib.user_version", [], |r| r.get(0))
            .unwrap();
        let journal: String = conn
            .query_row("PRAGMA lib.journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!((version, journal.as_str()), (7, "delete"));
        drop(conn);
        // The rows there start at generation 0, with the counter: nothing
        // has changed since.
        let version = library_version(&lib);
        assert_eq!((version.id.len(), version.generation), (36, 0));
        assert_eq!(changed(&lib, -1), [("A/1.flac".into(), 0)]);
        assert!(changed(&lib, 0).is_empty());
        lib.upsert(&[library_file(&root, "A/2.flac", "A", 70)])
            .unwrap();
        assert_eq!(changed(&lib, 0), [("A/2.flac".into(), 1)]);
        drop(lib);

        // The id is made once.
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(library_version(&lib).id, version.id);
        assert_eq!(library_version(&lib).generation, 1);
    }

    #[test]
    fn a_library_from_before_autoincrement_stops_giving_out_removed_ids() {
        let (dir, root, lib) = new_library("libv4");
        let mut hashed = library_file(&root, "A/1.flac", "A", 1);
        hashed.0.hash = Some(FileHash {
            hash: "blake3:1".into(),
            size: 1,
            mtime_ns: -1,
        });
        lib.upsert(&[
            hashed,
            library_file(&root, "A/2.flac", "A", 1),
            library_file(&root, "A/3.flac", "A", 1),
        ])
        .unwrap();
        let ids =
            ["A/1.flac", "A/2.flac", "A/3.flac"].map(|p| track_id(&lib, root.join(p)).unwrap());
        let objects = tracks_objects(&lib.conn(), "lib");
        drop(lib);
        // As v4 left it; an older coversyncd then removes the track with
        // the highest id.
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        without_autoincrement(&own, 4);
        own.execute("DELETE FROM tracks WHERE path = 'A/3.flac'", [])
            .unwrap();
        drop(own);

        let lib = Library::open_in(&dir.join("state")).unwrap();
        let version: i64 = lib
            .conn()
            .query_row("PRAGMA lib.user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 7);
        // The rows came along, ids, digests and generations and all, with
        // every index and trigger, and the removal is still recorded.
        assert_eq!(tracks_objects(&lib.conn(), "lib"), objects);
        assert_eq!(track_id(&lib, root.join("A/1.flac")), Some(ids[0]));
        assert_eq!(track_id(&lib, root.join("A/2.flac")), Some(ids[1]));
        assert_eq!(lib.library_hashes().unwrap().len(), 1);
        assert_eq!(library_version(&lib).generation, 2);
        assert_eq!(
            changed(&lib, 0),
            [("A/1.flac".into(), 1), ("A/2.flac".into(), 1)]
        );
        assert_eq!(removed(&lib, 0), [("A/3.flac".into(), 2)]);

        // A new file's id is past the removed track's.
        lib.upsert(&[library_file(&root, "B/1.flac", "B", 1)])
            .unwrap();
        let new = track_id(&lib, root.join("B/1.flac")).unwrap();
        assert!(new.abs() > ids[2].abs(), "{new} after {}", ids[2]);
        // Rewriting a file drops its digest; removing one is recorded.
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 2)])
            .unwrap();
        assert!(lib.library_hashes().unwrap().is_empty());
        lib.remove_paths(&[root.join("A/2.flac")]).unwrap();
        assert_eq!(
            removed(&lib, 0),
            [("A/3.flac".into(), 2), ("A/2.flac".into(), 5)]
        );
    }

    #[test]
    fn an_older_coversyncds_writes_are_counted() {
        let (dir, root, lib) = new_library("libolder");
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 1),
            library_file(&root, "A/2.flac", "A", 1),
        ])
        .unwrap();
        drop(lib);

        // What an older coversyncd does to the database: its upsert and
        // delete know nothing of the generation.
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        let upsert = "INSERT INTO tracks (path, mtime, size, album_id, album_dir, title, artist,
                album, duration_ms, format, added_at)
             VALUES (?1, 5, 1, 'x', 'A', 't', 'a', 'A', 0, 'FLAC', 5)
             ON CONFLICT (path) DO UPDATE SET mtime = excluded.mtime, title = excluded.title";
        own.execute(upsert, ["A/1.flac"]).unwrap();
        own.execute(upsert, ["A/3.flac"]).unwrap();
        own.execute("DELETE FROM tracks WHERE path = 'A/2.flac'", [])
            .unwrap();
        let rows: Vec<(String, i64)> = own
            .prepare("SELECT path, generation FROM tracks ORDER BY path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        // One above the counter, which it leaves as it was.
        assert_eq!(rows, [("A/1.flac".into(), 2), ("A/3.flac".into(), 2)]);
        let counter: String = own
            .query_row(
                "SELECT value FROM settings WHERE key = 'generation'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(counter, "1");
        drop(own);

        // This build catches the counter up when it attaches the database.
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(library_version(&lib).generation, 2);
        assert_eq!(
            changed(&lib, 1),
            [("A/1.flac".into(), 2), ("A/3.flac".into(), 2)]
        );
        assert_eq!(removed(&lib, 1), [("A/2.flac".into(), 2)]);
        lib.upsert(&[library_file(&root, "A/3.flac", "A", 9)])
            .unwrap();
        assert_eq!(changed(&lib, 2), [("A/3.flac".into(), 3)]);
    }

    #[test]
    fn a_restored_library_gets_a_new_id_where_it_was_further_on() {
        let (dir, root, lib) = new_library("librestore");
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        drop(lib);
        let backup = dir.join("backup.sqlite3");
        std::fs::copy(root.join(LIBRARY_DB), &backup).unwrap();

        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.upsert(&[library_file(&root, "B/1.flac", "B", 1)])
            .unwrap();
        // What a client saw last.
        let seen = library_version(&lib);
        assert_eq!(seen.generation, 2);
        drop(lib);

        // The folder, restored from the backup, moved to a fresh server: it
        // is the same Library, and keeps its id.
        let moved = dir.join("Moved");
        std::fs::create_dir_all(moved.join(".coversync")).unwrap();
        std::fs::copy(&backup, moved.join(LIBRARY_DB)).unwrap();
        let fresh = Library::open_in(&dir.join("fresh")).unwrap();
        fresh.set_library_setup(with_folder(&moved, &[])).unwrap();
        assert_eq!(library_version(&fresh).id, seen.id);
        assert_eq!(library_version(&fresh).generation, 1);
        drop(fresh);

        // Restored where it had got further: the generations a client saw
        // past its counter will name other changes, so it gets a new id.
        std::fs::copy(&backup, root.join(LIBRARY_DB)).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let now = library_version(&lib);
        assert_ne!(now.id, seen.id);
        assert_eq!((now.id.len(), now.generation), (36, 1));
        drop(lib);
        // For good: it is that Library from now on.
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(library_version(&lib), now);
        lib.upsert(&[library_file(&root, "C/1.flac", "C", 1)])
            .unwrap();
        drop(lib);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(library_version(&lib).id, now.id);
        assert_eq!(library_version(&lib).generation, 2);
    }

    #[test]
    fn a_restored_librarys_albums_get_new_versions_though_generations_come_round_again() {
        let (dir, root, lib) = new_library("librestoreversion");
        let album = library_file(&root, "A/1.flac", "A", 1).1;
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        drop(lib);
        let backup = dir.join("backup.sqlite3");
        std::fs::copy(root.join(LIBRARY_DB), &backup).unwrap();

        // What a client saw last: the track written again, at generation 2.
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 2)])
            .unwrap();
        let seen = lib.album(&album).unwrap().unwrap();
        let pairs = |lib: &Library| -> Vec<(i64, i64)> {
            let changes = lib.library_changes(0).unwrap().unwrap();
            changes
                .tracks
                .iter()
                .map(|t| (t.id, t.generation))
                .collect()
        };
        let seen_pairs = pairs(&lib);
        assert_eq!(seen_pairs[0].1, 2);
        drop(lib);

        // Restored from the backup, then written again (other contents):
        // the same track id at the same generation.
        std::fs::copy(&backup, root.join(LIBRARY_DB)).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 3)])
            .unwrap();
        assert_eq!(pairs(&lib), seen_pairs);
        let now = lib.album(&album).unwrap().unwrap();
        assert_ne!(
            now.version, seen.version,
            "the Library's new id tells them apart"
        );
        assert_eq!(lib.album(&album).unwrap().unwrap().version, now.version);
    }

    #[test]
    fn a_restore_an_older_coversyncd_wrote_to_still_gets_a_new_id() {
        let (dir, root, lib) = new_library("librestoreolder");
        for i in 1..=9 {
            lib.upsert(&[library_file(&root, &format!("A/{i}.flac"), "A", 1)])
                .unwrap();
        }
        assert_eq!(library_version(&lib).generation, 9);
        drop(lib);
        let backup = dir.join("backup.sqlite3");
        std::fs::copy(root.join(LIBRARY_DB), &backup).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.upsert(&[library_file(&root, "B/1.flac", "B", 1)])
            .unwrap();
        let seen = library_version(&lib);
        assert_eq!(seen.generation, 10);
        drop(lib);

        // Restored at 9, then written to by an older coversyncd, whose row is
        // stamped 10: settled, the counter is back at what was seen.
        std::fs::copy(&backup, root.join(LIBRARY_DB)).unwrap();
        let older = Connection::open(root.join(LIBRARY_DB)).unwrap();
        older
            .execute(
                "INSERT INTO tracks (path, mtime, size, album_id, album_dir, title, artist,
                    album, duration_ms, format, added_at)
                 VALUES ('C/1.flac', 5, 1, 'x', 'C', 't', 'a', 'C', 0, 'FLAC', 5)",
                [],
            )
            .unwrap();
        drop(older);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let now = library_version(&lib);
        assert_eq!(now.generation, 10);
        assert_ne!(
            now.id, seen.id,
            "the same id and counter for other contents"
        );
    }

    #[test]
    fn a_restore_from_before_a_removal_gets_a_new_id() {
        let (dir, root, lib) = new_library("librestoreremoval");
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 1),
            library_file(&root, "A/2.flac", "A", 1),
        ])
        .unwrap();
        drop(lib);
        let backup = dir.join("backup.sqlite3");
        std::fs::copy(root.join(LIBRARY_DB), &backup).unwrap();
        // The counter last rises through a removal, with no attach after it.
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.remove_paths(&[root.join("A/1.flac")]).unwrap();
        let seen = library_version(&lib);
        assert_eq!(seen.generation, 2);
        drop(lib);

        std::fs::copy(&backup, root.join(LIBRARY_DB)).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let now = library_version(&lib);
        assert_eq!(now.generation, 1);
        assert_ne!(now.id, seen.id);
    }

    #[test]
    fn files_with_no_modification_time_count_nothing_on_reattach() {
        let (dir, root, lib) = new_library("libzerotime");
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 0)])
            .unwrap();
        assert_eq!(library_version(&lib).generation, 1);
        drop(lib);
        for _ in 0..3 {
            let lib = Library::open_in(&dir.join("state")).unwrap();
            assert_eq!(library_version(&lib).generation, 1);
            assert!(changed(&lib, 1).is_empty());
        }
        // Nor when an older database with such a file is upgraded.
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        as_v2(&own);
        drop(own);
        for _ in 0..2 {
            let lib = Library::open_in(&dir.join("state")).unwrap();
            assert_eq!(library_version(&lib).generation, 0);
            assert!(changed(&lib, 0).is_empty());
        }
    }

    #[test]
    fn a_failed_write_counts_nothing() {
        let (_dir, root, lib) = new_library("libfail");
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 1),
            library_file(&root, "A/2.flac", "A", 1),
        ])
        .unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[])]).unwrap();
        let before = lib.index_versions().unwrap();
        lib.conn()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_insert BEFORE INSERT ON lib.tracks
                    WHEN NEW.path = 'B/2.flac' BEGIN SELECT RAISE(ABORT, 'boom'); END;
                 CREATE TEMP TRIGGER fail_delete BEFORE DELETE ON lib.tracks
                    WHEN OLD.path = 'A/2.flac' BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        // Rows, stamps, removals and counters go back together.
        assert!(
            lib.upsert(&[
                file("/m/b/1.flac", "b", &[]),
                library_file(&root, "B/1.flac", "B", 1),
                library_file(&root, "B/2.flac", "B", 1),
            ])
            .is_err()
        );
        assert!(
            lib.remove_paths(&[root.join("A/1.flac"), root.join("A/2.flac")])
                .is_err()
        );
        assert_eq!(lib.index_versions().unwrap(), before);
        assert_eq!(
            changed(&lib, 0),
            [("A/1.flac".into(), 1), ("A/2.flac".into(), 1)]
        );
        assert!(removed(&lib, 0).is_empty());
        assert_eq!(lib.file_stats().unwrap().len(), 3);
    }

    #[test]
    fn changes_since_a_generation_are_read_from_its_index() {
        let (_dir, root, lib) = new_library("libplan");
        let files: Vec<IndexedFile> = (0..500)
            .map(|i| library_file(&root, &format!("A{}/{i}.flac", i / 10), "A", 1))
            .collect();
        lib.upsert(&files).unwrap();
        lib.remove_paths(&[root.join("A0/0.flac")]).unwrap();
        lib.upsert(&files[1..3]).unwrap();
        let since = library_version(&lib).generation - 1;
        assert_eq!(changes(&lib, since).tracks.len(), 2);
        let conn = lib.conn();
        for query in [CHANGED_TRACKS, REMOVED_TRACKS] {
            let plan: Vec<String> = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap()
                .query_map([since], |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let plan = plan.join("; ");
            assert!(
                plan.contains("INDEX tracks_generation (generation>?)")
                    || plan.contains("INDEX removed_generation (generation>?)"),
                "{query}: {plan}"
            );
            assert!(!plan.contains("TEMP B-TREE"), "{query}: {plan}");
        }
    }

    #[test]
    fn each_library_has_its_own_id() {
        let dir = temp_dir("libid", &["state", "A", "B"]);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(lib.index_versions().unwrap().library, None);
        let mut ids = Vec::new();
        for name in ["A", "B", "A"] {
            let root = dir.join(name);
            lib.set_library_setup(with_folder(&root, &[])).unwrap();
            lib.prepare_library(&root).unwrap();
            ids.push(library_version(&lib).id);
        }
        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[0], ids[2]);
        // A folder only indexed in memory gets a new one every time.
        let away = dir.join("C");
        std::fs::create_dir_all(&away).unwrap();
        lib.set_library_setup(with_folder(&away, &[])).unwrap();
        let first = library_version(&lib).id;
        lib.set_library_setup(with_folder(&dir.join("A"), &[]))
            .unwrap();
        lib.set_library_setup(with_folder(&away, &[])).unwrap();
        assert_ne!(library_version(&lib).id, first);
        assert!(!ids.contains(&first));
    }

    // Bugs caught: 1, False positives: 0
    #[test]
    fn the_inbox_counts_its_changes() {
        let lib = Library::open(&temp_db("inboxcount")).unwrap();
        let inbox = |lib: &Library| lib.index_versions().unwrap().inbox.generation;
        assert_eq!(inbox(&lib), 0);
        lib.upsert(&[file("/m/a/1.flac", "a", &[]), file("/m/a/2.flac", "a", &[])])
            .unwrap();
        assert_eq!(inbox(&lib), 1);
        let generations = |lib: &Library| -> Vec<i64> {
            lib.conn()
                .prepare("SELECT generation FROM main.tracks ORDER BY path")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(generations(&lib), [1, 1]);
        lib.upsert(&[file("/m/a/2.flac", "a", &[])]).unwrap();
        assert_eq!((inbox(&lib), generations(&lib)), (2, vec![1, 2]));
        // Hiding and showing files changes what the Inbox lists.
        lib.hide_copied(&[("/m/a/1.flac".into(), "/lib/A/1.flac".into())], 1)
            .unwrap();
        assert_eq!(inbox(&lib), 3);
        lib.hide_copied(&[("/m/a/1.flac".into(), "/lib/A/1.flac".into())], 2)
            .unwrap();
        assert_eq!(inbox(&lib), 3, "it was hidden already");
        lib.unhide_all().unwrap();
        lib.unhide_all().unwrap();
        assert_eq!(inbox(&lib), 4);
        lib.remove_paths(&["/m/a/1.flac".into()]).unwrap();
        lib.remove_paths(&["/m/a/1.flac".into()]).unwrap();
        assert_eq!(inbox(&lib), 5);
        // A write that doesn't set the generation, as an older build's, takes
        // one above the counter.
        lib.conn()
            .execute("UPDATE main.tracks SET title = 'x'", [])
            .unwrap();
        assert_eq!(generations(&lib), [6]);
        assert_eq!(lib.index_versions().unwrap().library, None);
    }

    #[test]
    fn this_builds_own_inbox_changes_count_nothing_more_once_reopened() {
        let path = temp_db("inboxown");
        let inbox = |lib: &Library| lib.index_versions().unwrap().inbox.generation;
        let lib = Library::open(&path).unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[]), file("/m/a/2.flac", "a", &[])])
            .unwrap();
        drop(lib);
        // Hiding, showing and removing set the pending value the triggers
        // keep for an older coversyncd, at the value they raise the counter
        // to themselves: reopening finds nothing more to count.
        for what in ["hide", "unhide", "remove"] {
            let lib = Library::open(&path).unwrap();
            let before = inbox(&lib);
            match what {
                "hide" => lib
                    .hide_copied(&[("/m/a/1.flac".into(), "/lib/A/1.flac".into())], 1)
                    .unwrap(),
                "unhide" => assert_eq!(lib.unhide_all().unwrap(), 1),
                _ => lib.remove_paths(&["/m/a/2.flac".into()]).unwrap(),
            }
            let after = inbox(&lib);
            assert_eq!(after, before + 1, "{what}");
            drop(lib);
            let lib = Library::open(&path).unwrap();
            assert_eq!(inbox(&lib), after, "{what}, reopened");
        }
    }

    #[test]
    fn an_older_coversyncds_inbox_changes_count_once_reopened() {
        let path = temp_db("inboxolder");
        let lib = Library::open(&path).unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[]), file("/m/a/2.flac", "a", &[])])
            .unwrap();
        let inbox = |lib: &Library| lib.index_versions().unwrap().inbox.generation;
        let mut last = inbox(&lib);
        assert_eq!(last, 1);
        drop(lib);
        // What an older coversyncd does to the local database, each time
        // before this build opens it again.
        for (what, sql) in [
            (
                "insert",
                "INSERT INTO tracks (path, root, mtime, size, album_id, album_dir, title, artist,
                    album, duration_ms, format)
                 VALUES ('/m/a/3.flac', '/m', 1, 1, 'a', '/m/a', 't', 'a', 'b', 0, 'FLAC')",
            ),
            (
                "update",
                "UPDATE tracks SET mtime = 2 WHERE path = '/m/a/1.flac'",
            ),
            ("delete", "DELETE FROM tracks WHERE path = '/m/a/2.flac'"),
            (
                "hide",
                "INSERT INTO hidden (path, hidden_at) VALUES ('/m/a/1.flac', 1)",
            ),
            ("unhide", "DELETE FROM hidden"),
        ] {
            let older = Connection::open(&path).unwrap();
            older.execute_batch(sql).unwrap();
            drop(older);
            let lib = Library::open(&path).unwrap();
            let now = inbox(&lib);
            assert!(now > last, "{what}: {now}, from {last}");
            last = now;
        }
        // This build's next change counts on from there.
        let lib = Library::open(&path).unwrap();
        lib.upsert(&[file("/m/a/4.flac", "a", &[])]).unwrap();
        assert_eq!(inbox(&lib), last + 1);
        drop(lib);
        let lib = Library::open(&path).unwrap();
        assert_eq!(inbox(&lib), last + 1, "and opening counts nothing more");
    }

    #[test]
    fn files_hidden_before_v9_stay_hidden_with_no_import_to_undo() {
        let path = temp_db("inboxv8");
        drop(Library::open(&path).unwrap());
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "DROP INDEX hidden_copy;
             ALTER TABLE hidden DROP COLUMN copy;
             INSERT INTO hidden (path, hidden_at) VALUES ('/m/a/1.flac', 1);
             PRAGMA user_version = 8;",
        )
        .unwrap();
        drop(old);
        let lib = Library::open(&path).unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[])]).unwrap();
        assert_eq!(lib.hidden_stats().unwrap().files, 1);
        let copy: Option<String> = lib
            .conn()
            .query_row("SELECT copy FROM hidden", [], |r| r.get(0))
            .unwrap();
        assert_eq!(copy, None);
    }

    #[test]
    fn an_inbox_from_before_autoincrement_stops_giving_out_removed_ids() {
        let path = temp_db("inboxv7");
        let lib = Library::open(&path).unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[]), file("/m/a/2.flac", "a", &[])])
            .unwrap();
        let ids = ["/m/a/1.flac", "/m/a/2.flac"].map(|p| track_id(&lib, p).unwrap());
        let objects = tracks_objects(&lib.conn(), "main");
        drop(lib);
        let old = Connection::open(&path).unwrap();
        without_autoincrement(&old, 7);
        drop(old);

        let lib = Library::open(&path).unwrap();
        let inbox = |lib: &Library| lib.index_versions().unwrap().inbox.generation;
        let version: i64 = lib
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 9);
        assert_eq!(tracks_objects(&lib.conn(), "main"), objects);
        assert_eq!(track_id(&lib, "/m/a/1.flac"), Some(ids[0]));
        assert_eq!(track_id(&lib, "/m/a/2.flac"), Some(ids[1]));
        assert_eq!(inbox(&lib), 1);

        // The track with the highest id goes; a new file's id is past it.
        lib.remove_paths(&["/m/a/2.flac".into()]).unwrap();
        lib.upsert(&[file("/m/a/3.flac", "a", &[])]).unwrap();
        assert!(track_id(&lib, "/m/a/3.flac").unwrap() > ids[1]);
        assert_eq!(inbox(&lib), 3);
    }

    #[test]
    fn missing_added_times_are_filled_from_the_files() {
        let dir = temp_dir("libzero", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[
            library_file(&root, "A/1.flac", "A", 70),
            library_file(&root, "B/1.flac", "B", 80),
        ])
        .unwrap();
        drop(lib);
        let added = |lib: &Library, title: &str| {
            lib.albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap()
            .into_iter()
            .find(|a| a.title == title)
            .unwrap()
            .added_at
        };

        // An upgrade cut short after adding the column, and a row an older
        // coversyncd added without a time.
        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        own.execute_batch(
            "UPDATE tracks SET added_at = 0 WHERE path = 'A/1.flac';
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(own);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(added(&lib, "A"), 70);
        drop(lib);

        let own = Connection::open(root.join(LIBRARY_DB)).unwrap();
        own.execute("UPDATE tracks SET added_at = 0 WHERE path = 'B/1.flac'", [])
            .unwrap();
        drop(own);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert_eq!(added(&lib, "B"), 80);
    }

    #[test]
    fn an_import_over_a_stale_row_takes_the_import_time() {
        let dir = temp_dir("libstale", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 70)])
            .unwrap();
        // The file was deleted by hand and the album imported again before
        // a scan noticed: the row is still there.
        let mut again = library_file(&root, "A/1.flac", "A", 900);
        again.0.added = Some(900);
        lib.upsert(&[again]).unwrap();
        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        assert_eq!(albums[0].added_at, 900);
    }

    #[test]
    fn a_moved_library_keeps_its_index_and_rules() {
        let dir = temp_dir("libmove", &["old", "new", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("old")).unwrap();
        lib.set_library_setup(with_folder(&root, &["title", "genre"]))
            .unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 7)])
            .unwrap();
        let id = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap()[0]
            .id
            .clone();
        drop(lib);

        // Another machine, where the folder has another path.
        let moved = dir.join("Moved");
        std::fs::rename(&root, &moved).unwrap();
        let lib = Library::open_in(&dir.join("new")).unwrap();
        let saved = lib
            .set_library_setup(with_folder(&moved, &["title"]))
            .unwrap();
        assert_eq!(saved.rules.required_tags, ["title", "genre"]);
        assert_eq!(saved.folder, Some(moved.display().to_string()));
        assert_eq!(lib.library_setup().unwrap(), saved);
        // Unchanged files keep their index rows, so a scan has nothing to re-read.
        assert_eq!(
            lib.file_stats().unwrap()[&moved.join("A/1.flac")],
            (7, 1, Collection::Library)
        );
        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        assert_eq!(albums[0].id, id);
        // A file added after the move joins the same album.
        lib.upsert(&[library_file(&moved, "A/2.flac", "A", 8)])
            .unwrap();
        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        assert_eq!((albums.len(), albums[0].track_count), (1, 2));

        // Later edits go to the Library's own setup.
        lib.set_library_setup(with_folder(&moved, &["artist"]))
            .unwrap();
        drop(lib);
        let lib = Library::open_in(&dir.join("old")).unwrap();
        let saved = lib
            .set_library_setup(with_folder(&moved, &["title"]))
            .unwrap();
        assert_eq!(saved.rules.required_tags, ["artist"]);
    }

    #[test]
    #[cfg(feature = "server")]
    fn covers_are_found_again_after_the_library_moves() {
        let dir = temp_dir("libcovers", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 7)])
            .unwrap();
        let jobs = lib.cover_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        let cover = found(CoverSource::File(root.join("A/cover.jpg")), "1");
        lib.set_cover(&jobs[0].album_id, Some(&cover), &jobs[0].signature)
            .unwrap();
        assert!(lib.cover_jobs().unwrap().is_empty());
        drop(lib);

        // Same installation, new path: same album id, so the cover row stays,
        // but it names the old folder and has to be looked at again.
        let moved = dir.join("Moved");
        std::fs::rename(&root, &moved).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&moved, &[])).unwrap();
        let jobs = lib.cover_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].first_track, moved.join("A/1.flac"));
    }

    #[test]
    fn prepared_copies_are_recorded_one_by_one_and_forgotten_together() {
        let lib = Library::open(&temp_db("prepared-copies")).unwrap();
        let copy = |n: u64| PreparedCopy {
            path: format!("/m/A/.coversync-tmp-1-{n}.flac"),
            dev: 1,
            ino: n,
        };
        for n in 0..3 {
            lib.record_copy(copy(n)).unwrap();
        }
        let mut found = lib.recorded_copies().unwrap();
        found.sort_by_key(|c| c.ino);
        assert_eq!(found, [copy(0), copy(1), copy(2)]);
        lib.forget_copies(&[copy(0).path, copy(2).path]).unwrap();
        assert_eq!(lib.recorded_copies().unwrap(), [copy(1)]);
    }

    #[test]
    #[cfg(feature = "server")]
    fn a_track_a_save_moves_keeps_its_id_and_its_albums_cover_is_found_again() {
        let dir = temp_dir("movedcover", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 7)])
            .unwrap();
        let job = lib.cover_jobs().unwrap().remove(0);
        let cover = found(CoverSource::Embedded(root.join("A/1.flac")), "1");
        lib.set_cover(&job.album_id, Some(&cover), &job.signature)
            .unwrap();
        let id = lib.album(&job.album_id).unwrap().unwrap().tracks[0].id;
        let since = lib.library_changes(0).unwrap().unwrap().library.generation;

        // Renamed, its time as it was (a rename leaves it).
        lib.upsert_moving(
            &[library_file(&root, "A/0.flac", "A", 7)],
            &[(root.join("A/1.flac"), root.join("A/0.flac"))],
            None,
        )
        .unwrap();
        let album = lib.album(&job.album_id).unwrap().unwrap();
        assert_eq!(album.tracks.len(), 1);
        assert_eq!(album.tracks[0].id, id);
        assert_eq!(album.tracks[0].rel_path, "A/0.flac");
        assert_eq!(album.tracks[0].moved_from, ["A/1.flac"]);
        let changes = lib.library_changes(since).unwrap().unwrap();
        assert!(changes.removed.is_empty());
        assert_eq!(changes.tracks[0].path, "A/0.flac");
        // The cover named the old file: looked at again.
        let jobs = lib.cover_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].first_track, root.join("A/0.flac"));

        // Two files trading names: the same paths, count and times, but
        // another file first.
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 7)])
            .unwrap();
        let job = lib.cover_jobs().unwrap().remove(0);
        lib.set_cover(&job.album_id, Some(&cover), &job.signature)
            .unwrap();
        assert!(lib.cover_jobs().unwrap().is_empty());
        lib.upsert_moving(
            &[
                library_file(&root, "A/0.flac", "A", 7),
                library_file(&root, "A/1.flac", "A", 7),
            ],
            &[
                (root.join("A/0.flac"), root.join("A/1.flac")),
                (root.join("A/1.flac"), root.join("A/0.flac")),
            ],
            None,
        )
        .unwrap();
        assert_eq!(lib.cover_jobs().unwrap().len(), 1, "looked at again");
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn originals_stay_linked_to_their_copies_as_these_move() {
        let dir = temp_dir("importlinks", &["state", "Lib"]);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&dir.join("Lib"), &[]))
            .unwrap();
        lib.prepare_library(&dir.join("Lib")).unwrap();
        let root = lib.library_folder().unwrap().unwrap();
        let copies = || {
            [
                library_file(&root, "A/1.flac", "A", 7),
                library_file(&root, "A/2.flac", "A", 7),
            ]
        };
        lib.upsert(&[file("/m/a/1.flac", "a", &[]), file("/m/a/2.flac", "a", &[])])
            .unwrap();
        lib.upsert(&copies()).unwrap();
        let album = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap()[0]
            .id
            .clone();
        let undoable = |lib: &Library| lib.album(&album).unwrap().unwrap().undo_import;
        assert!(!undoable(&lib), "not an import's");
        let copied = [
            ("/m/a/1.flac".into(), root.join("A/1.flac")),
            ("/m/a/2.flac".into(), root.join("A/2.flac")),
        ];
        lib.hide_copied(&copied, 1).unwrap();
        assert!(undoable(&lib));
        lib.hide_copied(&copied, 2).unwrap();
        assert!(
            undoable(&lib),
            "the same copies recorded again keep their links"
        );

        // Two copies trading names each keep their own original.
        lib.upsert_moving(
            &copies(),
            &[
                (root.join("A/1.flac"), root.join("A/2.flac")),
                (root.join("A/2.flac"), root.join("A/1.flac")),
            ],
            None,
        )
        .unwrap();
        let mut links = lib.import_links(&album).unwrap().unwrap();
        links.sort_by(|a, b| a.original.cmp(&b.original));
        let pairs: Vec<(PathBuf, PathBuf)> = links
            .iter()
            .map(|l| (l.original.clone(), l.copy.clone()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("/m/a/1.flac".into(), root.join("A/2.flac")),
                ("/m/a/2.flac".into(), root.join("A/1.flac")),
            ]
        );
        assert!(links.iter().all(|l| l.inbox_album == "a"));

        // A track no import made joins it: nothing to undo.
        lib.upsert(&[library_file(&root, "A/3.flac", "A", 7)])
            .unwrap();
        assert!(!undoable(&lib));
        lib.remove_paths(&[root.join("A/3.flac")]).unwrap();
        assert!(undoable(&lib));

        // A copy forgotten (gone in a scan) takes its link along: another
        // file at its path later isn't the import's.
        lib.remove_paths(&[root.join("A/1.flac")]).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 7)])
            .unwrap();
        assert!(!undoable(&lib));
        lib.unhide_all().unwrap();
        lib.hide_copied(&copied, 1).unwrap();
        let links = lib.import_links(&album).unwrap().unwrap();

        // Undone: the copies are forgotten and the originals show again.
        lib.unimport(&links).unwrap();
        assert!(lib.album(&album).unwrap().is_none());
        assert_eq!(lib.album("a").unwrap().unwrap().tracks.len(), 2);
        assert_eq!(lib.hidden_stats().unwrap(), HiddenStats::default());

        // Shown again by Show hidden files: nothing to undo either.
        lib.upsert(&copies()).unwrap();
        lib.hide_copied(&copied, 2).unwrap();
        assert!(undoable(&lib));
        lib.unhide_all().unwrap();
        assert!(!undoable(&lib));

        // Originals in the trash folder keep their links the same way, until
        // it's emptied of them.
        let trash = dir.join("Trash");
        let links: Vec<ImportLink> = copied
            .iter()
            .map(|(original, copy)| ImportLink {
                original: original.clone(),
                copy: copy.clone(),
                inbox_album: "a".into(),
                trashed: Some(Trashed {
                    path: trash.join("A").join(original.file_name().unwrap()),
                    root: "/m".into(),
                }),
            })
            .collect();
        lib.trash_copied(&links).unwrap();
        assert!(lib.album("a").unwrap().is_none(), "gone from the Inbox");
        assert_eq!(lib.import_links(&album).unwrap().unwrap(), links);
        lib.upsert_moving(
            &[library_file(&root, "A/3.flac", "A", 7)],
            &[(root.join("A/1.flac"), root.join("A/3.flac"))],
            None,
        )
        .unwrap();
        let moved = lib.import_links(&album).unwrap().unwrap();
        let first = moved.iter().find(|l| l.original == links[0].original);
        assert_eq!(first.unwrap().copy, root.join("A/3.flac"));
        lib.forget_trashed(&[trash.join("B")]).unwrap();
        assert!(lib.import_links(&album).unwrap().is_some());
        lib.forget_trashed(&[trash.join("A")]).unwrap();
        assert!(lib.import_links(&album).unwrap().is_none());
    }

    #[test]
    #[cfg(feature = "server")]
    fn albums_carry_their_recorded_cover_version() {
        let lib = Library::open(&temp_db("coverversion")).unwrap();
        lib.upsert(&[file("/m/a/1.flac", "a", &[])]).unwrap();
        let version = |lib: &Library| {
            lib.albums(Collection::Inbox, &[], &[], &Splitter::default(), &[], None)
                .unwrap()[0]
                .cover_version
                .clone()
        };
        assert_eq!(version(&lib), None);
        let source = CoverSource::File("/m/a/cover.jpg".into());
        let job = lib.cover_jobs().unwrap().remove(0);
        lib.set_cover("a", Some(&found(source.clone(), "1")), &job.signature)
            .unwrap();
        assert_eq!(version(&lib).as_deref(), Some("1"));
        // Art found changed when a thumbnail was made, with the tracks as they were.
        lib.set_cover_version("a", "2", "#ffffff").unwrap();
        assert_eq!(version(&lib).as_deref(), Some("2"));
        assert_eq!(
            lib.cover("a").unwrap(),
            Some((Some(source), Some("2".into())))
        );
        assert!(lib.cover_jobs().unwrap().is_empty(), "the signature stays");
        // No art, no cover URL to version.
        lib.set_cover("a", None, "sig").unwrap();
        assert_eq!(version(&lib), None);
    }

    #[test]
    fn the_database_is_created_by_the_first_import() {
        let dir = temp_dir("libwait", &["state"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let saved = lib
            .set_library_setup(with_folder(&root, &["title", "genre"]))
            .unwrap();
        assert_eq!(lib.library_setup().unwrap(), saved);
        assert!(!root.exists(), "the folder is created on the first import");

        // A folder that exists is indexed in memory until then.
        std::fs::create_dir_all(root.join("A")).unwrap();
        lib.refresh_library().unwrap();
        assert!(!root.join(".coversync").exists());
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        lib.remove_paths(&[root.join("A/1.flac")]).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        lib.upsert(&[library_file(&root, "A/2.flac", "A", 1)])
            .unwrap();
        lib.remove_paths(&[root.join("A/2.flac")]).unwrap();
        let before = lib
            .album_track_ids(
                &lib.albums(
                    Collection::Library,
                    &[],
                    &[],
                    &Splitter::default(),
                    &[],
                    None,
                )
                .unwrap()[0]
                    .id,
            )
            .unwrap();
        assert_eq!(before.len(), 1);
        let version = library_version(&lib);
        assert_eq!(version.generation, 5);

        // The import creates the database and keeps what was indexed, with
        // its id, counter and removals.
        lib.prepare_library(&root).unwrap();
        assert!(root.join(LIBRARY_DB).is_file());
        assert_eq!(Library::library_in(&root), Some(1));
        assert_eq!(lib.library_setup().unwrap(), saved);
        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        assert_eq!(lib.album_track_ids(&albums[0].id).unwrap(), before);
        assert_eq!(albums[0].added_at, 1);
        assert_eq!(library_version(&lib), version);
        assert_eq!(changed(&lib, 0), [("A/1.flac".into(), 3)]);
        assert_eq!(
            removed(&lib, 0),
            [("A/1.flac".into(), 2), ("A/2.flac".into(), 5)]
        );
        // Nor does it give out an id it gave before: A/2.flac's was the
        // highest.
        let gone = changes(&lib, 0).removed[1].id;
        lib.upsert(&[library_file(&root, "A/3.flac", "A", 1)])
            .unwrap();
        let id = track_id(&lib, root.join("A/3.flac")).unwrap();
        assert!(id.abs() > gone.abs(), "{id} after {gone}");
    }

    #[test]
    fn edits_saved_while_the_folder_is_away_win() {
        let dir = temp_dir("libaway", &["state", "other", "Lib"]);
        let root = dir.join("Lib");
        let away = dir.join("Lib.away");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &["title", "genre"]))
            .unwrap();
        lib.prepare_library(&root).unwrap();
        drop(lib);

        // The disk is unplugged; setup is edited and saved meanwhile.
        std::fs::rename(&root, &away).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &["artist"]))
            .unwrap();
        std::fs::rename(&away, &root).unwrap();
        lib.refresh_library().unwrap();
        assert_eq!(lib.library_setup().unwrap().rules.required_tags, ["artist"]);
        drop(lib);
        // The Library's own database has them too.
        let other = Library::open_in(&dir.join("other")).unwrap();
        let opened = other.set_library_setup(with_folder(&root, &[])).unwrap();
        assert_eq!(opened.rules.required_tags, ["artist"]);
    }

    #[test]
    fn track_ids_of_another_library_name_nothing() {
        let dir = temp_dir("libids", &["state", "A", "B"]);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let mut ids = Vec::new();
        for name in ["A", "B"] {
            let root = dir.join(name);
            lib.set_library_setup(with_folder(&root, &[])).unwrap();
            lib.prepare_library(&root).unwrap();
            lib.upsert(&[library_file(&root, "x/1.flac", "x", 1)])
                .unwrap();
            let album = &lib
                .albums(
                    Collection::Library,
                    &[],
                    &[],
                    &Splitter::default(),
                    &[],
                    None,
                )
                .unwrap()[0];
            ids.push(lib.album_track_ids(&album.id).unwrap()[0]);
        }
        // Both are row 1 of their own database.
        assert_ne!(ids[0], ids[1]);
        assert_eq!(lib.track_path(ids[0]).unwrap(), None);
        assert_eq!(
            lib.track_path(ids[1]).unwrap(),
            Some(dir.join("B/x/1.flac"))
        );
        assert_eq!(lib.track_path(-1).unwrap(), None);
    }

    #[test]
    fn a_folder_that_cant_hold_the_database_is_indexed_in_memory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("libro", &["state", "Lib"]);
        let root = dir.join("Lib");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::create_dir(root.join("probe")).is_ok() {
            return; // Running as root: permissions don't stop writes.
        }
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        assert!(lib.prepare_library(&root).is_err());
        assert!(lib.library_problem().unwrap().is_some());
        // Still browsable this session.
        assert_eq!(
            lib.albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None
            )
            .unwrap()
            .len(),
            1
        );
        // Once the folder is fixed, the next import gets its database.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        lib.prepare_library(&root).unwrap();
        assert_eq!(lib.library_problem().unwrap(), None);
        assert_eq!(Library::library_in(&root), Some(1));
    }

    #[test]
    fn a_database_that_cant_be_written_is_retried_once_fixed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("libdbro", &["state", "Lib"]);
        let root = dir.join("Lib");
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&root, &[])).unwrap();
        lib.prepare_library(&root).unwrap();
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        drop(lib);

        let own = root.join(".coversync");
        let mode = |m| std::fs::set_permissions(&own, std::fs::Permissions::from_mode(m));
        let db_mode =
            |m| std::fs::set_permissions(root.join(LIBRARY_DB), std::fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        db_mode(0o444).unwrap();
        if std::fs::create_dir(own.join("probe")).is_ok() {
            return; // Running as root: permissions don't stop writes.
        }
        // SQLite would open it read-only; it is indexed in memory instead.
        let lib = Library::open_in(&dir.join("state")).unwrap();
        assert!(lib.library_problem().unwrap().is_some());
        lib.upsert(&[library_file(&root, "A/1.flac", "A", 1)])
            .unwrap();
        assert_eq!(lib.file_stats().unwrap().len(), 1);

        mode(0o755).unwrap();
        db_mode(0o644).unwrap();
        lib.refresh_library().unwrap();
        assert_eq!(lib.library_problem().unwrap(), None);
        assert_eq!(lib.file_stats().unwrap().len(), 1);
    }

    #[test]
    fn rebuilding_an_in_memory_index_does_not_retarget_old_ids() {
        let dir = temp_dir("libmemids", &["state", "Lib"]);
        let root = dir.join("Lib");
        let open = |rel: &str| {
            let lib = Library::open_in(&dir.join("state")).unwrap();
            lib.set_library_setup(with_folder(&root, &[])).unwrap();
            lib.upsert(&[library_file(&root, rel, "A", 1)]).unwrap();
            lib
        };
        let lib = open("A/1.flac");
        let album = &lib
            .albums(
                Collection::Library,
                &[],
                &[],
                &Splitter::default(),
                &[],
                None,
            )
            .unwrap()[0];
        let id = lib.album_track_ids(&album.id).unwrap()[0];
        drop(lib);

        // A different file is row 1 once the index is rebuilt.
        let lib = open("A/2.flac");
        assert_eq!(lib.track_path(id).unwrap(), None);
        assert!(!root.join(".coversync").exists());
    }

    #[test]
    fn files_of_another_library_folder_are_left_out() {
        let dir = temp_dir("libother", &["state", "Lib", "Other"]);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(with_folder(&dir.join("Lib"), &[]))
            .unwrap();
        lib.upsert(&[library_file(&dir.join("Other"), "A/1.flac", "A", 1)])
            .unwrap();
        assert!(lib.file_stats().unwrap().is_empty());
        // Removing paths only touches the attached folder's rows.
        lib.upsert(&[library_file(&dir.join("Lib"), "A/1.flac", "A", 1)])
            .unwrap();
        lib.remove_paths(&[dir.join("Other/A/1.flac")]).unwrap();
        assert_eq!(lib.file_stats().unwrap().len(), 1);
        lib.remove_paths(&[dir.join("Lib/A/1.flac")]).unwrap();
        assert!(lib.file_stats().unwrap().is_empty());
    }

    #[test]
    fn the_old_local_database_is_taken_over() {
        let dir = temp_dir("legacy", &["state"]);
        let state = dir.join("state");
        let old = Library::open(&state.join(LEGACY_DB)).unwrap();
        old.set_sync_setup(SyncSetup { enabled: false }).unwrap();
        // A Library track indexed before the split.
        old.conn()
            .execute(
                "INSERT INTO main.tracks (path, root, mtime, size, album_id, album_dir, title,
                    artist, album, duration_ms, format, collection)
                 VALUES ('/l/a/1.flac', '/l', 5, 1, 'x', '/l/a', 't', 'a', 'b', 0, 'FLAC', 'library')",
                [],
            )
            .unwrap();
        old.conn().execute_batch("PRAGMA user_version = 3").unwrap();
        drop(old);

        let lib = Library::open_in(&state).unwrap();
        assert!(state.join(LOCAL_DB).is_file());
        for name in [LEGACY_DB, "library.sqlite3-wal"] {
            assert!(!state.join(name).exists(), "{name} is left behind");
        }
        assert!(!lib.sync_setup().unwrap().enabled);
        // The next scan reads the Library's files into its own database.
        assert!(lib.file_stats().unwrap().is_empty());
    }

    #[test]
    fn an_existing_library_gets_its_database_on_takeover() {
        let dir = temp_dir("legacylib", &["state", "Lib"]);
        let state = dir.join("state");
        let root = dir.join("Lib");
        let old = Library::open(&state.join(LEGACY_DB)).unwrap();
        old.put_setting("library_setup", &with_folder(&root, &["title", "genre"]))
            .unwrap();
        old.conn().execute_batch("PRAGMA user_version = 3").unwrap();
        drop(old);

        let lib = Library::open_in(&state).unwrap();
        assert!(root.join(LIBRARY_DB).is_file());
        assert_eq!(lib.library_problem().unwrap(), None);
        drop(lib);
        let other = Library::open_in(&dir.join("other")).unwrap();
        let opened = other.set_library_setup(with_folder(&root, &[])).unwrap();
        assert_eq!(opened.rules.required_tags, ["title", "genre"]);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn custom_tag_values_filters_library_visible_and_trimmed() {
        let dir = temp_dir("custom_vals", &["state", "Lib", "Inbox"]);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let root = dir.join("Lib");
        let inbox = dir.join("Inbox");

        // Early return when no custom tags are configured.
        let mut setup = with_folder(&root, &[]);
        lib.set_library_setup(setup.clone()).unwrap();
        assert!(lib.custom_tag_values().unwrap().is_empty());

        setup.rules.custom_tags = vec![
            crate::rules::CustomTag {
                id: "series".into(),
                label: "Series".into(),
                scope: crate::rules::CustomTagScope::Album,
            },
            crate::rules::CustomTag {
                id: "empty_tag".into(),
                label: "Empty".into(),
                scope: crate::rules::CustomTagScope::Track,
            },
        ];
        lib.set_library_setup(setup).unwrap();

        let with_series = |mut f: IndexedFile, val: &str| {
            f.3.values.insert("series".into(), val.into());
            f
        };
        let mut inbox_track = library_file(&inbox, "In/1.flac", "In", 1);
        inbox_track.0.collection = Collection::Inbox;
        inbox_track.1 =
            crate::scan::album_id_in(Collection::Inbox, &inbox, &inbox.join("In"), Some("In"));
        inbox_track = with_series(inbox_track, "InboxOnly");

        let mut hidden_lib = with_series(library_file(&root, "Hid/1.flac", "Hid", 1), "HiddenVal");
        hidden_lib.3.values.insert("empty_tag".into(), "   ".into());

        lib.upsert(&[
            with_series(library_file(&root, "A/1.flac", "A", 1), "  Nichijou  "),
            with_series(library_file(&root, "A/2.flac", "A", 2), "Nichijou"),
            with_series(library_file(&root, "B/1.flac", "B", 1), "aria"),
            with_series(library_file(&root, "C/1.flac", "C", 1), "   "),
            hidden_lib.clone(),
            inbox_track,
        ])
        .unwrap();
        // Mark hidden_lib as hidden (not visible).
        lib.conn()
            .execute(
                "INSERT INTO hidden (path, hidden_at) VALUES (?1, 1)",
                [hidden_lib.0.path.to_string_lossy().as_ref()],
            )
            .unwrap();

        let vals = lib.custom_tag_values().unwrap();
        assert_eq!(vals.get("series").unwrap(), &["aria", "Nichijou"]);
        assert!(vals.get("empty_tag").unwrap().is_empty());
    }

    // Enabling hide_tracks hides matching tracks on mixed Library albums (not Inbox,
    // not all-instrumental albums), preserves completeness checks, filters search and
    // sync catalog, and disabling restores all tracks immediately.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn hide_tracks_hides_matching_library_tracks_and_restores_when_disabled() {
        let dir = temp_dir("hide_tracks", &["state", "Lib", "Inbox"]);
        let lib = Library::open_in(&dir.join("state")).unwrap();
        let root = dir.join("Lib");
        let inbox = dir.join("Inbox");

        let mut setup = with_folder(&root, &["genre"]);
        setup.rules.hide_tracks.enabled = true;
        lib.set_library_setup(setup.clone()).unwrap();

        let track = |base: &Path,
                     col: Collection,
                     rel: &str,
                     album: &str,
                     title: &str,
                     no: u32,
                     total: u32,
                     genre: Option<&str>| {
            let mut f = library_file(base, rel, album, 1);
            f.0.collection = col;
            f.1 = crate::scan::album_id_in(col, base, f.0.path.parent().unwrap(), Some(album));
            f.3.title = Some(title.into());
            f.3.track_no = Some(no);
            f.3.track_total = Some(total);
            f.3.duration_ms = 120_000;
            f.3.genre = genre.map(str::to_string);
            if let Some(g) = genre {
                f.3.tag_keys.push("genre".into());
                f.3.values.insert("genre".into(), g.into());
            }
            f.3.values.insert("title".into(), title.into());
            f
        };

        // Mixed Library album: 2 vocal tracks + 2 hidden off-vocal/instrumental tracks.
        let mixed_1 = track(
            &root,
            Collection::Library,
            "Single/01.flac",
            "Single",
            "Opening",
            1,
            4,
            Some("Anime"),
        );
        let mixed_2 = track(
            &root,
            Collection::Library,
            "Single/02.flac",
            "Single",
            "Ending",
            2,
            4,
            Some("Anime"),
        );
        // Hidden track missing required genre still triggers album attention,
        // while its different genre doesn't pollute visible album filter values.
        let mixed_3 = track(
            &root,
            Collection::Library,
            "Single/03.flac",
            "Single",
            "Opening (off vocal)",
            3,
            4,
            Some("Instrumental"),
        );
        let mixed_4 = track(
            &root,
            Collection::Library,
            "Single/04.flac",
            "Single",
            "Ending (Instrumental)",
            4,
            4,
            None,
        );
        let mixed_id = mixed_1.1.clone();

        // Purely instrumental Library album: stays fully visible.
        let ost_1 = track(
            &root,
            Collection::Library,
            "OST/01.flac",
            "OST",
            "Theme (Instrumental)",
            1,
            2,
            Some("Soundtrack"),
        );
        let ost_2 = track(
            &root,
            Collection::Library,
            "OST/02.flac",
            "OST",
            "Finale (off vocal)",
            2,
            2,
            Some("Soundtrack"),
        );
        let ost_id = ost_1.1.clone();

        // Mixed Inbox album: hide_tracks never hides Inbox tracks.
        let in_1 = track(
            &inbox,
            Collection::Inbox,
            "In/01.flac",
            "In",
            "Song",
            1,
            2,
            Some("Pop"),
        );
        let in_2 = track(
            &inbox,
            Collection::Inbox,
            "In/02.flac",
            "In",
            "Song (off vocal)",
            2,
            2,
            Some("Pop"),
        );
        let in_id = in_1.1.clone();

        lib.upsert(&[mixed_1, mixed_2, mixed_3, mixed_4, ost_1, ost_2, in_1, in_2])
            .unwrap();

        let split = Splitter::default();
        let albums = lib
            .albums(
                Collection::Library,
                &[],
                &["genre"],
                &split,
                &["genre"],
                None,
            )
            .unwrap();
        let single = albums.iter().find(|a| a.id == mixed_id).unwrap();
        assert_eq!(single.track_count, 2);
        assert_eq!(single.hidden_tracks, 2);
        assert_eq!(single.duration_ms, 240_000);
        // Complete across all 4 tracks even with tracks 3–4 hidden.
        assert_eq!(single.incomplete, None);
        // Filter values come from visible tracks only, while attention checks all tracks.
        assert_eq!(single.filter_values.get("genre").unwrap(), &["Anime"]);
        assert_eq!(single.attention.as_ref().unwrap().tracks, 1);

        let ost = albums.iter().find(|a| a.id == ost_id).unwrap();
        assert_eq!(ost.track_count, 2);
        assert_eq!(ost.hidden_tracks, 0);

        // Detail includes all tracks (for edits/deletes/moves) with `hidden` flagged.
        let detail = lib.album(&mixed_id).unwrap().unwrap();
        assert_eq!(detail.album.track_count, 2);
        assert_eq!(detail.album.hidden_tracks, 2);
        assert_eq!(detail.tracks.len(), 4);
        assert_eq!(
            detail.tracks.iter().map(|t| t.hidden).collect::<Vec<_>>(),
            vec![false, false, true, true]
        );
        let ost_detail = lib.album(&ost_id).unwrap().unwrap();
        assert_eq!(
            ost_detail
                .tracks
                .iter()
                .map(|t| t.hidden)
                .collect::<Vec<_>>(),
            vec![false, false]
        );

        // Inbox is untouched.
        let in_detail = lib.album(&in_id).unwrap().unwrap();
        assert_eq!(in_detail.album.track_count, 2);
        assert_eq!(in_detail.album.hidden_tracks, 0);
        assert!(in_detail.tracks.iter().all(|t| !t.hidden));

        // Search skips hidden Library tracks (so "off vocal" finds OST, not Single).
        let hits = lib
            .search_album_ids(Collection::Library, "off vocal")
            .unwrap();
        assert!(!hits.contains(&mixed_id));
        assert!(hits.contains(&ost_id));

        // Sync catalog excludes hidden tracks from mixed albums, keeps OST tracks.
        let catalog = lib.sync_catalog(false).unwrap().unwrap();
        let paths: Vec<&str> = catalog.tracks.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "OST/01.flac",
                "OST/02.flac",
                "Single/01.flac",
                "Single/02.flac"
            ]
        );

        // Unchecking hide_tracks shows everything again and restores sync catalog.
        setup.rules.hide_tracks.enabled = false;
        lib.set_library_setup(setup).unwrap();
        let restored = lib.album(&mixed_id).unwrap().unwrap();
        assert_eq!(restored.album.track_count, 4);
        assert_eq!(restored.album.hidden_tracks, 0);
        assert!(restored.tracks.iter().all(|t| !t.hidden));
        let catalog = lib.sync_catalog(false).unwrap().unwrap();
        assert_eq!(catalog.tracks.len(), 6);
    }
}
