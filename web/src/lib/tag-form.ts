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

/** The value all of `values` are ('' for none), or null when they differ. */
function common(values: string[]): string | null {
	const seen = new Set(values);
	return seen.size <= 1 ? ([...seen][0] ?? '') : null;
}

/** The value every track has for `kind`, or null when they differ. */
export const shared = (values: Values, ids: number[], kind: string) =>
	common(ids.map((id) => valueOf(values, id, kind)));

/** The same for tracks as the server sends them. */
export const albumValue = (tracks: readonly { values: Record<string, string> }[], kind: string) =>
	common(tracks.map((t) => t.values[kind] ?? ''));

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
	const v = value.trim();
	if (!v) return false;
	if (NUMERIC.has(kind)) return !/^\d+(\/\d+)?$/.test(v);
	if (kind === 'date') return !/^\d{4}[\d\-.: TZ]*$/.test(v);
	return false;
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
