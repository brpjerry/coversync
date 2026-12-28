import type { ImportEdits, ImportPlan } from './api';

export interface ImportEditsInput {
	tracks: readonly ImportPlan['tracks'][number][];
	base: ImportEdits;
	/** Suggestions accepted for tags without a field. */
	accepted: ImportEdits;
	albumCols: readonly string[];
	trackCols: readonly string[];
	custom: ReadonlySet<string>;
	/** The album fields that need a value. */
	required: readonly string[];
	/** What a track's field holds, or the album's (`id` null). */
	value: (id: number | null, kind: string) => string;
	collection: string;
}

/** Whether every track in the plan currently has the same value for `kind`. */
export function tracksAgreeOn(
	tracks: readonly ImportPlan['tracks'][number][],
	kind: string
): boolean {
	const first = tracks[0]?.values[kind] ?? '';
	return tracks.every((t) => (t.values[kind] ?? '') === first);
}

/** Shared initial value across all tracks, or empty string if tracks differ. */
export function sharedTrackValue(
	tracks: readonly ImportPlan['tracks'][number][],
	kind: string
): string {
	return tracksAgreeOn(tracks, kind) ? (tracks[0]?.values[kind] ?? '') : '';
}

/**
 * The tag edits an import sends, by track: what was typed where it differs from
 * the file. A blank field clears only a custom tag: for the album one that isn't
 * required and that every track shares, for a track any.
 */
export function buildImportEdits(input: ImportEditsInput): ImportEdits {
	const { tracks, custom, required, collection } = input;
	const out: ImportEdits = structuredClone(input.base);
	const set = (id: number, values: Record<string, string>) =>
		Object.assign((out[id] ??= {}), values);
	for (const [id, values] of Object.entries(input.accepted)) set(+id, values);

	const album = input.albumCols.map((k) => ({
		k,
		value: input.value(null, k),
		clears: custom.has(k) && !required.includes(k) && tracksAgreeOn(tracks, k)
	}));
	for (const t of tracks) {
		const write = (k: string, value: string, clears: boolean) => {
			const typed = value.trim();
			if ((typed || clears) && typed !== (t.values[k] ?? '')) set(t.id, { [k]: typed });
		};
		for (const { k, value, clears } of album) write(k, value, clears);
		for (const k of input.trackCols) write(k, input.value(t.id, k), custom.has(k));
		write('collection', collection, true);
	}
	return out;
}
