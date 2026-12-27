// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { SetupStore } from './setup-store.svelte';
import { setup } from './setup.svelte';

vi.mock('./toast.svelte', () => ({ toast: () => {} }));

const saved = { folder: '/music', tags: ['title'], art: { required: false, name: 'cover' } };
type Settings = typeof saved;

/** Reads, each answered when the test says. */
let reads: { answer: (s: Settings) => void; fail: () => void }[];
/** What a save answers with, once it may. */
let send: (s: Settings) => Promise<Settings>;

beforeEach(() => {
	reads = [];
});

class Store extends SetupStore<Settings, Settings> {
	constructor() {
		super({ folder: '', tags: [], art: { required: false, name: '' } });
	}
	protected fetch() {
		return new Promise<Settings>((answer, fail) =>
			reads.push({ answer, fail: () => fail(new Error('Down')) })
		);
	}
	protected send(s: Settings) {
		return send(s);
	}
	protected take(r: Settings) {
		return r;
	}
	protected clean(s: Settings) {
		return { ...s, folder: s.folder.trim() };
	}
}

async function loaded() {
	const store = new Store();
	const load = store.load();
	reads[0].answer(saved);
	await load;
	return store;
}

/** Let promise callbacks run. */
const settle = () => new Promise((resolve) => setTimeout(resolve));

describe('a setup store', () => {
	// Bugs caught: 0, False positives: 0
	it('says when loading failed, and loads when asked again', async () => {
		const store = new Store();
		const first = store.load();
		reads[0].fail();
		await first;
		expect(store).toMatchObject({ loaded: false, failed: true });

		const again = store.load();
		reads[1].answer(saved);
		await again;
		expect(store).toMatchObject({ loaded: true, failed: false, saved, draft: saved });
		await store.load();
		expect(reads).toHaveLength(2);
	});

	// Bugs caught: 0, False positives: 0
	it('does not replace a newer answer with an old one', async () => {
		const store = await loaded();
		const reading = [store.refresh(), store.refresh()];
		reads[2].answer({ ...saved, folder: '/newer' });
		reads[1].answer({ ...saved, folder: '/older' });
		await Promise.all(reading);
		expect(store.draft.folder).toBe('/newer');
	});

	// Bugs caught: 0, False positives: 0
	it('counts what is edited: a group by setting, a list once, outer spaces not at all', async () => {
		const store = await loaded();
		expect(store.changes).toBe(0);
		store.draft.folder = '/music ';
		expect(store.changes).toBe(0);
		store.draft.tags.push('artist', 'album');
		store.draft.art = { required: true, name: 'folder' };
		expect(store.changes).toBe(3);
		store.revert();
		expect(store.changes).toBe(0);
		expect(store.draft).toEqual(saved);
	});

	// Bugs caught: 0, False positives: 0
	it('keeps edits when the setup is saved elsewhere, and lets the rest follow', async () => {
		const store = await loaded();
		store.draft.tags.push('artist');
		store.draft.art.required = true;
		const elsewhere = { folder: '/new', tags: ['album'], art: { required: false, name: 'folder' } };
		const reading = store.refresh();
		reads[1].answer(elsewhere);
		await reading;
		expect(store.draft).toEqual({
			folder: '/new',
			tags: ['title', 'artist'],
			art: { required: true, name: 'folder' }
		});
		expect(store.changes).toBe(2);
		store.revert();
		expect(store.draft).toEqual(elsewhere);
	});

	// Bugs caught: 0, False positives: 0
	it('drops answers from before a save, and reads once after it', async () => {
		const store = await loaded();
		let done = () => {};
		send = (s) => new Promise((resolve) => (done = () => resolve(s)));
		store.draft.folder = '/new';
		const before = store.refresh();
		const saving = store.save();
		reads[1].answer({ ...saved, tags: ['album'] });
		await before;
		expect(store.draft.tags).toEqual(['title']);
		expect(store).toMatchObject({ changes: 1, saving: true });

		done();
		await settle();
		expect(store).toMatchObject({ changes: 0, saving: false });
		expect(store.saved.folder).toBe('/new');
		expect(reads).toHaveLength(3);
		reads[2].answer({ ...saved, folder: '/new', tags: ['album'] });
		await saving;
		expect(store.draft.tags).toEqual(['album']);
	});

	// Bugs caught: 0, False positives: 0
	it('takes what the daemon made of a save, and keeps edits made meanwhile', async () => {
		const store = await loaded();
		let done = () => {};
		send = (s) =>
			new Promise((resolve) => (done = () => resolve({ ...s, tags: ['album', 'title'] })));
		store.draft.folder = ' /new';
		store.draft.tags.push('album');
		const saving = store.save();
		store.draft.art.required = true;
		done();
		await settle();
		expect(store.draft).toEqual({
			folder: '/new',
			tags: ['album', 'title'],
			art: { required: true, name: 'cover' }
		});
		expect(store.changes).toBe(1);
		reads[1].answer({ ...saved, folder: '/new', tags: ['album', 'title'] });
		await saving;
		expect(store.changes).toBe(1);
	});

	// Bugs caught: 0, False positives: 0
	it('compares Library setup as it is saved: no outer spaces, but the separator as typed', () => {
		setup.draft.folder = ' ';
		setup.draft.art.file_name = ' '; // Saved as "cover".
		expect(setup.changes).toBe(0);
		setup.draft.separator = '; ';
		expect(setup.changes).toBe(1);
	});
});
