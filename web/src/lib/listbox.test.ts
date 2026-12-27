import { describe, expect, it } from 'vitest';
import { flat, move, typed } from '#lib/listbox.ts';

const options = (...labels: string[]) =>
	labels.map((l) => ({ value: l, label: l.replace('!', ''), disabled: l.endsWith('!') }));

describe('move', () => {
	// Bugs caught: 0, False positives: 0
	it('steps over what cannot be chosen, and stops at the ends', () => {
		const list = options('a!', 'b', 'c!', 'd', 'e!');
		expect(move(list, -1, 1)).toBe(1);
		expect(move(list, 1, 1)).toBe(3);
		expect(move(list, 3, 1)).toBe(3);
		expect(move(list, 3, -1)).toBe(1);
		expect(move(list, 1, -1)).toBe(1);
		expect(move(list, list.length, -1)).toBe(3);
	});

	// Bugs caught: 0, False positives: 0
	it('goes as far as it can in a longer step', () => {
		const list = options('a', 'b', 'c!', 'd!', 'e');
		expect(move(list, 0, 10)).toBe(4);
		expect(move(list, 0, 2)).toBe(1);
		expect(move(list, 1, 2)).toBe(4);
		expect(move(list, 4, -10)).toBe(0);
	});

	// Bugs caught: 0, False positives: 0
	it('has nowhere to go in a list of nothing to choose', () => {
		expect(move(options('a!'), -1, 1)).toBe(-1);
		expect(move([], 0, -1)).toBe(-1);
	});
});

describe('typed', () => {
	const list = options('None', 'Albums', 'Éditions', 'Singles', 'Soundtracks', 'Sale!');

	// Bugs caught: 0, False positives: 0
	it('goes through the options one letter starts', () => {
		expect(typed(list, 's', 0)).toBe(3);
		expect(typed(list, 's', 3)).toBe(4);
		expect(typed(list, 'ss', 4)).toBe(3);
		expect(typed(list, 'x', 2)).toBe(-1);
	});

	// Bugs caught: 0, False positives: 0
	it('narrows down as more letters come, whatever their case and accents', () => {
		expect(typed(list, 'SO', 3)).toBe(4);
		expect(typed(list, 'ed', 0)).toBe(2);
		expect(typed(list, 'sa', 0)).toBe(-1);
		// A doubled letter that starts a name is that name's.
		expect(typed(options('Air', 'Abba', 'Aaliyah'), 'aa', 0)).toBe(2);
	});
});

// Bugs caught: 0, False positives: 0
it('lists grouped options in the order they are shown', () => {
	const [a, b, c] = options('a', 'b', 'c');
	expect(flat([a, { label: 'Rest', options: [b, c] }])).toEqual([a, b, c]);
});
