import type { ImportEdits, ImportTrack } from './api';
import { albumValue } from './tag-form';

export interface ImportEditsInput {
	tracks: readonly ImportTrack[];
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
		clears: custom.has(k) && !required.includes(k) && albumValue(tracks, k) !== null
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
