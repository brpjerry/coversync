import type { Collection } from './api';

/**
 * The Inbox is the scanned files on disk, the Library what coversync manages.
 * Both have setup screens. Appearance is about how both are shown, and Sync
 * setup about the devices that sync the Library.
 */
export const VIEWS = [
	'inbox',
	'inbox-setup',
	'library',
	'library-setup',
	'custom-tags-setup',
	'appearance',
	'sync-setup'
] as const;
export type View = (typeof VIEWS)[number];

/** The view named in a URL's `?view=`. */
export function parseView(v: string | null): View {
	return VIEWS.includes(v as View) ? (v as View) : 'inbox';
}

/** The collection a view belongs to, if any. */
export function collection(v: View): Collection | null {
	if (v === 'appearance' || v === 'sync-setup') return null;
	return v.startsWith('library') || v === 'custom-tags-setup' ? 'library' : 'inbox';
}
export const isSetup = (v: View) => v.endsWith('-setup') || v === 'appearance';

/** A tag kind id, or 'added'. Appearance sets which ones the menu offers. */
export type Sort = string;

/** Preferences kept in this browser. */
export const readPref = (key: string, fallback: string) => localStorage.getItem(key) ?? fallback;
export const writePref = (key: string, value: string) => localStorage.setItem(key, value);
