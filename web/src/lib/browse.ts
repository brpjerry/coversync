// How the album grid is browsed: which collection, in which order.

/**
 * The inbox is the scanned on-disk files; the library is what coversync
 * manages. Each has a setup screen (the library's custom tags & collections
 * one of their own), appearance covers the browser itself, and sync setup
 * the devices the library will sync to.
 */
export type View =
	| 'inbox'
	| 'inbox-setup'
	| 'library'
	| 'library-setup'
	| 'custom-tags-setup'
	| 'appearance'
	| 'sync-setup';
export const VIEWS: View[] = [
	'inbox',
	'inbox-setup',
	'library',
	'library-setup',
	'custom-tags-setup',
	'appearance',
	'sync-setup'
];

/** The view named in a URL's `?view=`; accepts legacy aliases `setup` and `collections-setup`. */
export function parseView(v: string | null): View {
	if (v === 'setup') return 'library-setup';
	if (v === 'collections-setup' || v === 'custom-tags') return 'custom-tags-setup';
	return VIEWS.includes(v as View) ? (v as View) : 'inbox';
}

/** The collection (top tab) a view belongs to, if any. */
export function collection(v: View): 'inbox' | 'library' | null {
	if (v === 'appearance' || v === 'sync-setup') return null;
	return v.startsWith('library') || v === 'custom-tags-setup' ? 'library' : 'inbox';
}
export const isSetup = (v: View) => v.endsWith('-setup') || v === 'appearance';

/** A sort: a tag kind id, or 'added'. Which ones the sort menu offers is set in Appearance. */
export type Sort = string;

/** Earlier builds stored these names for the original four tabs. */
const OLD_SORTS: Record<string, Sort> = {
	artist: 'album_artist',
	title: 'album',
	year: 'date'
};
export const migrateSort = (s: string) => OLD_SORTS[s] ?? s;

/** Preferences storage refused (blocked, or full): kept for this page instead. */
const unsaved = new Map<string, string>();

/** A localStorage-backed preference; storage can be unavailable, so failures are ignored. */
export function readPref<T>(key: string, valid: (v: unknown) => v is T, fallback: T): T {
	try {
		const v = unsaved.get(key) ?? localStorage.getItem(key);
		return valid(v) ? v : fallback;
	} catch {
		return fallback;
	}
}

export function writePref(key: string, value: string) {
	try {
		localStorage.setItem(key, value);
		unsaved.delete(key);
	} catch {
		unsaved.set(key, value);
	}
}
