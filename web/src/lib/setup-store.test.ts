import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppearanceResponse, AppearanceSetup } from './api';

const saved = (cover_size: number, filter_tags = ['genre']): AppearanceResponse => ({
	setup: { sort_tabs: ['album'], filter_tags, cover_size },
	sortable: [],
	filterable: [],
	groups: []
});

/** Reads, each answered when the test says. */
let reads: { answer: (r: AppearanceResponse) => void; fail: () => void }[];
/** What a save answers with, once it may. */
let save: (setup: AppearanceSetup) => Promise<AppearanceResponse>;

vi.mock('./api', () => ({
	api: {
		appearance: () =>
			new Promise((answer, fail) => reads.push({ answer, fail: () => fail(new Error('Down')) })),
		saveAppearance: (setup: AppearanceSetup) => save(setup)
	}
}));
vi.mock('./toast.svelte', () => ({ toast: () => {} }));

/** Let promise callbacks run. */
const settle = () => new Promise((resolve) => setTimeout(resolve));

beforeEach(() => {
	reads = [];
	vi.resetModules();
});

async function loaded() {
	const { appearance } = await import('./appearance.svelte');
	const load = appearance.load();
	reads[0].answer(saved(150));
	await load;
	return appearance;
}

describe('a setup store', () => {
	// Bugs caught: 0, False positives: 0
	it('says when loading failed, and loads when asked again', async () => {
		const { appearance } = await import('./appearance.svelte');
		const first = appearance.load();
		reads[0].fail();
		await first;
		expect(appearance).toMatchObject({ loaded: false, failed: true });

		const again = appearance.load();
		reads[1].answer(saved(150));
		await again;
		expect(appearance).toMatchObject({ loaded: true, failed: false, coverSize: 150 });
		await appearance.load();
		expect(reads).toHaveLength(2);
	});

	// Bugs caught: 0, False positives: 0
	it('does not replace a newer answer with an old one', async () => {
		const appearance = await loaded();
		const reading = [appearance.refresh(), appearance.refresh()];
		reads[2].answer(saved(200));
		reads[1].answer(saved(160));
		await Promise.all(reading);
		expect(appearance.coverSize).toBe(200);
	});

	// Bugs caught: 0, False positives: 0
	it('shows a save made elsewhere, and keeps unsaved edits', async () => {
		const appearance = await loaded();
		appearance.coverSize = 300;
		const reading = appearance.refresh();
		reads[1].answer(saved(200, ['date']));
		await reading;
		expect(appearance.filters.items).toEqual(['date']);
		expect(appearance).toMatchObject({ coverSize: 300, changes: 1 });
		appearance.revert();
		expect(appearance).toMatchObject({ coverSize: 200, changes: 0 });
	});

	// Bugs caught: 0, False positives: 0
	it('drops answers from before a save, and reads once after it', async () => {
		const appearance = await loaded();
		let done = () => {};
		save = (setup) =>
			new Promise((resolve) => (done = () => resolve(saved(setup.cover_size, setup.filter_tags))));
		appearance.coverSize = 300;
		const before = appearance.refresh();
		const saving = appearance.save();
		reads[1].answer(saved(150, ['date']));
		await before;
		expect(appearance.filters.items).toEqual(['genre']);
		expect(appearance).toMatchObject({ coverSize: 300, changes: 1, saving: true });

		done();
		await settle();
		expect(appearance).toMatchObject({ coverSize: 300, changes: 0, saving: false });
		expect(reads).toHaveLength(3);
		reads[2].answer(saved(300, ['date']));
		await saving;
		expect(appearance.filters.items).toEqual(['date']);
	});
});
