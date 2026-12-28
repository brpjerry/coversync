import { describe, expect, it } from 'vitest';
import type { ImportPlan } from './api';
import {
	buildImportEdits,
	sharedTrackValue,
	tracksAgreeOn,
	type ImportEditsInput
} from './import-edits';

type PlanTrack = ImportPlan['tracks'][number];

function makeTrack(id: number, values: Record<string, string>): PlanTrack {
	return {
		id,
		title: `Track ${id}`,
		file_name: `0${id}.flac`,
		missing: [],
		values,
		dest: null,
		autofilled: {},
		unreadable: [],
		to_flac: false
	};
}

/** What an import writes; `series` (album) and `mood_note` (track) are the custom tags. */
const written = ({
	albumValues = {},
	trackValues = {},
	...input
}: Partial<ImportEditsInput> & {
	tracks: PlanTrack[];
	albumValues?: Record<string, string>;
	trackValues?: Record<number, Record<string, string>>;
}) =>
	buildImportEdits({
		base: {},
		accepted: {},
		albumCols: ['series'],
		trackCols: ['mood_note'],
		custom: new Set(['series', 'mood_note']),
		required: [],
		value: (id, kind) => (id === null ? albumValues : trackValues[id])?.[kind] ?? '',
		collection: '',
		...input
	});

describe('import-edits', () => {
	// Bugs caught: 0, False positives: 0
	it('computes agreement and shared values across tracks', () => {
		const same = [makeTrack(1, { series: 'Nichijou' }), makeTrack(2, { series: 'Nichijou' })];
		expect(tracksAgreeOn(same, 'series')).toBe(true);
		expect(sharedTrackValue(same, 'series')).toBe('Nichijou');

		const mixed = [makeTrack(1, { series: 'A' }), makeTrack(2, { series: 'B' })];
		expect(tracksAgreeOn(mixed, 'series')).toBe(false);
		expect(sharedTrackValue(mixed, 'series')).toBe('');
	});

	// Bugs caught: 0, False positives: 0
	it('writes an album value to the tracks that differ from it', () => {
		const tracks = [makeTrack(1, { series: 'A' }), makeTrack(2, { series: 'B' })];
		expect(written({ tracks, albumValues: { series: ' A ' } })).toEqual({ 2: { series: 'A' } });
	});

	// Bugs caught: 0, False positives: 0
	it('clears only an optional custom tag that every track shares for a blank album field', () => {
		const shared = [
			makeTrack(1, { series: 'A', album: 'X' }),
			makeTrack(2, { series: 'A', album: 'X' })
		];
		const blank = { series: '', album: '' };
		expect(written({ tracks: shared, albumValues: blank })).toEqual({
			1: { series: '' },
			2: { series: '' }
		});
		expect(written({ tracks: shared, albumValues: blank, required: ['series'] })).toEqual({});
		expect(
			written({ tracks: shared, albumValues: blank, albumCols: ['album'], required: ['album'] })
		).toEqual({});

		const mixed = [makeTrack(1, { series: 'A' }), makeTrack(2, { series: 'B' })];
		expect(written({ tracks: mixed, albumValues: blank })).toEqual({});
	});

	// Bugs caught: 0, False positives: 0
	it('clears a custom tag for a blank track cell, needed or not, but no other tag', () => {
		const tracks = [
			makeTrack(1, { mood_note: 'Calm', title: 'One' }),
			makeTrack(2, { mood_note: '', title: 'Two' })
		];
		expect(
			written({
				tracks,
				trackCols: ['title', 'mood_note'],
				trackValues: {
					1: { mood_note: '', title: '' },
					2: { mood_note: '  Upbeat  ', title: 'Second' }
				}
			})
		).toEqual({ 1: { mood_note: '' }, 2: { mood_note: 'Upbeat', title: 'Second' } });
	});

	// Bugs caught: 0, False positives: 0
	it('keeps accepted suggestions unless something else is typed, for a required tag too', () => {
		const tracks = [makeTrack(1, { date: '' }), makeTrack(2, { date: '1999' })];
		const input = {
			tracks,
			albumCols: ['date'],
			required: ['date'],
			base: { 1: { title: 'Typed before' } },
			accepted: { 1: { date: '2001', genre: 'Jazz' }, 2: { date: '2001' } }
		};
		expect(written({ ...input, albumValues: { date: '' } })).toEqual({
			1: { title: 'Typed before', date: '2001', genre: 'Jazz' },
			2: { date: '2001' }
		});
		expect(written({ ...input, albumValues: { date: '2002' } })).toEqual({
			1: { title: 'Typed before', date: '2002', genre: 'Jazz' },
			2: { date: '2002' }
		});
	});

	// Bugs caught: 0, False positives: 0
	it('writes the collection to the tracks that have another', () => {
		const tracks = [makeTrack(1, { collection: 'Anime' }), makeTrack(2, {})];
		expect(written({ tracks, collection: 'Anime' })).toEqual({ 2: { collection: 'Anime' } });
		expect(written({ tracks })).toEqual({ 1: { collection: '' } });
	});
});
