import { describe, expect, it } from 'vitest';
import type { ImportPlan } from './api';
import { buildImportEdits, sharedTrackValue, tracksAgreeOn } from './import-edits';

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
	it('handles optional album custom tags: set, clear shared, keep mixed when blank', () => {
		const agreed = [makeTrack(1, { series: 'Nichijou' }), makeTrack(2, { series: 'Nichijou' })];
		// Clearing an agreed optional album custom tag sends '' to every track.
		expect(
			buildImportEdits({
				tracks: agreed,
				base: {},
				accepted: {},
				failing: [],
				disagree: [],
				albumCols: ['series'],
				albumCustomIds: ['series'],
				trackCustomIds: [],
				customIdSet: new Set(['series']),
				albumValues: { series: '' },
				trackValues: {},
				collection: ''
			})
		).toEqual({ 1: { series: '' }, 2: { series: '' } });

		// Leaving a mixed optional album custom tag blank keeps each track's value.
		const mixed = [makeTrack(1, { series: 'A' }), makeTrack(2, { series: 'B' })];
		expect(
			buildImportEdits({
				tracks: mixed,
				base: {},
				accepted: {},
				failing: [],
				disagree: [],
				albumCols: ['series'],
				albumCustomIds: ['series'],
				trackCustomIds: [],
				customIdSet: new Set(['series']),
				albumValues: { series: '' },
				trackValues: {},
				collection: ''
			})
		).toEqual({});

		// Typing a value over a mixed optional album custom tag updates every differing track.
		expect(
			buildImportEdits({
				tracks: mixed,
				base: {},
				accepted: {},
				failing: [],
				disagree: [],
				albumCols: ['series'],
				albumCustomIds: ['series'],
				trackCustomIds: [],
				customIdSet: new Set(['series']),
				albumValues: { series: 'A' },
				trackValues: {},
				collection: ''
			})
		).toEqual({ 2: { series: 'A' } });
	});

	// Bugs caught: 0, False positives: 0
	it('handles track-scoped custom tags and required/disagreeing custom tags', () => {
		const tracks = [
			makeTrack(1, { mood_note: 'Calm', series: 'A' }),
			makeTrack(2, { mood_note: '', series: 'B' })
		];
		// Track-scoped custom cells send '' when cleared and the trimmed value when set.
		expect(
			buildImportEdits({
				tracks,
				base: {},
				accepted: {},
				failing: [],
				disagree: ['series'],
				albumCols: ['series'],
				albumCustomIds: ['series'],
				trackCustomIds: ['mood_note'],
				customIdSet: new Set(['series', 'mood_note']),
				albumValues: { series: '' },
				trackValues: {
					1: { mood_note: '' },
					2: { mood_note: '  Upbeat  ' }
				},
				collection: 'Anime'
			})
		).toEqual({
			1: { mood_note: '', collection: 'Anime' },
			2: { mood_note: 'Upbeat', collection: 'Anime' }
		});
	});
});
