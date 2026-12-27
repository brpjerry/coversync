// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Page from './+page.svelte';

/** What the daemon answers, by the `api` function that asks; the rest fails. */
const answers = vi.hoisted((): Record<string, unknown> => ({}));
/** What the page asked for, by function and argument. */
const asked = vi.hoisted((): string[] => []);
vi.mock('#lib/api.ts', async (original) => ({
	...(await original<object>()),
	api: new Proxy(answers, {
		get: (_, name: string) => async (of?: unknown) => {
			asked.push(typeof of === 'string' ? `${name} ${of}` : name);
			if (name in answers) return answers[name];
			throw new Error('no answer');
		}
	})
}));
vi.mock('$app/state', () => ({
	page: { url: new URL('http://localhost/?view=library'), state: {} }
}));

/** The daemon's event stream, which opens when a test says so. */
class Stream extends EventTarget {
	static latest: Stream;
	static CLOSED = 2;
	readyState = 1;
	onopen?: () => void;
	onerror?: () => void;
	constructor() {
		super();
		Stream.latest = this;
	}
	close() {}
	say(name: string, notice: object) {
		this.dispatchEvent(new MessageEvent(name, { data: JSON.stringify(notice) }));
		flushSync();
	}
}

let component: Record<string, unknown> | undefined;
beforeEach(() => {
	asked.length = 0;
	// Not in jsdom.
	const nothing = () => {};
	class Observer {
		observe = nothing;
		unobserve = nothing;
		disconnect = nothing;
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
	for (const name in answers) delete answers[name];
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
		groups: []
	};
	const chosen = (page: HTMLElement) => page.querySelector<HTMLElement>('.sort-btn')!;
	const page = await shown();
	expect(chosen(page).textContent).toContain('Album');
	chosen(page).click();
	flushSync();
	[...page.querySelectorAll<HTMLElement>('[role^=menuitem]')]
		.find((e) => e.textContent?.includes('Artist'))!
		.click();
	await unmount(component!);
	expect(chosen(await shown()).textContent).toContain('Artist');
});

/** How often each list of albums was asked for since the last look. */
function reads() {
	const all = asked.splice(0);
	const of = (list: string) => all.filter((a) => a === `albums ${list}`).length;
	return { inbox: of('inbox'), library: of('library') };
}

// Bugs caught: 0, False positives: 0
it('reads everything once the stream opens, and again each time it reopens', async () => {
	answers.albums = [];
	component = mount(Page, { target: document.body });
	await vi.advanceTimersByTimeAsync(1000);
	expect(asked).toEqual([]);
	const first = Stream.latest;
	first.onopen!();
	await vi.advanceTimersByTimeAsync(5000);
	const everything = asked.splice(0).sort();
	expect(everything).toEqual([...new Set(everything)]);
	expect(everything).toEqual(expect.arrayContaining(['albums inbox', 'albums library', 'status']));

	first.onerror!();
	await vi.advanceTimersByTimeAsync(2000);
	expect(Stream.latest).not.toBe(first);
	expect(asked).toEqual([]);
	Stream.latest.onopen!();
	await vi.advanceTimersByTimeAsync(5000);
	expect(asked.splice(0).sort()).toEqual(everything);
});

// Bugs caught: 0, False positives: 0
it("reads everything after a moment when the stream doesn't open", async () => {
	answers.albums = [];
	await shown();
	expect(reads()).toEqual({ inbox: 1, library: 1 });
});

// Bugs caught: 0, False positives: 0
it('reloads a list at most once for a change, and only one a change is in', async () => {
	answers.albums = [];
	await shown();
	Stream.latest.onopen!();
	await vi.advanceTimersByTimeAsync(100);
	reads();
	const change = async (name: string, notice: object) => {
		Stream.latest.say(name, notice);
		await vi.advanceTimersByTimeAsync(100);
		return reads();
	};
	const ids = { album_id: 'a', inbox_id: 'b' };
	expect(await change('imported', ids)).toEqual({ inbox: 1, library: 1 });
	expect(await change('setup_saved', { setup: 'library' })).toEqual({ inbox: 1, library: 1 });
	const edited = { id: 'a', previous_id: null, collection: 'library', version: '2' };
	expect(await change('album_changed', edited)).toEqual({ inbox: 0, library: 1 });
});

// Bugs caught: 0, False positives: 0
it('ends a scan that finished while the stream was down', async () => {
	const scan = {
		running: true,
		phase: 'reading',
		files_seen: 10,
		files_read: 1,
		albums: 0,
		covers_done: 0,
		covers_total: 0,
		errors: 0
	};
	answers.albums = [];
	answers.status = { scan };
	const page = await shown();
	// The Rescan button says how far a scan is.
	const progress = (says: string) => page.querySelector(`button[aria-label="${says}"]`);
	Stream.latest.onopen!();
	Stream.latest.say('scan', { ...scan, files_read: 4 });
	expect(progress('Reading tags · 4 / 10')).not.toBeNull();

	Stream.latest.onerror!();
	answers.status = { scan: { ...scan, running: false, phase: 'done' } };
	await vi.advanceTimersByTimeAsync(2000);
	expect(progress('Reading tags · 4 / 10')).not.toBeNull();
	reads();
	Stream.latest.onopen!();
	await vi.advanceTimersByTimeAsync(1000);
	flushSync();
	expect(progress('Rescan Inbox and Library')).not.toBeNull();
	expect(reads()).toEqual({ inbox: 1, library: 1 });
});

// The daemon refuses the stream once the session has ended, but not why; the API's answer shows the login view.
// Bugs caught: 0, False positives: 0
it('asks whether it is still signed in when the stream is refused', async () => {
	await shown();
	Stream.latest.onopen!();
	await vi.advanceTimersByTimeAsync(100);
	asked.length = 0;
	Stream.latest.readyState = Stream.CLOSED;
	Stream.latest.onerror!();
	expect(asked).toEqual(['session']);
});
