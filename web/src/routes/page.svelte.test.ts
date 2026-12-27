// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page } from '$app/state';
import { ApiError, TagConflict, type AlbumDetail, type TagWrite } from '#lib/api.ts';
import { asking } from '#lib/ask.svelte.ts';
import { session } from '#lib/session.svelte.ts';
import Page from './+page.svelte';

/** What the daemon answers, by the `api` function that asks, or what works it out; the rest fails. */
const answers = vi.hoisted((): Record<string, unknown> => ({}));
/** What the page asked for, by function and argument. */
const asked = vi.hoisted((): string[] => []);
vi.mock('#lib/api.ts', async (original) => ({
	...(await original<object>()),
	api: new Proxy(answers, {
		get:
			(_, name: string) =>
			async (...of: unknown[]) => {
				asked.push(typeof of[0] === 'string' ? `${name} ${of[0]}` : name);
				if (!(name in answers)) throw new Error('no answer');
				const answer = answers[name];
				return typeof answer === 'function' ? answer(...of) : answer;
			}
	})
}));
vi.mock('$app/state', async () => {
	const { SvelteMap } = await import('svelte/reactivity');
	const now = new SvelteMap<string, App.PageState>([['state', {}]]);
	return {
		page: {
			url: new URL('http://localhost/?view=library'),
			get state() {
				return now.get('state')!;
			},
			set state(state) {
				now.set('state', state);
			}
		}
	};
});
vi.mock('$app/navigation', () => ({
	goto: async (_: URL, { state }: { state: App.PageState }) => {
		page.state = state;
	}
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
	Element.prototype.animate = () => {
		const animation = { cancel: nothing, onfinish: null as (() => void) | null };
		queueMicrotask(() => animation.onfinish?.());
		return animation as unknown as Animation;
	};
	HTMLDialogElement.prototype.showModal = HTMLDialogElement.prototype.close = nothing;
	vi.useFakeTimers();
});
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
	page.state = {};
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

describe('an open album with its tags being edited', () => {
	/** The Library has one album, in this version, with this genre. */
	function has(version: string, genre: string, id = 'a') {
		const track = { id: 1, title: 'One', artist: 'Mira', duration_ms: 1000, rel_path: 'one.flac' };
		const album = {
			id,
			version,
			title: `Album ${id}`,
			artist: 'Mira',
			genre,
			collection: 'library',
			track_count: 1,
			duration_ms: 1000,
			dir: 'Mira',
			tracks: [track]
		} as AlbumDetail;
		answers.albums = (of: string) => (of === 'library' ? [album] : []);
		answers.album = (asked: string) => {
			if (asked !== id) throw new ApiError(404, 'not found');
			return album;
		};
		answers.albumTags = { version, tracks: [{ id: 1, values: { genre }, other: [] }] };
		return album;
	}
	const changed = (id: string, version: string, previous_id: string | null = null) =>
		Stream.latest.say('album_changed', { id, previous_id, collection: 'library', version });

	const settled = async (ms = 100) => {
		await vi.advanceTimersByTimeAsync(ms);
		flushSync();
	};
	const button = (name: string) =>
		[...document.querySelectorAll<HTMLButtonElement>('.sheet button')].find(
			(b) => b.textContent!.trim() === name
		)!;
	const click = async (name: string) => {
		button(name).click();
		await settled();
	};
	const genre = () => document.querySelector<HTMLInputElement>('.editor [aria-label="Genre"]')!;
	function type(value: string) {
		genre().value = value;
		genre().dispatchEvent(new Event('input', { bubbles: true }));
		flushSync();
	}
	const heading = () => document.querySelector('.sheet .facts')!.textContent;
	const notice = () => document.querySelector('.sheet [role="status"]')?.textContent;

	beforeEach(async () => {
		answers.setup = {
			setup: {
				rules: { required_tags: [], collections: [], custom_tags: [], art: { file_name: 'cover' } },
				structure: ''
			},
			kinds: [{ id: 'genre', label: 'Genre', group: 'core' }],
			groups: [{ id: 'core', label: 'Core' }],
			not_editable: [],
			structure_requires: []
		};
		has('1', 'Pop');
		page.state = { album: 'a' };
		await shown();
		Stream.latest.onopen!();
		await settled();
		await click('Edit tags');
		expect(genre().value).toBe('Pop');
	});

	// Bugs caught: 0, False positives: 0
	it('shows a change made elsewhere', async () => {
		has('2', 'Rock');
		changed('a', '2');
		await settled();
		expect(genre().value).toBe('Rock');
		expect(notice()).toBeUndefined();
	});

	// Bugs caught: 0, False positives: 0
	it('shows the newer of two changes when the older is answered later', async () => {
		const old = has('2', 'Rock');
		answers.album = () => new Promise((resolve) => setTimeout(resolve, 500, old));
		changed('a', '2');
		await settled();
		has('3', 'Folk');
		changed('a', '3');
		await settled(1000);
		expect(genre().value).toBe('Folk');
	});

	// Bugs caught: 0, False positives: 0
	it('goes on under the new id of an album renamed elsewhere', async () => {
		has('2', 'Rock', 'b');
		changed('b', '2', 'a');
		await settled();
		expect(page.state.album).toBe('b');
		expect(genre().value).toBe('Rock');
		expect(notice()).toBeUndefined();
	});

	// Bugs caught: 0, False positives: 0
	it('says that it changed elsewhere, and drops the edits on Reload', async () => {
		type('Jazz');
		has('2', 'Rock');
		changed('a', '2');
		await settled();
		expect(genre().value).toBe('Jazz');
		expect(notice()).toContain('modified elsewhere');
		expect(heading()).toContain('Pop');
		expect(button('Save').disabled).toBe(true);
		await click('Reload');
		expect(genre().value).toBe('Rock');
		expect(heading()).toContain('Rock');
		expect(notice()).toBeUndefined();
	});

	// Bugs caught: 0, False positives: 0
	it('keeps the edits of a refused save until Reload', async () => {
		type('Jazz');
		// Changed without a notice, as when the stream is down.
		const now = has('2', 'Rock');
		answers.writeTags = () => {
			throw new TagConflict('changed', now);
		};
		await click('Save');
		expect(genre().value).toBe('Jazz');
		expect(notice()).toContain('modified elsewhere');
		expect(button('Save').disabled).toBe(true);
		await click('Reload');
		expect(genre().value).toBe('Rock');
		expect(notice()).toBeUndefined();
	});

	// Bugs caught: 0, False positives: 0
	it('stays open under the new id its own save gives it, with what was typed since', async () => {
		type('Jazz');
		let answer = () => {};
		answers.writeTags = (id: string, { version, kinds }: TagWrite) => {
			expect({ id, version, kinds }).toEqual({
				id: 'a',
				version: '1',
				kinds: { 1: { genre: 'Jazz' } }
			});
			const album = has('2', 'Jazz', 'b');
			return new Promise((resolve) => {
				answer = () => resolve({ album_id: 'b', album, files_written: 1, files_moved: 1 });
			});
		};
		await click('Save');
		type('Jazz, Live');
		// The notice of a save can come before its answer.
		changed('b', '2', 'a');
		await settled();
		expect(notice()).toBeUndefined();
		answer();
		await settled();
		expect(page.state.album).toBe('b');
		expect(genre().value).toBe('Jazz, Live');
		expect(button('Save').disabled).toBe(false);
		expect(notice()).toBeUndefined();
	});

	// Bugs caught: 0, False positives: 0
	it('asks before closing only for edits typed since Save', async () => {
		const back = vi.spyOn(history, 'back').mockImplementation(() => {});
		const escape = async () => {
			dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));
			await settled();
		};
		answers.writeTags = () => new Promise(() => {});
		type('Jazz');
		await click('Save');
		for (const leave of [escape, () => click('Done')]) {
			type('Pop');
			await leave();
			expect(asking.question?.title).toBe('Discard tag changes?');
			asking.question!.answer(false);
			await settled();
		}
		expect(genre().value).toBe('Pop');
		expect(back).not.toHaveBeenCalled();
		type('Jazz');
		await escape();
		expect(asking.question).toBeNull();
		expect(back).toHaveBeenCalled();
	});

	// Bugs caught: 0, False positives: 0
	it('keeps unsaved edits when the stream comes back or the user signs in again', async () => {
		answers.session = { via: 'cookie' };
		await session.check();
		type('Jazz');
		Stream.latest.onerror!();
		await settled(2000);
		Stream.latest.onopen!();
		await settled();
		expect(genre().value).toBe('Jazz');
		session.lost('session_expired');
		await settled();
		await session.check();
		await settled();
		Stream.latest.onopen!();
		await settled();
		expect(genre().value).toBe('Jazz');
		expect(button('Save').disabled).toBe(false);
		expect(notice()).toBeUndefined();

		// A change missed meanwhile is told.
		Stream.latest.onerror!();
		has('2', 'Rock');
		await settled(2000);
		Stream.latest.onopen!();
		await settled();
		expect(genre().value).toBe('Jazz');
		expect(notice()).toContain('modified elsewhere');
		await click('Reload');
		expect(genre().value).toBe('Rock');
	});

	// Bugs caught: 0, False positives: 0
	it('shows the change once the edits are reverted', async () => {
		type('Jazz');
		has('2', 'Rock', 'b');
		changed('b', '2', 'a');
		await settled();
		expect(genre().value).toBe('Jazz');
		await click('Revert');
		expect(page.state.album).toBe('b');
		expect(genre().value).toBe('Rock');
		expect(notice()).toBeUndefined();
	});

	// Bugs caught: 0, False positives: 0
	it('closes when a scan finds the album gone, but not over unsaved edits', async () => {
		vi.spyOn(history, 'back').mockImplementation(() => {
			page.state = {};
			dispatchEvent(new PopStateEvent('popstate'));
		});
		answers.album = () => {
			throw new ApiError(404, 'not found');
		};
		answers.albums = [];
		type('Jazz');
		Stream.latest.say('scan_finished', { phase: 'done', albums: 0, errors: 0 });
		await settled();
		expect(genre().value).toBe('Jazz');
		expect(notice()).toContain('modified elsewhere');
		await click('Reload');
		expect(document.querySelector('.sheet')).toBeNull();
		expect(document.body.textContent).toContain('This album was renamed, imported, or removed.');
	});

	// Bugs caught: 0, False positives: 0
	it("shows another album opened while a save runs, and not that save's answer", async () => {
		type('Jazz');
		let answer = () => {};
		const saved = has('2', 'Jazz');
		answers.writeTags = () =>
			new Promise((resolve) => {
				answer = () => resolve({ album_id: 'a', album: saved, files_written: 1, files_moved: 0 });
			});
		await click('Save');
		has('1', 'Folk', 'b');
		changed('b', '1');
		await settled();
		page.state = { album: 'b' };
		await settled();
		expect(genre().value).toBe('Folk');
		answer();
		await settled();
		expect(document.querySelector('#album-title')?.textContent).toBe('Album b');
		expect(genre().value).toBe('Folk');
	});
});
