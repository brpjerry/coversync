// Typed client for the coversyncd HTTP API.

import { resolve } from '$app/paths';

/** The path the app is served under, e.g. '/coversync' behind a reverse proxy; '' at the root. */
export const BASE = resolve('/').replace(/\/$/, '');

export interface Album {
	id: string;
	title: string;
	artist: string;
	year: number | null;
	genre: string | null;
	track_count: number;
	duration_ms: number;
	color: string | null;
	has_cover: boolean;
	/** Changes when the art does. Cover URLs carry it, so browsers keep covers until then. */
	cover_version: string | null;
	added_at: number;
	format: string;
	collection: Collection;
	/** Album-wide values of the tags it can be sorted by, beyond the built-in fields. */
	sort_values?: Record<string, string>;
	/**
	 * What the sidebar filters the album by, for each tag asked for: several values
	 * in one tag are split apart, and without any the list is empty.
	 */
	filter_values?: Record<string, string[]>;
	/** Tags that Library setup or the folder structure needs and tracks lack. */
	attention?: { missing: string[]; tracks: number };
	incomplete?: Incomplete;
	/** Library tracks hidden by Library setup's hide-tracks rules. */
	hidden_tracks?: number;
}

/** What the album's own track and disc numbers say is missing. */
export interface Incomplete {
	/**
	 * Runs of missing track numbers, in order. `disc` is set when the album has
	 * (or should have) several discs, each numbered from 1.
	 */
	tracks: { disc: number | null; from: number; to: number }[];
	/** Discs missing below the album's last one. */
	discs: number[];
}

export type Collection = 'inbox' | 'library';

export interface Track {
	id: number;
	album_id: string;
	title: string;
	artist: string;
	album: string;
	track_no: number | null;
	disc_no: number | null;
	disc_total: number | null;
	year: number | null;
	genre: string | null;
	duration_ms: number;
	sample_rate: number | null;
	bit_depth: number | null;
	bitrate: number | null;
	format: string;
	rel_path: string;
	hidden?: boolean;
}

export interface AlbumDetail extends Album {
	dir: string;
	tracks: Track[];
	/** Changes whenever any of the album's tracks is written, or a track joins or leaves it. */
	version: string;
	/** A Library album whose import can be undone. */
	undo_import: boolean;
	/** The Library album's last tag save, or move to fit the folder structure, if it can be undone. */
	undo_save?: { id: number; saved_at: number; /** False: it only moved files. */ wrote: boolean };
}

export interface ScanProgress {
	running: boolean;
	phase: string;
	files_seen: number;
	files_read: number;
	albums: number;
	covers_done: number;
	covers_total: number;
	errors: number;
}

export interface Status {
	version: string;
	scan: ScanProgress;
	hashes: { running: boolean };
	/** null while there's no Library. */
	library: { id: string; generation: number } | null;
}

export interface TagWrite {
	/** Values by track id and catalog id; '' removes a tag. */
	kinds?: Record<number, Record<string, string>>;
	/** The album's version the edits were made on: if it has changed since, nothing is saved (see TagConflict). */
	version: string;
	/** The album's tracks then, to find it by if a new title has given it another id. */
	base_tracks?: Pick<Track, 'id' | 'rel_path'>[];
}

export interface AlbumTags {
	version: string;
	tracks: {
		id: number;
		rel_path: string;
		/** By catalog id; several values joined by the separator. */
		values: Record<string, string>;
		/** The file's other tags, as [key, value] in its own naming: kept, not editable. */
		other: [string, string][];
	}[];
}

export interface TagWriteResult {
	album_id: string;
	files_written: number;
	/** Files moved to where the folder structure puts them, the album's other files among them. */
	files_moved: number;
	/** Saved, but the files couldn't all be moved: why. */
	warning?: string;
	/** The save, to undo it; missing if nothing changed or it can't be undone. */
	save_id?: number;
	album: AlbumDetail | null;
}

export interface TagGroup {
	id: string;
	label: string;
}

export interface TagKind {
	id: string;
	label: string;
	group: string;
}

export type ArtPlacement = 'file' | 'embedded' | 'both';

export interface ArtRules {
	required: boolean;
	placement: ArtPlacement;
	/** Without extension ("cover" → cover.jpg). */
	file_name: string;
}

/** Stands for album art in attention flags' `missing`. */
export const ART = 'album_art';

export type CustomTagScope = 'album' | 'track';

export interface CustomTag {
	/** Catalog id and folder structure variable; made from the label when empty. */
	id: string;
	label: string;
	/** Whether it's normally edited once per album or per track. */
	scope: CustomTagScope;
}

export interface HideTracks {
	/** The Library doesn't show matching tracks, and devices don't sync them. */
	enabled: boolean;
	/** Regular expressions for track titles; case doesn't matter. */
	patterns: string[];
}

export interface LibrarySetup {
	rules: {
		required_tags: string[];
		art: ArtRules;
		/** Joins several values of one tag, e.g. ";". */
		separator: string;
		/** Phrases like "feat." that join names in tags naming people: the import and
		 * suggestions put the separator there, and filters split at them. */
		split_at: string[];
		/** What the import and suggestions run on tags, once names are split. */
		substitutions: Substitution[];
		/** What the import dialog offers for an album's collection tag. */
		collections: string[];
		custom_tags: CustomTag[];
		hide_tracks: HideTracks;
	};
	folder: string | null;
	structure: string;
}

export interface Substitution {
	/** s/pattern/replacement/flags, as typed. */
	expression: string;
	/** Catalog ids of the tags it changes. */
	tags: string[];
}

/** A folder in the settings, as coversyncd sees it on disk. */
export interface FolderStatus {
	path: string;
	exists: boolean;
	dir: boolean;
	writable: boolean;
	/** A missing folder can be made: the one above it is there and can be written to. */
	creatable: boolean;
	/** How many tracks the Library in this folder has; null if there's no Library in it. */
	library: number | null;
}

export interface SetupResponse {
	setup: LibrarySetup;
	/** Saving opened a library that has its own rules, which replaced the ones sent. */
	adopted: boolean;
	/** Why the library folder isn't available, if one is set and it isn't. */
	library_problem: string | null;
	groups: TagGroup[];
	kinds: TagKind[];
	essentials: string[];
	/** Kinds the import editor asks for once per album. */
	album_kinds: string[];
	not_editable: string[];
	suggestions: string[];
	/** The folder structure's variables; `group` is the tag group ('core' includes {year}). */
	variables: TagKind[];
	/** Cover file names to suggest. */
	art_file_names: string[];
	hide_track_defaults: string[];
	/** Kinds the saved folder structure uses (variables and conditions). */
	structure_uses: string[];
	/** Kinds the saved folder structure needs on every file. */
	structure_requires: string[];
}

export interface StructurePreview {
	/** `line` and `column` start at 1. */
	error: { message: string; line: number; column: number } | null;
	warning?: string;
	requires: string[];
	examples: { from: string; to: string | null; missing: string[] }[];
}

export interface ImportTrack {
	id: number;
	title: string;
	file_name: string;
	values: Record<string, string>;
	missing: string[];
	dest: string | null;
	/** What the import sets by itself, by kind: empty tags autofill fills, names
	 * split at Library setup's phrases, and its substitutions. */
	autofilled: Record<string, string>;
	/** Kinds the file has a value for that can't be read: a value given for one replaces it. */
	unreadable: string[];
	/** Lossless audio that isn't FLAC, which the import converts to FLAC. */
	to_flac: boolean;
}

export interface ImportPlan {
	mode: IngestMode;
	kinds: string[];
	failing: string[];
	/** Album-wide kinds the folder structure uses that differ between tracks. */
	disagree: string[];
	tracks: ImportTrack[];
	problems: string[];
	/** Kinds autofill sets on at least one track. */
	autofilled: string[];
	/** Kinds naming people the import splits at Library setup's phrases. */
	split: string[];
	/** Kinds Library setup's substitutions change on at least one track. */
	substituted: string[];
	art: ArtPlan;
	/** Smart suggestions are on: the import dialog looks the album up. */
	suggest: boolean;
	/** The date added (Unix seconds) the album keeps from the Inbox when Use the
	 * files' date as date added is on; null: the import time. */
	added: number | null;
}

export interface ArtPlan {
	placement: ArtPlacement;
	/** E.g. "folder.jpg"; null if the album has none. */
	source: string | null;
	width: number | null;
	height: number | null;
	/** The cover file written beside the tracks, if any, e.g. "cover.jpg". */
	file: string | null;
	/** The cover file's name in Library setup, without extension. */
	file_name: string;
	/** Tracks without embedded art that get the album's (every track for a chosen image). */
	embed: number;
	/** Required, and the album has none: the import needs an image. */
	missing: boolean;
}

export interface ImportResult {
	album_id: string;
	files: number;
	dest_dir: string;
	mode: IngestMode;
	/** Why an import that was to move the originals kept them. */
	not_moved: string | null;
	/** What happened to the album art, e.g. "cover.jpg". */
	art: string | null;
}

/** Values typed in for an import, by track id and kind. */
export type ImportEdits = Record<number, Record<string, string>>;

export interface TagCoverage {
	tracks: number;
	albums: number;
	/** One entry per tag kind, in catalog order. */
	kinds: { id: string; tracks: number; albums: number }[];
	/** By album: indices into `kinds` that every track of it has. */
	album_kinds: Record<string, number[]>;
	without_art: number;
}

export type IngestMode = 'copy' | 'move';

/** How the import may fill empty tags. */
export interface Autofill {
	artists_from_each_other: boolean;
	album_tags_from_tracks: boolean;
	numbers_and_totals: boolean;
	number_and_title_from_file_name: boolean;
	album_and_year_from_folder: boolean;
}

export interface InboxSetup {
	ingest: IngestMode;
	folder: string | null;
	/** Where uploads go; null means Uploads in the Inbox folder. */
	uploads: string | null;
	autofill: Autofill;
	suggestions: {
		enabled: boolean;
		/** Romanized or English tags for releases that don't sort A–Z. */
		prefer_english: boolean;
		/** Romanized Chinese, Japanese and Korean names of people, family name first. */
		family_name_first: boolean;
	};
	/** Use the files' date as date added. */
	keep_added: boolean;
	/** Where deleted albums and the originals of Move imports go; null deletes them outright. */
	trash: string | null;
	/** How long the trash folder keeps files, and tag saves can be undone. */
	trash_days: number;
}

export interface DeleteResult {
	deleted: {
		album_id: string;
		collection: Collection;
		/** Its tracks that left their folders. */
		files: number;
		/** Where they went in the trash folder; null when deleted outright. */
		trashed: string | null;
	}[];
	/** Albums not deleted (or not whole), with why. */
	failed: { album_id: string; error: string }[];
}

/** What moving the Library's albums to fit the folder structure did. */
export interface Restructured {
	/** Albums moved, and their files. */
	albums: number;
	files: number;
	/** Albums left where they were, with why; `dir` is the album's folder. */
	failed: { title: string; dir: string; error: string }[];
	/** The moves, one save an album, to undo them. */
	saves: number[];
}

export interface UndoneSaves {
	/** For each save, the files restored and moved back, and why any couldn't be moved. */
	undone: {
		save_id: number;
		album_id: string;
		files_written: number;
		files_moved: number;
		warning?: string;
	}[];
	/** Saves left as they were, with why. */
	failed: { save_id: number; error: string }[];
}

export interface HiddenStats {
	files: number;
	albums: number;
}

export interface InboxSetupResponse {
	setup: InboxSetup;
	folder: FolderStatus | null;
	/** Where uploads go, as set or by default; null without an Inbox folder. */
	uploads: FolderStatus | null;
	hidden: HiddenStats;
	suggest: {
		/** The saved AcoustID key's last characters. The key itself stays on the server. */
		key_hint: string | null;
		/** The installed version, if any. */
		fpcalc: string | null;
	};
}

/** A release an album might be, from AcoustID or a MusicBrainz search. */
export interface Candidate {
	id: string;
	title: string;
	artist: string | null;
	date: string | null;
	country: string | null;
	format: string | null;
	track_count: number | null;
	/** How many of the album's tracks AcoustID found on it. */
	matched: number;
}

export interface Suggestion {
	kind: string;
	/** What the import would write without it; null if the tag is empty. */
	current: string | null;
	value: string;
	/** When `value` is romanized: MusicBrainz's value in the original script. */
	original?: string;
	/** The current value is `original`, so the suggestion only romanizes it. */
	romanizes?: boolean;
	/** The sort name of an artist who differs too: ticked along with that artist. */
	follows_artist?: boolean;
}

export interface Identification {
	method: 'acoustid' | 'barcode' | 'isrc' | 'tags' | 'chosen';
	release: {
		id: string;
		title: string;
		artist: string;
		date: string | null;
		country: string | null;
		format: string | null;
		track_count: number;
		disambiguation: string | null;
		/** The Cover Art Archive has a front cover for the release. */
		front_art: boolean;
		/** Whose front cover stands in when the release has none. */
		release_group: string | null;
	} | null;
	candidates: Candidate[];
	recognized: number;
	tracks: {
		id: number;
		/** How it was paired with the release's track; null if it wasn't. */
		via: 'acoustid' | 'isrc' | 'position' | 'title' | null;
		position: string | null;
		suggestions: Suggestion[];
	}[];
	/**
	 * The release's tracks none of the album's were paired with, in release order;
	 * a disc with none paired is one entry. Empty when nothing was paired.
	 */
	missing: (
		| { position: string; title: string; length_ms: number | null }
		| { disc: number; format: string | null; title: string | null; tracks: number }
	)[];
	notes: string[];
	/** When the oldest saved lookup used was made (Unix seconds); null when all were asked just now. */
	saved: number | null;
	/**
	 * Set when more of the paired tracks disagree with the release's credits than
	 * agree: it may not be the album, so nothing is ticked by default. The
	 * release's artist, or on a compilation that of the first track to disagree.
	 */
	other_artist?: string | null;
	/** Present when the release's titles or names don't sort A–Z. */
	romanization: {
		/** Suggestions are romanized, rather than in the original script. */
		applied: boolean;
		/** Titles and names MusicBrainz has nothing Latin for. */
		left: number;
	} | null;
}

/** MusicBrainz's front cover for a release, once coversyncd has downloaded it. */
export interface MbArt {
	width: number;
	height: number;
	extension: 'jpg' | 'png' | 'webp';
	/** The release's own, or its release group's when it has none. */
	from: 'release' | 'release_group';
}

export type IdentifyStage =
	'reading' | 'fingerprinting' | 'acoustid' | 'searching' | 'release' | 'romanizing';

export type IdentifyState =
	| { state: 'running'; stage: IdentifyStage; done: number; total: number }
	| { state: 'done'; result: Identification }
	| { state: 'failed'; error: string };

export interface AppearanceSetup {
	/** The sort menu, in order: tag kind ids or 'added'. */
	sort_tabs: string[];
	/** Tag kinds the sidebar filters by, in its dropdown's order. */
	filter_tags: string[];
	/** The narrowest album grid covers may be, in px. Rows stretch them to fit. */
	cover_size: number;
}

export interface AppearanceResponse {
	setup: AppearanceSetup;
	sortable: TagKind[];
	/** What the sidebar can filter by: Needs attention, Collection, and tags of `sortable`. */
	filterable: TagKind[];
	groups: TagGroup[];
}

/** `manage`: everything but managing devices. `sync`: only syncing. */
export type Scope = 'manage' | 'sync';

/** A paired app or player, with its own token. Times are Unix seconds. */
export interface Device {
	id: number;
	name: string;
	scope: Scope;
	/** What it said it runs on: "android", "linux", … */
	platform: string | null;
	hostname: string | null;
	app_version: string | null;
	/** When its current token was issued. */
	paired_at: number;
	last_seen_at: number | null;
	last_ip: string | null;
	/**
	 * Its sync settings. A password login gets every device's, an app only its
	 * own; the answer to a change leaves them out.
	 */
	sync?: DeviceSync | null;
}

export interface DeviceSettings {
	/** Its own folder structure; null keeps each file's path in the Library. */
	structure: string | null;
	audio: {
		/** `opus`: FLACs as Opus files; lossy files stay as they are. */
		format: 'original' | 'opus';
		/** Of Opus files, in kbit/s: one of `OPUS_BITRATES`. */
		bitrate: number;
	};
	art: {
		/** Write each album's cover as a file beside its tracks. */
		cover_file: boolean;
		/** Without extension ("cover" → cover.jpg). */
		cover_name: string;
		/**
		 * The widest the cover file and the art inside Opus files may be, in pixels;
		 * null for no limit. Art inside original files stays as it is.
		 */
		max_width: number | null;
	};
	auto: AutoSync;
}

export const OPUS_BITRATES = [128, 160, 192, 256];

/** When a device syncs by itself. Each kind of device applies what fits it. */
export interface AutoSync {
	enabled: boolean;
	/** How long to wait after the last change (0 to 3600), so a run of edits becomes one sync. */
	quiet_seconds: number;
	wifi_only: boolean;
	charging_only: boolean;
}

export interface FileCount {
	files: number;
	bytes: number;
}

/** What started a sync: someone asked, a change, a periodic check, the device waking. */
export type SyncReason = 'user' | 'event' | 'timer' | 'wake' | 'other';

/** How a sync ended. `partial`: stopped for space, time or a lost network, with work left. */
export type SyncResult = 'complete' | 'partial' | 'cancelled' | 'failed';

/** A file a device couldn't sync. `error`: no_space, path_too_long, protected, changed, gone, io, … */
export interface SyncFailure {
	path: string;
	hash: string;
	error: string;
	detail: string | null;
}

/** A device's sync as Sync setup shows it (`GET /api/devices/{id}/sync/state`). Times are Unix seconds. */
export interface DeviceSyncState {
	/** A sync under way. */
	running: {
		/** What it has done so far; `rate` in bytes a second, lately. */
		progress: { files: number; bytes: number; rate: number | null };
		/** The whole sync's size, once it's planned. */
		totals: {
			delete: number;
			move: number;
			put: number;
			put_bytes: number;
		} | null;
		/** Looking through the device's folder before planning. */
		reconciling: boolean;
	} | null;
	last: {
		ended_at: number;
		reason: SyncReason;
		report: {
			result: SyncResult;
			message?: string | null;
			files: number;
			bytes: number;
		};
	} | null;
	/** Its folder has been looked through at least once. */
	reconciled: boolean;
	/** What it still needs: files to copy, move or delete, and the bytes to copy. */
	pending: FileCount;
	/** Files the server is still hashing or making, other than `opus` ones. */
	preparing: number;
	/** The Opus files of a device that takes those; null without any. */
	opus: {
		total: number;
		ready: number;
		/** FLACs that can't be converted and sync as they are. */
		as_is: number;
		/** Why no more can be made right now. */
		problem: string | null;
	} | null;
	/** Files whose paths are too long for the device. */
	too_long: number;
	/** Room it would still need, from the free space it last reported. */
	short_bytes: number;
	/** At most 50 of them listed, newest first. */
	failed: { count: number; files: SyncFailure[] };
	/** Files in its folder that coversync didn't put there. */
	other: FileCount;
	/** Those are removed when it syncs. */
	remove_other: boolean;
	check_requested: boolean;
	sync_requested: boolean;
	/** The Library folder isn't available: there's nothing to sync. */
	no_library: boolean;
}

/** What Sync setup can ask of a device's sync (a password login only). */
export type SyncAction = 'sync' | 'check' | 'retry' | 'remove_other' | 'keep_other';

/** A device's sync settings, and their version (0 until first saved). */
export interface DeviceSync {
	version: number;
	settings: DeviceSettings;
}

export interface DevicesResponse {
	devices: Device[];
	/** The device this page is signed in as, through its token. */
	this_device: number | null;
	/** Signed in with the password: only that may add, change or remove devices. */
	can_manage: boolean;
}

export interface NewPairing {
	id: string;
	/** 8 characters, shown as two groups of four. */
	code: string;
	expires_in: number;
	allow_http: boolean;
}

export type PairingStatus =
	| { state: 'waiting'; expires_in: number }
	| { state: 'paired'; device: Device | null }
	| { state: 'expired' }
	/** A device sent it over unencrypted HTTP. */
	| { state: 'cancelled' }
	| { state: 'failed' };

export interface PairingSetup {
	/** Pairing over plain http, for a network that is encrypted already. */
	allow_http: boolean;
}

export interface PairingSetupResponse {
	setup: PairingSetup;
}

/** How this browser is signed in (`GET /api/session`). */
export interface Access {
	via: 'password' | 'token';
	scope: Scope;
}

/** What uploads take, and where they go. */
export interface UploadsInfo {
	/** Null without an Inbox folder. */
	folder: FolderStatus | null;
	/** In bytes. */
	chunk_size: number;
	/** Lowercase. */
	extensions: string[];
}

/** An upload under way on the server, with each file's progress. */
export interface ServerUpload {
	id: string;
	folder: string;
	size: number;
	received: number;
	files: {
		index: number;
		path: string;
		size: number;
		/** The bytes the server has, as `[start, end)` pairs. */
		ranges: [number, number][];
	}[];
}

/** A finished upload: the folder it went into, numbered if the name was taken. */
export interface FinishedUpload {
	folder: string;
	/** Where it is on the server. */
	path: string;
}

export class ApiError extends Error {
	constructor(
		/** 0 when no answer came, or only part of one. */
		public status: number,
		message: string,
		/** The answer's JSON, `{}` if it had none. */
		public body: Record<string, unknown> = {}
	) {
		super(message);
	}

	get code(): string | undefined {
		return typeof this.body.code === 'string' ? this.body.code : undefined;
	}

	/**
	 * Whether coversyncd answered. If not (a proxy says so with a 502 or 504), it
	 * may have done what was asked all the same.
	 */
	get answered(): boolean {
		return ![0, 502, 504].includes(this.status);
	}
}

/** For a request without an answer, which may have reached coversyncd. */
export const LOST = 'Lost connection to coversyncd.';
const lost = () => new ApiError(0, LOST);

/** An error answer in words: the API's own, or what a proxy's means. */
export function errorText(status: number, statusText: string, body: Record<string, unknown>) {
	if (typeof body.error === 'string') return body.error;
	if (status === 502 || status === 504) return LOST;
	return statusText || `Server returned HTTP ${status}.`;
}

/** A tag save refused because the album has changed since the version it was made on. */
export class TagConflict extends ApiError {
	constructor(
		message: string,
		/** The album as it is now; null when neither its tracks nor its id name one any more. */
		public album: AlbumDetail | null
	) {
		super(409, message);
	}
}

let unauthorized: (code: string) => void = () => {};
/** Hear about every 401: the session has ended, or there was none. */
export function onUnauthorized(handler: (code: string) => void) {
	unauthorized = handler;
}

/** `fetch`, failing with an ApiError unless the answer is a good one. */
async function ask(path: string, init?: RequestInit): Promise<Response> {
	const res = await fetch(BASE + path, init).catch(() => {
		throw lost();
	});
	if (res.ok) return res;
	const body = await res.json().catch(() => ({}));
	if (res.status === 401) unauthorized(body.code ?? 'login_required');
	throw new ApiError(res.status, errorText(res.status, res.statusText, body), body);
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
	const res = await ask(path, init);
	if (res.status === 202 || res.status === 204) return undefined as T;
	return res.json().catch(() => {
		throw lost();
	});
}

/**
 * Send `body`, a chunk of an upload, into file `index` from byte `offset`. By
 * XMLHttpRequest, which, unlike fetch, tells how much has gone (`progress`).
 * The browser reads a file's slice from disk as it sends it. Throws an
 * ApiError, with status 0 when no answer came or `signal` aborted it.
 */
export function sendChunk(
	id: string,
	index: number,
	offset: number,
	body: Blob,
	progress: (sent: number) => void,
	signal: AbortSignal
): Promise<void> {
	return new Promise((resolve, reject) => {
		const xhr = new XMLHttpRequest();
		xhr.open(
			'PUT',
			`${BASE}/api/uploads/${encodeURIComponent(id)}/files/${index}?offset=${offset}`
		);
		xhr.upload.onprogress = (e) => progress(e.loaded);
		xhr.onload = () => {
			if (xhr.status >= 200 && xhr.status < 300) return resolve();
			let answer: Record<string, unknown> = {};
			try {
				answer = JSON.parse(xhr.responseText);
			} catch {}
			const code = typeof answer.code === 'string' ? answer.code : 'login_required';
			if (xhr.status === 401) unauthorized(code);
			reject(new ApiError(xhr.status, errorText(xhr.status, xhr.statusText, answer), answer));
		};
		xhr.onerror = xhr.onabort = () => reject(lost());
		signal.addEventListener('abort', () => xhr.abort(), { once: true });
		xhr.send(body);
	});
}

const json = (method: string, body: unknown): RequestInit => ({
	method,
	headers: { 'content-type': 'application/json' },
	body: JSON.stringify(body)
});

export const api = {
	session: () => request<Access>('/api/session'),
	/** `path`: the UI's base path, which the session's cookie is for. */
	logout: (path: string) => request<void>('/api/logout', json('POST', { path })),
	status: () => request<Status>('/api/status'),
	albums: (collection: Collection = 'inbox') =>
		request<Album[]>(`/api/albums?collection=${collection}`),
	album: (id: string) => request<AlbumDetail>(`/api/albums/${id}`),
	rescan: () => request<void>('/api/rescan', { method: 'POST' }),
	setup: () => request<SetupResponse>('/api/library/setup'),
	saveSetup: (setup: LibrarySetup) =>
		request<SetupResponse>('/api/library/setup', json('PUT', setup)),
	coverage: () => request<TagCoverage>('/api/inbox/coverage'),
	inboxSetup: () => request<InboxSetupResponse>('/api/inbox/setup'),
	/** `acoustidKey`: a new key, '' to remove it, undefined to keep it. */
	saveInboxSetup: (setup: InboxSetup, acoustidKey?: string) =>
		request<InboxSetupResponse>(
			'/api/inbox/setup',
			json('PUT', { ...setup, acoustid_key: acoustidKey })
		),
	/**
	 * Start looking the album up on MusicBrainz, or get the lookup under way.
	 * `romanize` overrides Inbox setup's Prefer English for this album. `fresh`
	 * starts over, without the saved answers of AcoustID and MusicBrainz.
	 */
	identify: (album_id: string, release_id?: string, romanize?: boolean, fresh = false) =>
		request<IdentifyState>(
			'/api/identify',
			json('POST', { album_id, release_id, romanize, fresh })
		),
	identifyStatus: (album_id: string) =>
		request<IdentifyState>(`/api/identify/${encodeURIComponent(album_id)}`),
	/** Download MusicBrainz's front cover for a release; null when there is none. */
	musicbrainzArt: (release_id: string, group: string | null, front: boolean) =>
		request<MbArt | null>(
			`/api/musicbrainz/art/${release_id}?front=${front}` + (group ? `&group=${group}` : '')
		),
	preview: (structure: string, separator?: string, collection?: string, device = false) => {
		const query = new URLSearchParams({ structure });
		if (separator !== undefined) query.set('separator', separator);
		if (collection !== undefined) query.set('collection', collection);
		if (device) query.set('device', 'true');
		return request<StructurePreview>(`/api/library/preview?${query}`);
	},
	/** The values each custom tag has in the Library. */
	customTagValues: () => request<Record<string, string[]>>('/api/library/custom-tag-values'),
	checkFolder: (path: string) =>
		request<FolderStatus | null>(`/api/fs/check?path=${encodeURIComponent(path)}`),
	importPlan: (album_id: string, edits: ImportEdits = {}) =>
		request<ImportPlan>('/api/import/plan', json('POST', { album_id, edits })),
	/**
	 * `art`: an image chosen for the album, base64-encoded; `musicbrainzArt`: the
	 * release whose MusicBrainz cover to use.
	 */
	importAlbum: (album_id: string, edits: ImportEdits = {}, art?: string, musicbrainzArt?: string) =>
		request<ImportResult>(
			'/api/import',
			json('POST', { album_id, edits, art, musicbrainz_art: musicbrainzArt })
		),
	/**
	 * Delete a Library album's files and show the Inbox album it was copied from again.
	 * `version`: the album's, as shown; 409 if it has changed since.
	 */
	undoImport: (id: string, version: string) =>
		request<{ inbox_id: string; files: number }>(
			`/api/albums/${encodeURIComponent(id)}/undo-import`,
			json('POST', { version })
		),
	/** Undo tag saves, and moves to fit the folder structure. */
	undoSaves: (saves: number[]) => request<UndoneSaves>('/api/saves/undo', json('POST', { saves })),
	/** Into the trash folder Inbox setup names, or outright without one. */
	deleteAlbums: (ids: string[]) =>
		request<DeleteResult>('/api/albums/delete', json('POST', { albums: ids })),
	appearance: () => request<AppearanceResponse>('/api/appearance'),
	saveAppearance: (setup: AppearanceSetup) =>
		request<AppearanceResponse>('/api/appearance', json('PUT', setup)),
	devices: () => request<DevicesResponse>('/api/devices'),
	/** Needs a password login. */
	updateDevice: (id: number, change: { name: string; scope: Scope }) =>
		request<Device>(`/api/devices/${id}`, json('PUT', change)),
	removeDevice: (id: number) => request<void>(`/api/devices/${id}`, { method: 'DELETE' }),
	saveDeviceSync: (id: number, settings: DeviceSettings) =>
		request<DeviceSync>(`/api/devices/${id}/sync/settings`, json('PUT', settings)),
	deviceSyncState: (id: number) => request<DeviceSyncState>(`/api/devices/${id}/sync/state`),
	/** Why devices can't be given Opus files, if they can't. */
	opusSupport: () => request<{ unavailable: string | null }>('/api/sync/opus'),
	deviceSyncAction: (id: number, action: SyncAction) =>
		request<void>(`/api/devices/${id}/sync/action`, json('POST', { action })),
	/** Get a code to pair a device with, replacing `replace`'s entry if given. */
	newPairing: (name: string, scope: Scope, replace: number | null) =>
		request<NewPairing>('/api/pairings', json('POST', { name, scope, replace })),
	pairing: (id: string) => request<PairingStatus>(`/api/pairings/${encodeURIComponent(id)}`),
	/** The code stops working. */
	closePairing: (id: string) =>
		request<void>(`/api/pairings/${encodeURIComponent(id)}`, { method: 'DELETE', keepalive: true }),
	pairingSetup: () => request<PairingSetupResponse>('/api/pairing/setup'),
	savePairingSetup: (setup: PairingSetup) =>
		request<PairingSetupResponse>('/api/pairing/setup', json('PUT', setup)),
	/** Move every Library album to where the saved folder structure puts it. */
	restructureLibrary: () => request<Restructured>('/api/library/restructure', json('POST', {})),
	unhideAll: () =>
		request<{ unhidden: number; hidden: HiddenStats }>('/api/inbox/unhide', { method: 'POST' }),
	uploads: () => request<UploadsInfo>('/api/uploads'),
	startUpload: (folder: string, files: { path: string; size: number }[]) =>
		request<ServerUpload>('/api/uploads', json('POST', { folder, files })),
	upload: (id: string) => request<ServerUpload>(`/api/uploads/${encodeURIComponent(id)}`),
	finishUpload: (id: string) =>
		request<FinishedUpload>(`/api/uploads/${encodeURIComponent(id)}/finish`, { method: 'POST' }),
	/** The Inbox albums with files where an upload went (its `path`), as the last scan found them. */
	uploadAlbums: (path: string) =>
		request<{ albums: string[] }>(`/api/uploads/albums?path=${encodeURIComponent(path)}`),
	cancelUpload: (id: string) =>
		request<void>(`/api/uploads/${encodeURIComponent(id)}`, { method: 'DELETE' }),
	albumTags: (id: string) => request<AlbumTags>(`/api/albums/${id}/tags`),
	/** Throws TagConflict when `body.version` is no longer the album's. */
	writeTags: (id: string, body: TagWrite) =>
		request<TagWriteResult>(`/api/albums/${id}/tags`, json('PUT', body)).catch((e) => {
			if (e instanceof ApiError && e.status === 409)
				throw new TagConflict(e.message, (e.body.album as AlbumDetail | null) ?? null);
			throw e;
		})
};

/** The groups that have some of `kinds`, each with those. */
export const groupKinds = (groups: TagGroup[], kinds: TagKind[]) =>
	groups
		.map((g) => ({ ...g, kinds: kinds.filter((k) => k.group === g.id) }))
		.filter((g) => g.kinds.length);

/** A cover of at least `size` px. */
export const coverUrl = (album: Pick<Album, 'id' | 'cover_version'>, size = 512) =>
	`${BASE}/api/albums/${album.id}/cover?size=${size}${album.cover_version ? `&v=${album.cover_version}` : ''}`;
export const fullCoverUrl = (id: string) => `${BASE}/api/albums/${id}/cover/full`;
/** MusicBrainz's cover, once `api.musicbrainzArt` has downloaded it. */
export const musicbrainzArtUrl = (release_id: string) =>
	`${BASE}/api/musicbrainz/art/${release_id}/image`;
export const streamUrl = (trackId: number) => `${BASE}/api/tracks/${trackId}/stream`;

/** What the desktop app's proxy adds to `/api/hello`'s answer; both null in a browser. */
export async function hello() {
	const { headers } = await ask('/api/hello', { cache: 'no-store' });
	return {
		/** The server the proxy stands for. */
		server: headers.get('coversync-server'),
		/** The versions of the app's interface the app speaks (desktop.svelte.ts). */
		app: headers.get('coversync-app')
	};
}

/**
 * The address other devices reach coversync at. In the desktop app the page
 * comes from a proxy on 127.0.0.1, which names the server it stands for.
 */
export const serverAddress = async () => (await hello()).server ?? `${location.origin}${BASE}/`;
