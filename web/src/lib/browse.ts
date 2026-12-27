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

/** The view named in a URL's `?view=`. */
export function parseView(v: string | null): View {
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

/** Preferences kept in this browser. */
export const readPref = (key: string, fallback: string) => localStorage.getItem(key) ?? fallback;
export const writePref = (key: string, value: string) => localStorage.setItem(key, value);
