// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { expect, it, vi } from 'vitest';
import type { Album } from '#lib/api.ts';
import AlbumCard from './AlbumCard.svelte';

/** The classes of an album's cover once its image has loaded. */
async function loaded(id: string) {
	const album = { id, title: id, artist: 'A', has_cover: true, cover_version: 'v' } as Album;
	const card = mount(AlbumCard, {
		target: document.body,
		props: { album, width: 200, onopen: vi.fn(), onplay: vi.fn(), onmenu: vi.fn() }
	});
	const img = document.querySelector('.cover img')!;
	// What jsdom leaves out.
	Object.assign(img, { decode: () => Promise.resolve() });
	Object.defineProperty(img, 'currentSrc', { value: img.getAttribute('src') });
	img.dispatchEvent(new Event('load'));
	await Promise.resolve();
	flushSync();
	const { classList } = document.querySelector('.cover')!;
	const found = ['loaded', 'cached'].filter((c) => classList.contains(c));
	await unmount(card);
	return found;
}

// Bugs caught: 0, False positives: 0
it('fades a cover in the first time only', async () => {
	expect(await loaded('a')).toEqual(['loaded']);
	expect(await loaded('b')).toEqual(['loaded']);
	expect(await loaded('a')).toEqual(['loaded', 'cached']);
});
