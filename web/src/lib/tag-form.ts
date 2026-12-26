// The tag editor's model: every track's value of every tag kind, as the
// album's files have them and as edited, with album-wide fields over them.

/** Track id -> tag kind (catalog id) -> value; '' where the track has none. */
export type Values = Record<number, Record<string, string>>;

/** Album-wide fields shown up front, then the per-track table's columns. */
export const ALBUM_CORE = ['album', 'album_artist', 'date', 'genre'] as const;
export const TRACK_CORE = ['track_number', 'disc_number', 'title', 'artist'] as const;
export const CORE: readonly string[] = [...ALBUM_CORE, ...TRACK_CORE];

/** Kinds whose values run over several lines. */
export const MULTILINE = new Set(['lyrics', 'comment', 'description']);
/** Kinds whose values are numbers. */
export const NUMERIC = new Set(['track_number', 'track_total', 'disc_number', 'disc_total']);

/** A track's value of `kind`, '' when it has none. */
export const valueOf = (values: Values, id: number, kind: string) => values[id]?.[kind] ?? '';

/** The value every track has for `kind`, or null when they differ. */
export function shared(values: Values, ids: number[], kind: string): string | null {
	const seen = new Set(ids.map((id) => valueOf(values, id, kind)));
	return seen.size <= 1 ? ([...seen][0] ?? '') : null;
}

/**
 * Type `value` into the album-wide field of `kind`: every track gets it.
 * Emptying a field the tracks differed in keeps each track's own value, as
 * an album-wide field left empty does; emptying one they agreed on clears it.
 */
export function setAll(form: Values, base: Values, ids: number[], kind: string, value: string) {
	const keep = value === '' && shared(base, ids, kind) === null;
	for (const id of ids) {
		form[id] ??= {};
		form[id][kind] = keep ? valueOf(base, id, kind) : value;
	}
}

/** Whether track `id`'s `kind` was edited. */
export const changed = (form: Values, base: Values, id: number, kind: string) =>
	valueOf(form, id, kind) !== valueOf(base, id, kind);

/** Every kind any track has, or was given, a value for. */
export function kindsIn(...all: Values[]): Set<string> {
	const out = new Set<string>();
	for (const values of all)
		for (const track of Object.values(values))
			for (const [kind, v] of Object.entries(track)) if (v !== '') out.add(kind);
	return out;
}

/** The edits, by track: each edited kind's new value ('' removes it). */
export function edits(form: Values, base: Values, ids: number[]): Values {
	const out: Values = {};
	for (const id of ids) {
		const kinds = new Set([...Object.keys(form[id] ?? {}), ...Object.keys(base[id] ?? {})]);
		const edited: Record<string, string> = {};
		for (const kind of kinds)
			if (changed(form, base, id, kind)) edited[kind] = valueOf(form, id, kind);
		if (Object.keys(edited).length) out[id] = edited;
	}
	return out;
}

/**
 * How many changes there are: a kind set alike on every track (an
 * album-wide field) counts once, one that differs per track once per track
 * edited.
 */
export function changeCount(form: Values, base: Values, ids: number[]) {
	const byKind = new Map<string, number>();
	for (const track of Object.values(edits(form, base, ids)))
		for (const kind of Object.keys(track)) byKind.set(kind, (byKind.get(kind) ?? 0) + 1);
	let n = 0;
	for (const [kind, tracks] of byKind) n += shared(form, ids, kind) !== null ? 1 : tracks;
	return n;
}

/**
 * Numbers and dates the server would refuse; other kinds take any text. A
 * date only has to look like one here (a four-digit year, then digits,
 * dashes, dots, colons, spaces, T or Z): the server refuses, with a
 * message, one lofty wouldn't read whole (a time after a space, a month 13),
 * so nothing it would lose is written.
 */
export function invalid(kind: string, value: string): boolean {
	// Trimmed as the server trims (Rust's whitespace includes U+0085, which
	// JavaScript's trim doesn't: as a tab, it's trimmed too).
	const v = value.replace(/\u0085/g, '\t').trim();
	if (!v) return false;
	if (NUMERIC.has(kind)) return !/^\d+(\/\d+)?$/.test(v);
	if (kind === 'date') return !/^(?=[ \d]*\d)[ \d]{4}[\d\-.: TZ]*$/.test(v);
	return false;
}

/**
 * Edits whose save was refused because the album had changed elsewhere,
 * kept to put on top of the album as it is now.
 */
export interface TagDraft {
	/** The values the edits were made on. */
	base: Values;
	/** The edits, by track (see `edits`). */
	edits: Values;
	/** Where each track's file was: an id freed by a removed track can name a new one. */
	paths: Record<number, string>;
}

/** A track as an album's details list it: where its file is, and was. */
export interface PlacedTrack {
	id: number;
	rel_path: string;
	/** Paths a tag save moved it from. */
	moved_from?: string[];
}

/**
 * Whether `tracks` still have the draft's track `id`: under that id and at
 * the same path, or one a save moved it from, as an id freed by a track
 * removed can name a new one.
 */
export function stillHere(draft: TagDraft, tracks: PlacedTrack[], id: number): boolean {
	const was = draft.paths[id];
	return tracks.some(
		(t) => t.id === id && (t.rel_path === was || (t.moved_from ?? []).includes(was))
	);
}

/** How many tracks a draft edited that `tracks` no longer have: those edits can't be put back. */
export function lostTracks(draft: TagDraft, tracks: PlacedTrack[]): number {
	return Object.keys(draft.edits).filter((id) => !stillHere(draft, tracks, +id)).length;
}

/** `values` with a kept draft's edits on top, on the tracks `here` says are still the same. */
export function withKept(values: Values, kept: TagDraft, here: (id: number) => boolean): Values {
	for (const [id, edited] of Object.entries(kept.edits)) {
		if (!here(+id)) continue;
		values[+id] ??= {};
		Object.assign(values[+id], edited);
	}
	return values;
}

/**
 * What changed elsewhere since a kept draft was made: each track's kinds
 * whose value differs from the draft's base, with the value it had then;
 * null for a track that has joined since (or isn't the same one).
 */
export function changedElsewhere(
	kept: TagDraft,
	now: Values,
	here: (id: number) => boolean
): Record<number, Record<string, string | null>> {
	const out: Record<number, Record<string, string | null>> = {};
	for (const [key, values] of Object.entries(now)) {
		const id = +key;
		const old = here(id) ? kept.base[id] : undefined;
		const kinds = new Set([...Object.keys(values), ...Object.keys(old ?? {})]);
		const fields: Record<string, string | null> = {};
		for (const kind of kinds) {
			const was = old ? (old[kind] ?? '') : null;
			if (was !== (values[kind] ?? '')) fields[kind] = was;
		}
		if (Object.keys(fields).length) out[id] = fields;
	}
	return out;
}

/**
 * How the read-only tags look across the album: each key once, with its
 * values (a key can be there several times on one track), shared when every
 * track has the same ones, or else each track's.
 */
export function otherTags(
	tracks: { id: number; other: [string, string][] }[]
): { key: string; values: string[] | null; tracks: { id: number; values: string[] }[] }[] {
	const keys: string[] = [];
	const byKey = new Map<string, Map<number, string[]>>();
	for (const t of tracks) {
		for (const [key, value] of t.other) {
			if (!byKey.has(key)) {
				byKey.set(key, new Map());
				keys.push(key);
			}
			const per = byKey.get(key)!;
			if (!per.has(t.id)) per.set(t.id, []);
			per.get(t.id)!.push(value);
		}
	}
	return keys.map((key) => {
		const per = byKey.get(key)!;
		const rows = [...per].map(([id, values]) => ({ id, values }));
		const same = new Set(rows.map((r) => JSON.stringify(r.values))).size === 1;
		return {
			key,
			values: per.size === tracks.length && same ? rows[0].values : null,
			tracks: rows
		};
	});
}
