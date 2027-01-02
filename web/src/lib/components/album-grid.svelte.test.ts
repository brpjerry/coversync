// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import type { Album } from '#lib/api.ts';
import AlbumGrid from './AlbumGrid.svelte';

const covers = () => [...document.querySelectorAll('.cover img')];

let grid: ReturnType<typeof mount> | undefined;
function close() {
	if (grid) void unmount(grid);
	grid = undefined;
}
afterEach(() => {
	close();
	vi.unstubAllGlobals();
});

/** Shows a grid of 500 albums; what it returns can be changed. */
function show() {
	vi.useFakeTimers();
	// What jsdom leaves out.
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			disconnect() {}
		}
	);
	const props = $state({
		albums: Array.from(
			{ length: 500 },
			(_, i) => ({ id: `${i}`, title: `${i}`, has_cover: true, cover_version: 'v' }) as Album
		),
		size: 168,
		onopen: vi.fn(),
		onplay: vi.fn(),
		onmenu: vi.fn(),
		selecting: false,
		selected: new Set<string>(),
		onselect: vi.fn()
	});
	grid = mount(AlbumGrid, { target: document.body, props });
	return props;
}

// Bugs caught: 0, False positives: 0
it('waits for the covers it has asked for before asking for many more', async () => {
	show();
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

// Bugs caught: 0, False positives: 0
it('starts over with the covers near the screen when the order changes', async () => {
	const props = show();
	for (let i = 0; i < 10; i++) {
		await vi.advanceTimersByTimeAsync(2000);
		covers().forEach((img) => img.dispatchEvent(new Event('load')));
	}
	const all = covers().length;
	const near = document.querySelectorAll('.title').length;
	expect(all).toBeGreaterThan(2 * near);
	const built = new MutationObserver(() => {});
	built.observe(document.querySelector('.vgrid')!, { childList: true });
	props.albums = props.albums.toReversed();
	flushSync();
	const cards = built.takeRecords().flatMap((r) => [...r.addedNodes]);
	expect(cards.filter((card) => card instanceof Element)).toHaveLength(near);
	covers().forEach((img) => img.dispatchEvent(new Event('load')));
	await vi.advanceTimersByTimeAsync(2000);
	expect(covers().length).toBeGreaterThan(near);
});

// Bugs caught: 0, False positives: 0
it('shows the albums a jump leads to at once, and keeps them as the scroll goes on', async () => {
	show();
	await vi.advanceTimersByTimeAsync(5000);
	const root = document.querySelector<HTMLElement>('.vgrid')!;
	// jsdom has no layout: the grid starts at the top of the page.
	root.getBoundingClientRect = () => ({ top: -window.scrollY }) as DOMRect;
	const scrollTo = (y: number) => {
		vi.stubGlobal('scrollY', y);
		window.dispatchEvent(new Event('scroll'));
		flushSync();
		return [...document.querySelectorAll('.title')].map((title) => title.textContent);
	};
	const middle = parseFloat(root.style.height) / 2;
	expect(document.body.textContent).not.toContain('250');
	const there = scrollTo(middle);
	expect(there).toContain('250');
	await vi.advanceTimersByTimeAsync(1000);
	expect(scrollTo(middle + innerHeight / 2)).toEqual(expect.arrayContaining(there));
});

// Bugs caught: 0, False positives: 0
it('leaves a cover alone that comes after the grid is gone', async () => {
	show();
	await vi.advanceTimersByTimeAsync(5000);
	const late = covers()[0];
	const root = late.closest('.vgrid')!;
	close();
	const frames = vi.spyOn(globalThis, 'requestAnimationFrame');
	root.append(late);
	late.dispatchEvent(new Event('load'));
	expect(frames).not.toHaveBeenCalled();
});
