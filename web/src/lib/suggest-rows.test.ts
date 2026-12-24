import { describe, expect, it } from 'vitest';
import type { Identification, ImportTrack } from './api';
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

const makeResult = (tracks: Identification['tracks']): Identification => ({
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
	fingerprinted: tracks.length,
	recognized: tracks.length,
	tracks,
	missing: [],
	missing_discs: [],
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

describe("suggest-rows for a tag that can't be read", () => {
	// Bugs caught: 0, False positives: 0
	it('is not empty, so only the user ticks what replaces it', () => {
		const r = makeResult(
			[1, 2].map((id) => ({
				id,
				via: 'acoustid' as const,
				position: `${id}`,
				suggestions: [{ kind: 'date', current: null, value: '2010-08-25' }]
			}))
		);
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
		const r = makeResult([
			{
				id: 1,
				via: 'acoustid',
				position: '1',
				suggestions: [
					{ kind: 'album_artist', current: 'Akari Nanawo', value: 'NANAOAKARI' },
					{
						kind: 'album_artist_sort',
						current: null,
						value: 'Nanawo, Akari',
						follows_artist: true
					}
				]
			},
			{
				id: 2,
				via: 'acoustid',
				position: '2',
				suggestions: [
					{ kind: 'album_artist', current: 'Akari Nanawo', value: 'NANAOAKARI' },
					{
						kind: 'album_artist_sort',
						current: null,
						value: 'Nanawo, Akari',
						follows_artist: true
					}
				]
			}
		]);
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
		// Models Daydream café (uniform sort value, tracks 1-2 agree, tracks 3-4 differ)
		// and Prhythmatic Futurebass (varying sort values, track 1 differs, tracks 2-3 agree).
		const uniformMixed = makeResult([
			{
				id: 1,
				via: 'acoustid',
				position: '1',
				suggestions: [{ kind: 'artist_sort', current: null, value: 'Petit Rabbit’s' }]
			},
			{
				id: 2,
				via: 'acoustid',
				position: '2',
				suggestions: [{ kind: 'artist_sort', current: null, value: 'Petit Rabbit’s' }]
			},
			{
				id: 3,
				via: 'acoustid',
				position: '3',
				suggestions: [
					{ kind: 'artist', current: 'Other', value: 'Petit Rabbit’s' },
					{
						kind: 'artist_sort',
						current: null,
						value: 'Petit Rabbit’s',
						follows_artist: true
					}
				]
			},
			{
				id: 4,
				via: 'acoustid',
				position: '4',
				suggestions: [
					{ kind: 'artist', current: 'Other', value: 'Petit Rabbit’s' },
					{
						kind: 'artist_sort',
						current: null,
						value: 'Petit Rabbit’s',
						follows_artist: true
					}
				]
			}
		]);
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
		const r = makeResult([
			{
				id: 1,
				via: 'acoustid',
				position: '1',
				suggestions: [
					{ kind: 'artist', current: 'Foo', value: 'Baz' },
					{ kind: 'artist_sort', current: null, value: 'Baz', follows_artist: true }
				]
			},
			{
				id: 2,
				via: 'acoustid',
				position: '2',
				suggestions: [
					{ kind: 'artist', current: 'Bar', value: 'Baz' },
					{ kind: 'artist_sort', current: null, value: 'Baz', follows_artist: true }
				]
			}
		]);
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
		const r = makeResult([
			{
				id: 1,
				via: 'acoustid',
				position: '1',
				suggestions: [
					{ kind: 'artist', current: 'Yuki Kajiura', value: 'Kajiura Yuki' },
					{
						kind: 'artist_sort',
						current: null,
						value: 'Kajiura, Yuki',
						follows_artist: true
					}
				]
			},
			{
				id: 2,
				via: 'acoustid',
				position: '2',
				suggestions: [
					{ kind: 'artist', current: null, value: 'Kajiura Yuki' },
					{
						kind: 'artist_sort',
						current: null,
						value: 'Kajiura, Yuki'
					}
				]
			}
		]);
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
