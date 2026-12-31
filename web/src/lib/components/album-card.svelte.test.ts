// @vitest-environment jsdom
import { flushSync, mount } from 'svelte';
import { expect, it, vi } from 'vitest';
import type { Album } from '#lib/api.ts';
import AlbumCard from './AlbumCard.svelte';

// Bugs caught: 0, False positives: 0
it('has only its cover while bare, and keeps it as the rest comes', () => {
	const album = { id: 'a', title: 'T', artist: 'A', has_cover: true, cover_version: 'v' } as Album;
	const props = $state({
		album,
		bare: true,
		width: 200,
		onopen: vi.fn(),
		onplay: vi.fn(),
		onmenu: vi.fn()
	});
	mount(AlbumCard, { target: document.body, props });
	const cover = document.querySelector('.cover img');
	expect(cover).not.toBeNull();
	expect(document.querySelector('.title, .play')).toBeNull();
	props.bare = false;
	flushSync();
	expect(document.querySelector('.title')?.textContent).toBe('T');
	expect(document.querySelector('.play')).not.toBeNull();
	expect(document.querySelector('.cover img')).toBe(cover);
});
