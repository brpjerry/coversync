// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { beforeEach, expect, it, vi } from 'vitest';

/** The theme as a freshly loaded page has it. */
async function load() {
	vi.resetModules();
	return import('./theme.svelte');
}
const shown = () => document.documentElement.dataset.theme;

beforeEach(() => localStorage.clear());

// Bugs caught: 0, False positives: 0
it('is the default at first, then the one picked, also after a reload', async () => {
	const { theme } = await load();
	expect([theme.id, shown()]).toEqual(['default', 'default']);
	theme.id = 'oled';
	expect([theme.id, shown()]).toEqual(['oled', 'oled']);
	document.documentElement.dataset.theme = 'default';
	const [, beforePaint] = readFileSync('src/app.html', 'utf8').split(/<\/?script>/);
	new Function(beforePaint)();
	expect(shown()).toBe('oled');
	expect((await load()).theme.id).toBe('oled');
});

// Bugs caught: 0, False positives: 0
it('is the default when the one picked is gone', async () => {
	localStorage.setItem('coversync.theme', 'gone');
	expect([(await load()).theme.id, shown()]).toEqual(['default', 'default']);
});

// Bugs caught: 0, False positives: 0
it('has a look for every theme on the list', async () => {
	const css = readFileSync('src/themes.css', 'utf8');
	for (const { id } of (await load()).THEMES) expect(css).toContain(`[data-theme='${id}'] {`);
});
