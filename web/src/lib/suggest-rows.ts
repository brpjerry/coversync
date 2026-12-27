import type { Identification, ImportEdits, ImportTrack } from './api';
import { presetPick, type TickPreset } from './batch.svelte';

/** What a suggestion row covers: one album-wide value, one track's, or one kind across tracks. */
export type Scope = 'album' | 'track' | 'bundle';

export interface Row {
	key: string;
	kind: string;
	scope: Scope;
	/** Tracks it applies to, with the value for each, as edited here. */
	ids: number[];
	values: Record<number, string>;
	/** MusicBrainz's value for each track, before any edits. */
	suggested: Record<number, string>;
	/** The value shown: the album-wide one, or an example for a bundle. */
	value: string;
	current: string | null;
	/** Album rows whose tracks have different current values. */
	mixed: boolean;
	/** Every track it covers has the tag empty. */
	fill: boolean;
	/** Shown up front, rather than under "More tags". */
	core: boolean;
	/** The import dialog has fields for it: accepting fills them in. */
	field: 'track' | 'album' | null;
	/** A romanized value: MusicBrainz's in the original script. */
	original: string | null;
	/** Every track it covers has `original` now: it only romanizes the tag. */
	romanizes: boolean;
	/** Sort name for a differing artist/album_artist: follows accepting that artist. */
	followsArtist: boolean;
}

const SORT_PARENT: Record<string, string> = {
	artist_sort: 'artist',
	album_artist_sort: 'album_artist'
};

/** The artist tag a sort-name kind sorts, or null for other kinds. */
export function sortParent(kind: string): string | null {
	return SORT_PARENT[kind] ?? null;
}

/** The current value shown for a tag that can't be read. */
const UNREADABLE = "can't be read";

const num = (v: string) => /^\d+/.exec(v.trim())?.[0];

/** Whether a value typed before the dialog already says what MusicBrainz does. */
export function sameSuggestionValue(kind: string, a: string, b: string): boolean {
	if (/_(number|total)$/.test(kind)) return num(a) === num(b);
	return a.trim() === b.trim();
}

/**
 * Whether an album row fills the dialog's album field, which every track gets:
 * the tracks it leaves out have the value already, or the year of a date.
 */
export function fillsAlbumField(row: Row, tracks: readonly ImportTrack[]) {
	const value = row.suggested[row.ids[0]];
	const has = (own = '') => own === value || (/^\d{4}$/.test(own) && value.startsWith(`${own}-`));
	return (
		row.scope === 'album' && tracks.every((t) => row.ids.includes(t.id) || has(t.values[row.kind]))
	);
}

export interface BuildRowsOptions {
	tracks: readonly ImportTrack[];
	base: ImportEdits;
	order: readonly string[];
	albumKinds: readonly string[];
	coreKinds: readonly string[];
	fields: { track: readonly string[]; album: readonly string[] };
}

/** Group per-track MusicBrainz suggestions into album, track, and bundle rows. */
export function buildSuggestionRows(r: Identification, opts: BuildRowsOptions): Row[] {
	const { tracks, base, order, albumKinds, coreKinds, fields } = opts;
	type Entry = {
		id: number;
		current: string | null;
		value: string;
		original: string | null;
		romanizes: boolean;
		followsArtist: boolean;
	};
	const byKind = new Map<string, Entry[]>();
	const unreadableOn = new Map(tracks.map((t) => [t.id, t.unreadable]));
	for (const t of r.tracks) {
		for (const s of t.suggestions) {
			const typed = base[t.id]?.[s.kind];
			if (typed !== undefined && sameSuggestionValue(s.kind, typed, s.value)) continue;
			// A tag that can't be read isn't empty: only the user ticks what replaces it.
			const unreadable = typed === undefined && unreadableOn.get(t.id)?.includes(s.kind);
			const current = (typed ?? s.current)?.trim() || (unreadable ? UNREADABLE : null);
			const original = s.original ?? null;
			const romanizes =
				typed === undefined
					? !!s.romanizes
					: !!original && sameSuggestionValue(s.kind, typed, original);
			let followsArtist = !!s.follows_artist;
			const parent = sortParent(s.kind);
			if (parent && base[t.id]?.[parent] !== undefined) {
				const typedParent = base[t.id][parent];
				const parentSug = t.suggestions.find((x) => x.kind === parent);
				if (parentSug) {
					followsArtist = !(
						!typedParent.trim() ||
						sameSuggestionValue(parent, typedParent, parentSug.value) ||
						(!!parentSug.original && sameSuggestionValue(parent, typedParent, parentSug.original))
					);
				}
			}
			const list = byKind.get(s.kind) ?? [];
			list.push({ id: t.id, current, value: s.value, original, romanizes, followsArtist });
			byKind.set(s.kind, list);
		}
	}
	const kinds = [...byKind.keys()].sort((a, b) => order.indexOf(a) - order.indexOf(b));
	const out: Row[] = [];
	for (const kind of kinds) {
		const entries = byKind.get(kind)!;
		const field = fields.track.includes(kind)
			? 'track'
			: fields.album.includes(kind)
				? 'album'
				: null;
		const uniform = entries.every((e) => e.value === entries[0].value);
		const parentKind = sortParent(kind);
		// A sort name following its artist goes with the artist row its track is
		// in (built already, as sort kinds come after artists in `order`).
		const parentOf = (e: Entry) =>
			e.followsArtist && parentKind
				? `follows:${out.find((r) => r.kind === parentKind && r.ids.includes(e.id))?.key ?? ''}`
				: '';
		const sameFollows = new Set(entries.map(parentOf)).size === 1;
		const core = coreKinds.includes(kind) || field !== null;
		const row = (key: string, scope: Scope, list: Entry[]): Row => {
			const values = () => Object.fromEntries(list.map((e) => [e.id, e.value]));
			const same = (get: (e: Entry) => string | null) => new Set(list.map(get)).size === 1;
			const mixed = !same((e) => e.current);
			const made: Row = {
				key,
				kind,
				scope,
				ids: list.map((e) => e.id),
				values: values(),
				suggested: values(),
				value: list[0].value,
				current: mixed ? null : list[0].current,
				mixed,
				fill: list.every((e) => !e.current),
				core,
				field,
				original: same((e) => e.original) ? list[0].original : null,
				romanizes: list.every((e) => e.romanizes),
				followsArtist: list[0].followsArtist
			};
			if (field === 'album' && !fillsAlbumField(made, tracks)) made.field = null;
			return made;
		};
		const all = row(`album:${kind}`, 'album', entries);
		// One row for the album when every track gets the same value: album
		// tags, and track tags making the same change everywhere (an artist).
		const shared =
			uniform &&
			sameFollows &&
			(albumKinds.includes(kind) ? field !== 'track' : !all.mixed && entries.length > 1);
		if (shared) {
			out.push(all);
		} else if (core) {
			out.push(...entries.map((e) => row(`${e.id}:${kind}`, 'track', [e])));
		} else {
			const bundles = Map.groupBy(entries, (e) => {
				const by = parentOf(e);
				return `bundle:${kind}:${!e.current}${by ? `:${by}` : ''}`;
			});
			// Those not tied to an artist first, and of each the empty tags.
			out.push(
				...[...bundles]
					.map(([key, part]) => row(key, 'bundle', part))
					.sort(
						(a, b) =>
							Number(a.followsArtist) - Number(b.followsArtist) || Number(b.fill) - Number(a.fill)
					)
			);
		}
	}
	return out;
}

/** Whether every track in `sortRow` has its parent artist suggestion accepted (or none pending). */
export function allParentsAccepted(
	rows: readonly Row[],
	sortRow: Row,
	isOn: (row: Row) => boolean
): boolean {
	const parent = sortParent(sortRow.kind);
	if (!parent) return true;
	return sortRow.ids.every((id) => {
		const parentRow = rows.find((r) => r.kind === parent && r.ids.includes(id));
		return !parentRow || isOn(parentRow);
	});
}

/** Whether `applyDefaults` should tick `row` automatically. */
export function shouldAutoTick(
	rows: readonly Row[],
	row: Row,
	preset: TickPreset | undefined,
	isOn: (row: Row) => boolean
): boolean {
	const want = preset ? presetPick[preset](row) : (row.fill && !row.followsArtist) || row.romanizes;
	if (!want) return false;
	return !row.followsArtist || allParentsAccepted(rows, row, isOn);
}

/**
 * Dependent `artist_sort` / `album_artist_sort` rows to sync after toggling
 * an `artist` or `album_artist` row to `on`.
 */
export function linkedSortRowsToSync(
	rows: readonly Row[],
	artistRow: Row,
	on: boolean,
	isOn: (row: Row) => boolean
): Row[] {
	const touched = new Set(artistRow.ids);
	const out: Row[] = [];
	for (const sortRow of rows) {
		if (sortParent(sortRow.kind) !== artistRow.kind || !sortRow.followsArtist) continue;
		if (!sortRow.ids.some((id) => touched.has(id))) continue;
		if (on) {
			if (!isOn(sortRow) && allParentsAccepted(rows, sortRow, isOn)) out.push(sortRow);
		} else if (isOn(sortRow)) {
			out.push(sortRow);
		}
	}
	return out;
}
