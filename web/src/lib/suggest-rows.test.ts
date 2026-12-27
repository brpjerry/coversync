import { describe, expect, it } from 'vitest';
import type { Identification, ImportTrack, Suggestion } from './api';
import { presetPick } from './batch.svelte';
import {
	buildSuggestionRows,
	linkedSortRowsToSync,
	shouldAutoTick,
	type BuildRowsOptions,
	type Row
} from './suggest-rows';

const makeTracks = (n: number): ImportTrack[] =>
	Array.from({ length: n }, (_, i) => ({
		id: i + 1,
		file_name: `0${i + 1}.flac`,
		title: `Track ${i + 1}`,
		dest: null,
		values: {},
		missing: [],
		autofilled: {},
		unreadable: [],
		to_flac: false
	}));

const suggest = (
	kind: string,
	current: string | null,
	value: string,
	follows_artist = false
): Suggestion => ({ kind, current, value, follows_artist });

/** What was found for tracks 1, 2 and so on, with these suggestions. */
const makeResult = (...tracks: Suggestion[][]): Identification => ({
	method: 'acoustid',
	release: {
		id: 'rel-1',
		title: 'Album',
		artist: 'Artist',
		date: '2020-01-01',
		country: 'JP',
		format: 'CD',
		track_count: tracks.length,
		disambiguation: null,
		front_art: false,
		release_group: null
	},
	candidates: [],
	recognized: tracks.length,
	tracks: tracks.map((suggestions, i) => ({
		id: i + 1,
		via: 'acoustid',
		position: `${i + 1}`,
		suggestions
	})),
	missing: [],
	notes: [],
	romanization: null,
	saved: null,
	other_artist: null
});

const baseOpts = (n: number, base: BuildRowsOptions['base'] = {}): BuildRowsOptions => ({
	tracks: makeTracks(n),
	base,
	order: ['artist', 'album_artist', 'artist_sort', 'album_artist_sort'],
	albumKinds: ['album_artist', 'album_artist_sort'],
	coreKinds: ['artist', 'album_artist'],
	fields: { track: [], album: [] }
});

// Bugs caught: 0, False positives: 0
it('lists the empty tags of the same kind apart from those with a value, and first', () => {
	const sort = (current: string | null) => [suggest('artist_sort', current, 'Vale, Mira')];
	const rows = buildSuggestionRows(
		makeResult(sort('Mira Vale'), sort(null), sort(null)),
		baseOpts(3)
	);
	expect(rows.map((r) => [r.scope, r.fill, r.ids])).toEqual([
		['bundle', true, [2, 3]],
		['bundle', false, [1]]
	]);
});

describe("suggest-rows for a tag that can't be read", () => {
	// Bugs caught: 0, False positives: 0
	it('is not empty, so only the user ticks what replaces it', () => {
		const date = suggest('date', null, '2010-08-25');
		const r = makeResult([date], [date]);
		const opts = { ...baseOpts(2), albumKinds: ['date'], order: ['date'] };
		const ticked = () => {
			const [row] = buildSuggestionRows(r, opts);
			return [undefined, 'fill' as const].map((p) => shouldAutoTick([row], row, p, () => false));
		};
		expect(ticked()).toEqual([true, true]);
		opts.tracks[1].unreadable = ['date'];
		expect(ticked()).toEqual([false, false]);
	});
});

describe('suggest-rows sort name linkage', () => {
	// Bugs caught: 0, False positives: 0
	it('defers follows_artist sort names by default and syncs them when the artist row is toggled', () => {
		const track = [
			suggest('album_artist', 'Akari Nanawo', 'NANAOAKARI'),
			suggest('album_artist_sort', null, 'Nanawo, Akari', true)
		];
		const r = makeResult(track, track);
		const rows = buildSuggestionRows(r, baseOpts(2));
		const artistRow = rows.find((x) => x.kind === 'album_artist')!;
		const sortRow = rows.find((x) => x.kind === 'album_artist_sort')!;
		expect(sortRow.followsArtist).toBe(true);

		const on = new Set<string>();
		const isOn = (row: Row) => on.has(row.key);

		// Default load and "Empty tags only" leave both differing artist and its sort name unticked.
		expect(shouldAutoTick(rows, artistRow, undefined, isOn)).toBe(false);
		expect(shouldAutoTick(rows, sortRow, undefined, isOn)).toBe(false);
		expect(presetPick.fill(sortRow)).toBe(false);
		expect(shouldAutoTick(rows, sortRow, 'fill', isOn)).toBe(false);

		// Under "Select all", sortRow only ticks if its parent artist row was ticked too.
		expect(shouldAutoTick(rows, sortRow, 'all', isOn)).toBe(false);
		on.add(artistRow.key);
		expect(shouldAutoTick(rows, sortRow, 'all', isOn)).toBe(true);

		// Toggling artistRow ON syncs sortRow ON; toggling artistRow OFF syncs sortRow OFF.
		expect(linkedSortRowsToSync(rows, artistRow, true, isOn)).toEqual([sortRow]);
		on.add(sortRow.key);
		on.delete(artistRow.key);
		expect(linkedSortRowsToSync(rows, artistRow, false, isOn)).toEqual([sortRow]);
	});

	// Bugs caught: 0, False positives: 0
	it('splits mixed albums so agreeing tracks auto-tick while differing tracks follow their artist', () => {
		// Models Daydream café: one sort value, tracks 1-2 agree, tracks 3-4 differ.
		const agrees = [suggest('artist_sort', null, 'Petit Rabbit’s')];
		const differs = [
			suggest('artist', 'Other', 'Petit Rabbit’s'),
			suggest('artist_sort', null, 'Petit Rabbit’s', true)
		];
		const uniformMixed = makeResult(agrees, agrees, differs, differs);
		const rows = buildSuggestionRows(uniformMixed, baseOpts(4));
		const sortRows = rows.filter((x) => x.kind === 'artist_sort');
		expect(sortRows).toHaveLength(2);
		const standalone = sortRows.find((x) => !x.followsArtist)!;
		const following = sortRows.find((x) => x.followsArtist)!;
		expect(standalone.ids).toEqual([1, 2]);
		expect(following.ids).toEqual([3, 4]);

		const on = new Set<string>();
		const isOn = (row: Row) => on.has(row.key);
		expect(shouldAutoTick(rows, standalone, undefined, isOn)).toBe(true);
		expect(shouldAutoTick(rows, following, undefined, isOn)).toBe(false);

		const artistRow = rows.find((x) => x.kind === 'artist')!;
		expect(artistRow.ids).toEqual([3, 4]);
		on.add(artistRow.key);
		expect(linkedSortRowsToSync(rows, artistRow, true, isOn)).toEqual([following]);
	});

	// Bugs caught: 0, False positives: 0
	it('splits deferred sort rows per parent artist row so tracks toggle independently', () => {
		const sort = suggest('artist_sort', null, 'Baz', true);
		const r = makeResult(
			[suggest('artist', 'Foo', 'Baz'), sort],
			[suggest('artist', 'Bar', 'Baz'), sort]
		);
		const rows = buildSuggestionRows(r, baseOpts(2));
		const artist1 = rows.find((x) => x.key === '1:artist')!;
		const artist2 = rows.find((x) => x.key === '2:artist')!;
		const sortRows = rows.filter((x) => x.kind === 'artist_sort');
		expect(sortRows).toHaveLength(2);
		const sort1 = sortRows.find((x) => x.ids.includes(1))!;
		const sort2 = sortRows.find((x) => x.ids.includes(2))!;
		expect(sort1.ids).toEqual([1]);
		expect(sort2.ids).toEqual([2]);

		const on = new Set<string>();
		const isOn = (row: Row) => on.has(row.key);

		// Accepting only track 1's artist ticks only track 1's sort row.
		on.add(artist1.key);
		expect(linkedSortRowsToSync(rows, artist1, true, isOn)).toEqual([sort1]);
		on.add(sort1.key);

		// Accepting track 2's artist then unticking track 1's leaves track 2's sort row on.
		on.add(artist2.key);
		expect(linkedSortRowsToSync(rows, artist2, true, isOn)).toEqual([sort2]);
		on.add(sort2.key);
		on.delete(artist1.key);
		expect(linkedSortRowsToSync(rows, artist1, false, isOn)).toEqual([sort1]);
	});

	// Bugs caught: 0, False positives: 0
	it('reconciles followsArtist both off and on from pre-dialog base edits', () => {
		const r = makeResult(
			[
				suggest('artist', 'Yuki Kajiura', 'Kajiura Yuki'),
				suggest('artist_sort', null, 'Kajiura, Yuki', true)
			],
			[suggest('artist', null, 'Kajiura Yuki'), suggest('artist_sort', null, 'Kajiura, Yuki')]
		);
		const rows = buildSuggestionRows(
			r,
			baseOpts(2, { 1: { artist: 'Kajiura Yuki' }, 2: { artist: 'Custom Artist' } })
		);
		expect(rows.find((x) => x.key === '1:artist')).toBeUndefined();
		expect(rows.find((x) => x.key === '2:artist')).toBeDefined();
		const sortRows = rows.filter((x) => x.kind === 'artist_sort');
		const sort1 = sortRows.find((x) => x.ids.includes(1))!;
		const sort2 = sortRows.find((x) => x.ids.includes(2))!;
		expect(sort1.followsArtist).toBe(false);
		expect(shouldAutoTick(rows, sort1, undefined, () => false)).toBe(true);
		expect(sort2.followsArtist).toBe(true);
		expect(shouldAutoTick(rows, sort2, undefined, () => false)).toBe(false);
	});
});
