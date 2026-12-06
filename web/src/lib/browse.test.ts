import { afterEach, describe, expect, it, vi } from 'vitest';
import { collection, isSetup, parseView, readPref, writePref } from './browse';

const isString = (v: unknown): v is string => typeof v === 'string';

describe('views', () => {
	// Bugs caught: 0, False positives: 0
	it('parses custom-tags-setup and legacy collections-setup aliases under library', () => {
		expect(parseView('custom-tags-setup')).toBe('custom-tags-setup');
		expect(parseView('collections-setup')).toBe('custom-tags-setup');
		expect(parseView('custom-tags')).toBe('custom-tags-setup');
		expect(collection('custom-tags-setup')).toBe('library');
		expect(isSetup('custom-tags-setup')).toBe(true);
	});
});

describe('preferences', () => {
	afterEach(() => vi.unstubAllGlobals());

	it('keeps one storage refuses for the page, until a write succeeds', () => {
		const stored = new Map<string, string>();
		let full = true;
		vi.stubGlobal('localStorage', {
			getItem: (k: string) => stored.get(k) ?? null,
			setItem: (k: string, v: string) => {
				if (full) throw new DOMException('full', 'QuotaExceededError');
				stored.set(k, v);
			}
		});
		writePref('coversync.test', 'Anime');
		expect(readPref('coversync.test', isString, '')).toBe('Anime');
		// Picking None is a value too.
		writePref('coversync.test', '');
		expect(readPref('coversync.test', isString, 'x')).toBe('');
		full = false;
		writePref('coversync.test', 'Love Live');
		// Another tab's change shows once this page's is saved.
		stored.set('coversync.test', 'Other tab');
		expect(readPref('coversync.test', isString, '')).toBe('Other tab');
	});
});
