// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { Album, Identification, ImportEdits, ImportPlan } from '#lib/api.ts';
import { setup } from '#lib/setup.svelte.ts';
import ImportDialog from './ImportDialog.svelte';

/** The edits each check of the plan was asked with; the last is what an import would write. */
const asked = vi.hoisted((): ImportEdits[] => []);
const daemon = vi.hoisted(() => ({ plan: null as unknown, lookup: null as unknown }));
vi.mock('#lib/api.ts', async (original) => ({
	...(await original<object>()),
	api: {
		importPlan: async (_: string, edits: ImportEdits) => {
			asked.push(edits);
			return daemon.plan;
		},
		identify: async () => ({ state: 'done', result: daemon.lookup })
	}
}));

let component: Record<string, unknown> | undefined;
beforeEach(() => {
	vi.useFakeTimers();
	// Not in jsdom.
	Element.prototype.animate = () => ({ cancel() {} }) as unknown as Animation;
	Element.prototype.scrollIntoView = () => {};
	vi.stubGlobal(
		'IntersectionObserver',
		class {
			observe() {}
			disconnect() {}
		}
	);
	setup.kinds = ['title', 'album', 'date', 'genre', 'series'].map((id) => ({
		id,
		label: id,
		group: 'core'
	}));
	setup.albumKinds = ['album', 'date', 'genre', 'series', 'collection'];
	setup.saved.collections = ['Main', 'Live'];
	setup.saved.custom_tags = [{ id: 'series', label: 'series', scope: 'album' }] as never;
});
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
	asked.length = 0;
	localStorage.clear();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

async function settle() {
	flushSync();
	await vi.advanceTimersByTimeAsync(400);
	flushSync();
}

/** The dialog for tracks with these tags, all of them in the Main collection. */
async function open(tags: Record<string, string>[], plan: Partial<ImportPlan> = {}) {
	daemon.plan = {
		mode: 'copy',
		kinds: [],
		failing: [],
		disagree: [],
		problems: [],
		autofilled: [],
		split: [],
		substituted: [],
		art: { source: null, missing: false },
		suggest: false,
		added: null,
		tracks: tags.map((values, i) => ({
			id: i + 1,
			title: `Track ${i + 1}`,
			file_name: `${i + 1}.flac`,
			missing: [],
			values: { collection: 'Main', ...values },
			dest: null,
			autofilled: {},
			unreadable: [],
			to_flac: false
		})),
		...plan
	};
	component = mount(ImportDialog, {
		target: document.body,
		props: {
			album: { id: 'a', title: 'Album' } as Album,
			plan: daemon.plan as ImportPlan,
			onclose() {},
			onimport: async () => null
		}
	});
	await settle();
}

/** What MusicBrainz suggests for `kind`: a value for each track, or null where it has none. */
function suggest(kind: string, ...values: (string | null)[]) {
	daemon.lookup = {
		method: 'tags',
		release: null,
		candidates: [],
		missing: [],
		notes: [],
		tracks: values.map((value, i) => ({
			id: i + 1,
			suggestions: value ? [{ kind, current: 'A', value }] : []
		}))
	} as unknown as Identification;
}
/** Tick the suggestion, or take it back. */
async function tick() {
	document.querySelector<HTMLInputElement>('.sugg input[type=checkbox]')!.click();
	await settle();
}

/** A field for the whole album, or a track's. */
const field = (kind: string, track?: number) =>
	track
		? document.querySelector<HTMLInputElement>(`input[aria-label="${kind}, Track ${track}"]`)!
		: [...document.querySelectorAll('label.field')]
				.find((l) => l.querySelector('.field-label')?.textContent?.trim().startsWith(kind))!
				.querySelector('input')!;

async function type(input: HTMLInputElement, value: string) {
	input.value = value;
	input.dispatchEvent(new InputEvent('input', { bubbles: true }));
	await settle();
}

async function pickCollection(name: string) {
	document.querySelector<HTMLElement>('.collection [role=combobox]')!.click();
	flushSync();
	[...document.querySelectorAll<HTMLElement>('[role=option]')]
		.find((o) => o.textContent?.trim() === name)!
		.click();
	await settle();
}

// Bugs caught: 0, False positives: 0
it('writes what is typed, and nothing for a field left alone', async () => {
	await open(
		[
			{ series: 'S', title: 'One' },
			{ series: 'S', title: 'Two' }
		],
		{ failing: ['title'] }
	);
	expect([field('series').value, field('title', 1).value]).toEqual(['S', 'One']);
	expect(asked.at(-1)).toEqual({});
	await type(field('title', 2), 'Second');
	expect(asked.at(-1)).toEqual({ 2: { title: 'Second' } });
	await type(field('series'), 'T');
	expect(asked.at(-1)).toEqual({ 1: { series: 'T' }, 2: { series: 'T', title: 'Second' } });
	await type(field('series'), '');
	expect(asked.at(-1)).toEqual({ 1: { series: '' }, 2: { series: '', title: 'Second' } });
});

// Bugs caught: 0, False positives: 0
it('starts a field the tracks differ in on what most have, but not in another collection', async () => {
	await open([{ album: 'A' }, { album: 'A' }, { album: 'B' }], { disagree: ['album'] });
	expect(field('album').value).toBe('A');
	expect(asked.at(-1)).toEqual({ 3: { album: 'A' } });
	await pickCollection('Live');
	expect(field('album').value).toBe('');
	const live = { collection: 'Live' };
	expect(asked.at(-1)).toEqual({ 1: live, 2: live, 3: live });
	await pickCollection('Main');
	expect(field('album').value).toBe('A');
	await type(field('album'), 'A');
	await pickCollection('Live');
	expect(asked.at(-1)).toEqual({ 1: live, 2: live, 3: { ...live, album: 'A' } });
});

// Bugs caught: 0, False positives: 0
it('puts back what a field had when a suggestion is taken back', async () => {
	suggest('album', 'MB', 'MB', 'MB');
	await open([{ album: 'A' }, { album: 'A' }, { album: 'B' }], {
		disagree: ['album'],
		suggest: true
	});
	await tick();
	expect(asked.at(-1)).toEqual({ 1: { album: 'MB' }, 2: { album: 'MB' }, 3: { album: 'MB' } });
	await tick();
	expect(field('album').value).toBe('A');
	await tick();
	await pickCollection('Live');
	expect(field('album').value).toBe('MB');
	await tick();
	expect(field('album').value).toBe('');
	await pickCollection('Main');

	await type(field('album'), 'Typed');
	await tick();
	expect(field('album').value).toBe('MB');
	await tick();
	expect(field('album').value).toBe('Typed');
	const typed = { album: 'Typed' };
	expect(asked.at(-1)).toEqual({ 1: typed, 2: typed, 3: typed });
});

// Bugs caught: 0, False positives: 0
it('fills the album field with a suggestion the other tracks already agree with', async () => {
	suggest('album', 'B', 'B', null);
	await open([{ album: 'A' }, { album: 'A' }, { album: 'B' }], {
		disagree: ['album'],
		suggest: true
	});
	await tick();
	expect(field('album').value).toBe('B');
	expect(asked.at(-1)).toEqual({ 1: { album: 'B' }, 2: { album: 'B' } });
	await tick();
	expect(field('album').value).toBe('A');
	expect(asked.at(-1)).toEqual({ 3: { album: 'A' } });
});

// Bugs caught: 0, False positives: 0
it('gives the whole album a suggested date that one track has only the year of', async () => {
	suggest('date', '2010-08-25', '2010-08-25', null);
	await open([{ date: '2009' }, { date: '2009' }, { date: '2010' }], {
		disagree: ['date'],
		suggest: true
	});
	await tick();
	const full = { date: '2010-08-25' };
	expect(asked.at(-1)).toEqual({ 1: full, 2: full, 3: full });
});

// Bugs caught: 0, False positives: 0
it('keeps what a track has instead of a suggestion for the others', async () => {
	suggest('genre', 'Jazz-Funk', 'Jazz-Funk', null);
	await open([{}, {}, { genre: 'Jazz' }], { failing: ['genre'], suggest: true });
	await pickCollection('Live');
	await tick();
	expect(field('genre').value).toBe('');
	const live = { collection: 'Live' };
	const funk = { ...live, genre: 'Jazz-Funk' };
	expect(asked.at(-1)).toEqual({ 1: funk, 2: funk, 3: live });
});
