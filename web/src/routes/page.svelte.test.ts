// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Page from './+page.svelte';

/** What the daemon answers, by the `api` function that asks; the rest fails. */
const answers = vi.hoisted((): Record<string, unknown> => ({}));
vi.mock('#lib/api.ts', async (original) => ({
	...(await original<object>()),
	api: new Proxy(answers, {
		get: (_, name: string) => async () => {
			if (name in answers) return answers[name];
			throw new Error('no answer');
		}
	})
}));
vi.mock('$app/state', () => ({
	page: { url: new URL('http://localhost/?view=library'), state: {} }
}));

let component: Record<string, unknown> | undefined;
beforeEach(() => {
	// Not in jsdom.
	const nothing = () => {};
	class Observer {
		observe = nothing;
		unobserve = nothing;
		disconnect = nothing;
	}
	class Stream {
		addEventListener = nothing;
		close = nothing;
	}
	vi.stubGlobal('ResizeObserver', Observer);
	vi.stubGlobal('EventSource', Stream);
	vi.stubGlobal('matchMedia', () => ({ addEventListener: nothing, removeEventListener: nothing }));
	Element.prototype.animate = () => ({ cancel: nothing }) as unknown as Animation;
	vi.useFakeTimers();
});
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
	vi.useRealTimers();
	vi.unstubAllGlobals();
	localStorage.clear();
});

/** The page, once its first reads are done. */
async function shown() {
	component = mount(Page, { target: document.body });
	await vi.advanceTimersByTimeAsync(2000);
	flushSync();
	return document.body;
}

// Bugs caught: 0, False positives: 0
it("doesn't call the Library empty when its albums couldn't be read", async () => {
	const page = await shown();
	expect(page.querySelector('main [aria-busy="true"]')).not.toBeNull();
	expect(page.textContent).not.toContain('Your library is empty');
	expect(page.textContent).not.toContain('0 albums');
});

// Bugs caught: 0, False positives: 1
it('keeps the chosen sort over a reload', async () => {
	answers.appearance = {
		setup: { sort_tabs: ['album', 'artist'], filter_tags: [], cover_size: 176 },
		sortable: [{ id: 'artist', label: 'Artist', group: 'core' }],
		filterable: [],
		groups: [],
		defaults: [],
		filter_defaults: [],
		cover_sizes: { min: 120, max: 320, default: 176 }
	};
	localStorage.setItem('coversync.sort', 'artist');
	const page = await shown();
	expect(page.querySelector('.sort-btn')?.textContent).toContain('Artist');
	expect(localStorage.getItem('coversync.sort')).toBe('artist');
});
