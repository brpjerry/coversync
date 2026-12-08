import type { ImportEdits, ImportPlan } from './api';

export interface ImportEditsInput {
	tracks: readonly ImportPlan['tracks'][number][];
	base: ImportEdits;
	accepted: ImportEdits;
	failing: readonly string[];
	disagree: readonly string[];
	albumCols: readonly string[];
	albumCustomIds: readonly string[];
	trackCustomIds: readonly string[];
	customIdSet: ReadonlySet<string>;
	albumValues: Readonly<Record<string, string>>;
	trackValues: Readonly<Record<number, Readonly<Record<string, string>>>>;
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

/** Build the outgoing per-track tag edits for the import dialog. */
export function buildImportEdits(input: ImportEditsInput): ImportEdits {
	const {
		tracks,
		base,
		accepted,
		failing,
		disagree,
		albumCols,
		albumCustomIds,
		trackCustomIds,
		customIdSet,
		albumValues,
		trackValues,
		collection
	} = input;

	const out: ImportEdits = structuredClone(base);
	for (const [id, values] of Object.entries(accepted)) Object.assign((out[+id] ??= {}), values);
	const editable = new Set([...failing, ...disagree, ...albumCustomIds, ...trackCustomIds]);
	const original = (t: ImportPlan['tracks'][number], k: string) => t.values[k] ?? '';

	for (const t of tracks) {
		for (const k of editable) {
			if (k === 'collection') continue;
			const isCustom = customIdSet.has(k);
			if (albumCols.includes(k)) {
				const typed = (albumValues[k] ?? '').trim();
				if (isCustom && !failing.includes(k) && !disagree.includes(k)) {
					if (typed) {
						if (typed !== original(t, k)) (out[t.id] ??= {})[k] = typed;
					} else if (tracksAgreeOn(tracks, k) && original(t, k)) {
						(out[t.id] ??= {})[k] = '';
					}
				} else {
					const v = typed || accepted[t.id]?.[k] || original(t, k);
					if (v && v !== original(t, k)) (out[t.id] ??= {})[k] = v;
				}
			} else {
				const v = (trackValues[t.id]?.[k] ?? '').trim();
				if (isCustom) {
					if (v !== original(t, k)) (out[t.id] ??= {})[k] = v;
				} else if (v && v !== original(t, k)) {
					(out[t.id] ??= {})[k] = v;
				}
			}
		}
		if (collection !== (t.values.collection ?? '')) (out[t.id] ??= {}).collection = collection;
	}
	return out;
}
