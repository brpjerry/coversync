import { describe, expect, it } from 'vitest';
import { filterSuggestions } from './autocomplete';

describe('autocomplete', () => {
	// Bugs caught: 0, False positives: 0
	it('filters case- and diacritic-insensitively with prefix matches first', () => {
		const options = ['Made in Abyss', 'Nichijou', 'Non Non Biyori', 'Café Alpha'];

		// Nothing typed: all, in their order.
		expect(filterSuggestions(options, '')).toEqual(options);
		expect(filterSuggestions(options, '   ')).toEqual(options);

		// Prefix matches come before substring matches.
		expect(filterSuggestions(options, 'n')).toEqual([
			'Nichijou',
			'Non Non Biyori',
			'Made in Abyss'
		]);

		// Diacritic and case folding.
		expect(filterSuggestions(options, 'cafe')).toEqual(['Café Alpha']);
		expect(filterSuggestions(options, 'ABYSS')).toEqual(['Made in Abyss']);
		expect(filterSuggestions(options, 'zzz')).toEqual([]);
	});
});
