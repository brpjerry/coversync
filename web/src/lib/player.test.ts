import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Album, Track } from './api';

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
	it('is kept through muting, which is forgotten', async () => {
		const first = await load();
		first.setVolume(0.4);
		first.toggleMute();
		expect(first.muted).toBe(true);
		const next = await load();
		expect(next.volume).toBe(0.4);
		expect(next.muted).toBe(false);
	});
});

describe('loading', () => {
	beforeEach(() => {
		vi.stubGlobal('localStorage', { getItem: () => null });
		vi.stubGlobal('navigator', {});
	});
	afterEach(() => vi.unstubAllGlobals());

	/** The player with a track in it, and its audio element, which does nothing by itself. */
	async function playing() {
		const audio = Object.assign(new EventTarget(), { play: async () => {} });
		vi.stubGlobal(
			'Audio',
			class {
				constructor() {
					return audio;
				}
			}
		);
		const player = await load();
		player.playAlbum({ id: 'x' } as Album, [{ id: 1 } as Track]);
		audio.dispatchEvent(new Event('play'));
		return { player, audio };
	}

	// The events are those that Firefox and Chromium send.
	// Bugs caught: 0, False positives: 0
	it.each([
		['a stall', ['canplay', 'playing']],
		['a seek', ['timeupdate', 'seeked', 'canplay', 'playing']],
		['a pause', ['timeupdate', 'pause']],
		['another source', ['emptied']]
	])('shows from `waiting` until the last event of %s', async (_, events) => {
		const { player, audio } = await playing();
		expect(player.buffering).toBe(false);
		audio.dispatchEvent(new Event('waiting'));
		for (const event of events) {
			expect(player.buffering).toBe(true);
			audio.dispatchEvent(new Event(event));
		}
		expect(player.buffering).toBe(false);
	});

	// Bugs caught: 0, False positives: 0
	it('ends, and playing too, when the stream fails', async () => {
		const { player, audio } = await playing();
		audio.dispatchEvent(new Event('waiting'));
		expect(player).toMatchObject({ playing: true, buffering: true });
		audio.dispatchEvent(new Event('error'));
		expect(player).toMatchObject({ playing: false, buffering: false });
	});
});
