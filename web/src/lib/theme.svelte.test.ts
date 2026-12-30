// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { beforeEach, expect, it, vi } from 'vitest';

/** The theme as a freshly loaded page has it. */
async function load() {
	vi.resetModules();
	return import('./theme.svelte');
}
const shown = () => document.documentElement.dataset.theme;

beforeEach(() => {
	localStorage.clear();
	vi.unstubAllGlobals();
});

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
it('has a look for every theme on the list, also for what the desktop app draws', async () => {
	const css = readFileSync('src/themes.css', 'utf8');
	const qml = readFileSync('../apps/desktop-linux/src/Look.qml', 'utf8');
	for (const { id } of (await load()).THEMES) {
		expect(css).toContain(`[data-theme='${id}'] {`);
		if (id !== 'default') expect(qml).toContain(`"${id}": {`);
	}
});

// Bugs caught: 0, False positives: 0
it('is the desktop app’s, which hears of a new pick', async () => {
	let kept: string | null = null;
	vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
		if (url.endsWith('/set-theme')) kept = JSON.parse(init!.body as string).theme;
		return Response.json(
			url.endsWith('/capabilities') ? { features: ['theme'], theme: kept } : {},
			{ headers: { 'Coversync-App': '1' } }
		);
	});
	/** Opens a server's UI in the app. */
	async function open() {
		const { theme } = await load();
		await (await import('./desktop.svelte')).desktopApp.detect();
		theme.meetApp();
		return theme;
	}
	localStorage.setItem('coversync.theme', 'oled');
	await open();
	expect(kept).toBe('oled');
	// Another server, with a storage of its own.
	localStorage.clear();
	const theme = await open();
	expect([theme.id, shown(), localStorage.getItem('coversync.theme')]).toEqual([
		'oled',
		'oled',
		'oled'
	]);
	theme.id = 'default';
	expect(kept).toBe('default');
	// A theme this UI doesn't have is kept for those that do, and overrides a stale local pick.
	localStorage.setItem('coversync.theme', 'oled');
	kept = 'newer';
	expect((await open()).id).toBe('default');
	expect(kept).toBe('newer');
});
