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

	// Bugs caught: 0, False positives: 0
	it('starts full when what is stored is no volume', async () => {
		(await load()).setVolume(0.4);
		const [key] = stored.keys();
		for (const value of ['', ' ', 'loud', '-1', '2']) {
			stored.set(key, value);
			expect((await load()).volume, JSON.stringify(value)).toBe(1);
		}
	});
});

describe('time', () => {
	class FakeAudio extends EventTarget {
		paused = true;
		currentTime = 0;
		play() {
			this.paused = false;
			this.dispatchEvent(new Event('play'));
			return Promise.resolve();
		}
		pause() {
			this.paused = true;
			this.dispatchEvent(new Event('pause'));
		}
	}

	beforeEach(() => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
	});
	afterEach(() => {
		vi.useRealTimers();
		vi.unstubAllGlobals();
	});

	// Bugs caught: 0, False positives: 0
	it.each([
		['four minutes', 240_000],
		['unknown', 0]
	])('follows the music in small steps until paused (length: %s)', async (_, duration_ms) => {
		let audio!: FakeAudio;
		let reads = 0;
		vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
		vi.stubGlobal('HTMLMediaElement', { HAVE_FUTURE_DATA: 3 });
		vi.stubGlobal('navigator', {});
		vi.stubGlobal('requestAnimationFrame', (f: () => void) => setTimeout(f, 8));
		vi.stubGlobal('cancelAnimationFrame', (id: number) => clearTimeout(id));
		vi.stubGlobal(
			'Audio',
			class extends FakeAudio {
				constructor() {
					super();
					audio = this;
				}
			}
		);
		const player = await load();
		const track = { id: 'a', duration_ms } as unknown as Track;
		player.playAlbum({ id: 'x' } as unknown as Album, [track]);
		const steps = new Set<number>();
		for (let ms = 0; ms < 10_000; ms += 10) {
			audio.currentTime = ms / 1000;
			vi.advanceTimersByTime(10);
			steps.add(player.time);
			expect(audio.currentTime - player.time).toBeLessThan(0.25);
			reads++;
		}
		// Half a second of a four-minute track is about a pixel of the bar.
		expect(steps.size).toBeGreaterThan(40);
		expect(steps.size).toBeLessThan(reads / 8);

		audio.currentTime = 10.123;
		audio.pause();
		expect(player.time).toBe(10.123);
		expect(vi.getTimerCount()).toBe(0);
	});
});
