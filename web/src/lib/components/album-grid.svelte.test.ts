// @vitest-environment jsdom
import { mount } from 'svelte';
import { expect, it, vi } from 'vitest';
import type { Album } from '#lib/api.ts';
import AlbumGrid from './AlbumGrid.svelte';

const covers = () => [...document.querySelectorAll('.cover img')];

// Bugs caught: 0, False positives: 0
it('waits for the covers it has asked for before asking for many more', async () => {
	vi.useFakeTimers();
	// What jsdom leaves out.
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			disconnect() {}
		}
	);
	const albums = Array.from(
		{ length: 500 },
		(_, i) => ({ id: `${i}`, title: `${i}`, has_cover: true, cover_version: 'v' }) as Album
	);
	mount(AlbumGrid, {
		target: document.body,
		props: {
			albums,
			size: 168,
			onopen: vi.fn(),
			onplay: vi.fn(),
			onmenu: vi.fn(),
			selecting: false,
			selected: new Set<string>(),
			onselect: vi.fn()
		}
	});
	await vi.advanceTimersByTimeAsync(5000);
	const asked = covers();
	expect(asked.length).toBeGreaterThan(20);
	expect(asked.length).toBeLessThan(40);
	// One comes, the others can't be had.
	asked.forEach((img, i) => img.dispatchEvent(new Event(i ? 'error' : 'load')));
	await vi.advanceTimersByTimeAsync(5000);
	const more = covers().filter((img) => !asked.includes(img));
	expect(more.length).toBeGreaterThan(20);
	expect(more.length).toBeLessThan(40);
});
