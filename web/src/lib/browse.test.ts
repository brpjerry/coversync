import { describe, expect, it } from 'vitest';
import { collection, isSetup, parseView } from './browse';

describe('views', () => {
	// Bugs caught: 0, False positives: 0
	it('puts custom-tags-setup under library', () => {
		expect(parseView('custom-tags-setup')).toBe('custom-tags-setup');
		expect(collection('custom-tags-setup')).toBe('library');
		expect(isSetup('custom-tags-setup')).toBe(true);
	});
});
