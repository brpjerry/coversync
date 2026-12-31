// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import type { Album } from '#lib/api.ts';
import AlbumCard from './AlbumCard.svelte';

let shown: ReturnType<typeof mount>;
afterEach(() => unmount(shown));

/** Shows a card; what it returns can be changed. */
function card(bare: boolean) {
	const album = { id: 'a', title: 'T', artist: 'A', has_cover: true, cover_version: 'v' } as Album;
	const props = $state({
		album,
		bare,
		width: 200,
		onopen: vi.fn(),
		onplay: vi.fn(),
		onmenu: vi.fn()
	});
	shown = mount(AlbumCard, { target: document.body, props });
	return props;
}

// Bugs caught: 0, False positives: 0
it('has only its cover while bare, and keeps it as the rest comes', () => {
	const props = card(true);
	const cover = document.querySelector('.cover img');
	expect(cover).not.toBeNull();
	expect(document.querySelector('.title, .play')).toBeNull();
	props.bare = false;
	flushSync();
	expect(document.querySelector('.title')?.textContent).toBe('T');
	expect(document.querySelector('.play')).not.toBeNull();
	expect(document.querySelector('.cover img')).toBe(cover);
});

// Bugs caught: 0, False positives: 0
it('asks again for a cover that failed far off screen once it is near', () => {
	const props = card(true);
	const image = () => document.querySelector('.cover img');
	image()!.dispatchEvent(new Event('error'));
	flushSync();
	expect(image()).toBeNull();
	props.bare = false;
	flushSync();
	expect(image()).not.toBeNull();
	image()!.dispatchEvent(new Event('error'));
	flushSync();
	expect(image()).toBeNull();
});

// Bugs caught: 0, False positives: 0
it('keeps a cover that came at the second try', () => {
	const props = card(false);
	const image = () => document.querySelector('.cover img');
	image()!.dispatchEvent(new Event('error'));
	flushSync();
	expect(image()).toBeNull();
	props.bare = true;
	flushSync();
	const second = image();
	second!.dispatchEvent(new Event('load'));
	props.bare = false;
	flushSync();
	expect(second).not.toBeNull();
	expect(image()).toBe(second);
});
