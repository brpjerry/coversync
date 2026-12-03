import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

/** The player as a freshly loaded page has it. */
async function load() {
	vi.resetModules();
	return (await import('./player.svelte')).player;
}

describe('volume', () => {
	const stored = new Map<string, string>();

	beforeEach(() => {
		stored.clear();
		vi.stubGlobal('localStorage', {
			getItem: (k: string) => stored.get(k) ?? null,
			setItem: (k: string, v: string) => stored.set(k, v)
		});
	});
	afterEach(() => vi.unstubAllGlobals());

	// Bugs caught: 0, False positives: 0
	it('starts full, then where it was left', async () => {
		const first = await load();
		expect(first.volume).toBe(1);
		first.setVolume(0.4);
		expect((await load()).volume).toBe(0.4);
		first.setVolume(0);
		expect((await load()).volume).toBe(0);
	});

	// Bugs caught: 0, False positives: 0
	it('starts full when what is stored is no volume', async () => {
		(await load()).setVolume(0.4);
		const [key] = stored.keys();
		for (const value of ['', 'loud', '-1', '2']) {
			stored.set(key, value);
			expect((await load()).volume, JSON.stringify(value)).toBe(1);
		}
	});
});
