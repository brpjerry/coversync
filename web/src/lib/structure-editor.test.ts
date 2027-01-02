import { describe, expect, it } from 'vitest';
import {
	editEnter,
	editTab,
	insertSnippet,
	offsetAtLineCol,
	tokenizeStructure,
	type Edit
} from './structure-editor';

/** The text and selection after an edit. */
const after = (value: string, { from, to, text, select }: Edit) => ({
	value: value.slice(0, from) + text + value.slice(to),
	start: select[0],
	end: select[1]
});
const tab = (value: string, start: number, end: number, shift: boolean) =>
	after(value, editTab(value, start, end, shift));
const enter = (value: string, at = value.length) => after(value, editEnter(value, at, at));

/** The colored tokens of each line as one text, checked to add up to the source. */
const tokens = (src: string) => {
	const lines = tokenizeStructure(src);
	expect(lines.map((l) => l.map((t) => t.text).join(''))).toEqual(src.split(/\r?\n/));
	return lines.map((l) =>
		l
			.filter((t) => t.kind !== 'plain')
			.map((t) => `${t.kind} ${t.text}`)
			.join(' | ')
	);
};

describe('structure-editor', () => {
	// Bugs caught: 0, False positives: 0
	it('tokenizes conditionals, variables, limits, slashes, and legacy optionals losslessly', () => {
		const lines = tokens(
			[
				'{% if collection == "Soundtracks" and not single %}',
				'  {collection}/{album:40}',
				'{% elif multi_disc %}',
				'  {album_artist}/<{disc_number}->{title}',
				'{% else %}',
				'  {album_artist}/{title}',
				'{% endif %}'
			].join('\n')
		);
		expect(lines).toEqual([
			'delim {% | keyword if | var collection | op == | string "Soundtracks" | op and | op not | flag single | delim %}',
			'var {collection} | slash / | var {album | limit :40 | var }',
			'delim {% | keyword elif | flag multi_disc | delim %}',
			'var {album_artist} | slash / | legacy < | var {disc_number} | legacy > | var {title}',
			'delim {% | keyword else | delim %}',
			'var {album_artist} | slash / | var {title}',
			'delim {% | keyword endif | delim %}'
		]);
	});

	// Bugs caught: 0, False positives: 0
	it('preserves exact text on unclosed directives, quotes, and CRLF line endings', () => {
		expect(tokens('{% if collection == "A %B"\r\n  {album}')[0]).toContain('string "A %B"');
		const [unfinished] = tokens('{% if collection == "unfinished %}{title}');
		expect(unfinished).toContain('string "unfinished  | delim %} | var {title}');
		tokens('{% if \n{album:40}/{title}');
		tokens('{% set foo = {album:20}/{title}');
	});

	// Bugs caught: 0, False positives: 0
	it('indents and outdents single lines and multi-line selections cleanly', () => {
		const a = tab('{album}', 0, 0, false);
		expect(a).toEqual({ value: '  {album}', start: 2, end: 2 });

		// Up to two spaces go, none past the line's start.
		const b = tab('  {album}', 3, 3, true);
		expect(b).toEqual({ value: '{album}', start: 1, end: 1 });
		const b2 = tab(' {album}', 1, 1, true);
		expect(b2).toEqual({ value: '{album}', start: 0, end: 0 });

		// Every line it covers, but not one it only reaches the start of.
		const multi = 'line1\nline2\nline3';
		const ind = tab(multi, 0, 12, false);
		expect(ind.value).toBe('  line1\n  line2\nline3');
		expect(ind.start).toBe(2);
		expect(ind.end).toBe(16);

		const out = tab(ind.value, ind.start, ind.end, true);
		expect(out.value).toBe(multi);
		expect(out.start).toBe(0);
		expect(out.end).toBe(12);

		// A selection that ends in the last line's leading spaces then ends at that line's start.
		const clamped = tab('  a\n  b', 0, 5, true);
		expect(clamped).toEqual({ value: 'a\nb', start: 0, end: 2 });

		// On a blank first line, Shift+Tab leaves the newline.
		const blankFirst = tab('\n{title}', 0, 0, true);
		expect(blankFirst).toEqual({ value: '\n{title}', start: 0, end: 0 });
		// With only the first newline selected, just line 1 is indented.
		const indentBlankFirst = tab('\n{title}', 0, 1, false);
		expect(indentBlankFirst).toEqual({ value: '  \n{title}', start: 2, end: 3 });
	});

	// Bugs caught: 0, False positives: 0
	it('auto-indents on Enter after block-opening directives and preserves current indentation', () => {
		const afterIf = '{% if collection %}';
		const r1 = enter(afterIf);
		expect(r1.value).toBe('{% if collection %}\n  ');
		expect(r1.start).toBe(r1.value.length);

		const indentedLine = '  {collection}/{album}';
		const r2 = enter(indentedLine);
		expect(r2.value).toBe('  {collection}/{album}\n  ');

		const nestedElif = '  {% elif genre == "Rock" %}';
		const r3 = enter(nestedElif);
		expect(r3.value).toBe('  {% elif genre == "Rock" %}\n    ');

		// A tag over several lines indents what follows, too.
		const multilineIf = '{% if collection in (\n  "Anime",\n  "Games"\n) %}';
		const r4 = enter(multilineIf);
		expect(r4.value).toBe(`${multilineIf}\n  `);
		expect(r4.start).toBe(r4.value.length);

		// On a blank first line, not indented as the second is.
		const leadBlank = '\n  {title}';
		const r5 = enter(leadBlank, 0);
		expect(r5).toEqual({ value: '\n\n  {title}', start: 1, end: 1 });
	});

	// Bugs caught: 0, False positives: 0
	it('inserts multi-line snippets preserving line indentation and selecting placeholders', () => {
		const end = '" %}\n  {collection}/{album}\n{% endif %}';
		const edit = insertSnippet('  /{title}', 2, 3, '{% if collection == "', 'collection', end);
		const res = after('  /{title}', edit);
		expect(res.value).toBe(
			'  {% if collection == "collection" %}\n    {collection}/{album}\n  {% endif %}{title}'
		);
		expect(res.start).toBe('  {% if collection == "'.length);
		expect(res.value.slice(res.start, res.end)).toBe('collection');
		expect(after('{album}/', insertSnippet('{album}/', 8, 8, '{title}'))).toEqual({
			value: '{album}/{title}',
			start: 15,
			end: 15
		});
	});

	// Bugs caught: 0, False positives: 0
	it('converts 1-based server line and character column to UTF-16 offsets (including astral chars)', () => {
		const src = '🎵/{album}\n  {% if bad %}\n{title}';
		// The emoji is one character, but two UTF-16 units.
		expect(offsetAtLineCol(src, 1, 1)).toBe(0);
		expect(offsetAtLineCol(src, 1, 2)).toBe(2);
		const off = offsetAtLineCol(src, 2, 9);
		expect(src.slice(off, off + 3)).toBe('bad');
	});

	// Bugs caught: 0, False positives: 1
	it('tokenizes and indents inline and block {% set %} declarations', () => {
		const src = [
			"{% set label = O'Brien's %}",
			'{% set album_slug = {album:40}/<{disc_number}-><{track_number} - >{title} %}',
			'{% set track_name %}',
			'  {% if multi_disc %}{disc_number}-{% endif %}{title}',
			'{% endset %}',
			'{% if collection == "Anime" %}',
			'  {collection}/{album_slug}',
			'{% else %}',
			'  {label}/{album_artist}/{album}/{track_name}',
			'{% endif %}'
		].join('\n');

		const lines = tokens(src);
		expect(lines[1]).toBe(
			'delim {% | keyword set | var album_slug | op = | var {album | limit :40 | var } | slash / | ' +
				'legacy < | var {disc_number} | legacy >< | var {track_number} | legacy > | var {title} | delim %}'
		);
		expect(lines[2]).toBe('delim {% | keyword set | var track_name | delim %}');
		expect(lines[4]).toBe('delim {% | keyword endset | delim %}');

		// Indented after `{% set name %}`, which opens a block, but not after `{% set name = … %}`.
		const blockHeader = '{% set track_name %}';
		expect(enter(blockHeader).value).toBe('{% set track_name %}\n  ');
		const inlineDecl = '{% set album_slug = {album}/{title} %}';
		expect(enter(inlineDecl).value).toBe('{% set album_slug = {album}/{title} %}\n');
	});
});
