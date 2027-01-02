import { expect, it } from 'vitest';
import { nextRows, withSeen, type Rows } from './grid.ts';

/** The rows after `frames` frames with nothing scrolled. */
function settled(built: Rows, seen: Rows, spare: number, count: number, frames = 50) {
	for (let i = 0; i < frames; i++) built = nextRows(built, seen, spare, count);
	return built;
}

// Bugs caught: 0, False positives: 0
it('builds the rows around the screen one per side and frame', () => {
	const seen = { first: 10, last: 13 };
	expect(nextRows(seen, seen, 5, 100)).toEqual({ first: 9, last: 14 });
	expect(settled(seen, seen, 5, 100)).toEqual({ first: 5, last: 18 });
});

// Bugs caught: 0, False positives: 0
it('builds only what is on screen in a frame that has to catch up', () => {
	expect(nextRows({ first: 5, last: 18 }, { first: 18, last: 21 }, 5, 100)).toEqual({
		first: 13,
		last: 21
	});
});

// Bugs caught: 0, False positives: 0
it('keeps dropping the rows far behind while no more may come', () => {
	expect(nextRows({ first: 5, last: 18 }, { first: 18, last: 21 }, 5, 100, false)).toEqual({
		first: 13,
		last: 21
	});
	const seen = { first: 10, last: 13 };
	expect(nextRows(seen, seen, 5, 100, false)).toEqual(seen);
});

// Bugs caught: 0, False positives: 0
it('leaves out the rows a jump went past', () => {
	const seen = { first: 90, last: 93 };
	expect(withSeen({ first: 5, last: 18 }, seen)).toEqual(seen);
	expect(nextRows({ first: 5, last: 18 }, seen, 5, 100)).toEqual(seen);
});

// Bugs caught: 0, False positives: 0
it('stops at both ends of the list', () => {
	expect(settled({ first: 0, last: -1 }, { first: 0, last: 3 }, 5, 6)).toEqual({
		first: 0,
		last: 5
	});
});
