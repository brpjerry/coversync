// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { keepCover } from '#lib/kept-covers.ts';

// Bugs caught: 0, False positives: 0
it('knows a cover it has kept, and lets go of those shown longest ago', () => {
	expect(keepCover('/a')).toBe(false);
	expect(keepCover('/b')).toBe(false);
	expect(keepCover('/a')).toBe(true);
	for (let i = 0; i < 499; i++) keepCover(`/more/${i}`);
	expect(keepCover('/a')).toBe(true);
	expect(keepCover('/b')).toBe(false);
});
