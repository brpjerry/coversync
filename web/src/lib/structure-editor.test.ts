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

describe('structure-editor', () => {
	// Bugs caught: 0, False positives: 0
	it('tokenizes conditionals, variables, limits, slashes, and legacy optionals losslessly', () => {
		const src = [
			'{% if collection == "Soundtracks" and not single %}',
			'  {collection}/{album:40}',
			'{% elif multi_disc %}',
			'  {album_artist}/<{disc_number}->{title}',
			'{% else %}',
			'  {album_artist}/{title}',
			'{% endif %}'
		].join('\n');

		const lines = tokenizeStructure(src);
		expect(lines.map((l) => l.map((t) => t.text).join(''))).toEqual(src.split('\n'));

		// Line 1: directive keywords, variable, operator, quoted string, boolean ops, flag
		expect(lines[0].filter((t) => t.kind !== 'plain')).toEqual([
			{ kind: 'delim', text: '{%' },
			{ kind: 'keyword', text: 'if' },
			{ kind: 'var', text: 'collection' },
			{ kind: 'op', text: '==' },
			{ kind: 'string', text: '"Soundtracks"' },
			{ kind: 'op', text: 'and' },
			{ kind: 'op', text: 'not' },
			{ kind: 'flag', text: 'single' },
			{ kind: 'delim', text: '%}' }
		]);

		// Line 2: variable + length limit + slash
		expect(lines[1]).toEqual([
			{ kind: 'plain', text: '  ' },
			{ kind: 'var', text: '{collection}' },
			{ kind: 'slash', text: '/' },
			{ kind: 'var', text: '{album' },
			{ kind: 'limit', text: ':40' },
			{ kind: 'var', text: '}' }
		]);

		// Line 4: legacy `< >` delimiters with variable inside
		expect(lines[3].filter((t) => t.kind === 'legacy')).toEqual([
			{ kind: 'legacy', text: '<' },
			{ kind: 'legacy', text: '>' }
		]);
	});

	// Bugs caught: 0, False positives: 0
	it('preserves exact text on unclosed directives, quotes, and CRLF line endings', () => {
		const messy = '{% if collection == "A %B"\r\n  {album}';
		const lines = tokenizeStructure(messy);
		expect(lines.map((l) => l.map((t) => t.text).join(''))).toEqual([
			'{% if collection == "A %B"',
			'  {album}'
		]);
		expect(lines[0].find((t) => t.kind === 'string')?.text).toBe('"A %B"');
	});

	// Bugs caught: 0, False positives: 0
	it('indents and outdents single lines and multi-line selections cleanly', () => {
		// Single caret Tab inserts two spaces
		const a = tab('{album}', 0, 0, false);
		expect(a).toEqual({ value: '  {album}', start: 2, end: 2 });

		// Shift+Tab outdents up to two spaces without crossing line start
		const b = tab('  {album}', 3, 3, true);
		expect(b).toEqual({ value: '{album}', start: 1, end: 1 });
		const b2 = tab(' {album}', 1, 1, true);
		expect(b2).toEqual({ value: '{album}', start: 0, end: 0 });

		// Multi-line selection indents and outdents every covered line (skipping trailing col 0)
		const multi = 'line1\nline2\nline3';
		const ind = tab(multi, 0, 12, false); // "line1\nline2\n" -> lines 1 & 2 only
		expect(ind.value).toBe('  line1\n  line2\nline3');
		expect(ind.start).toBe(2);
		expect(ind.end).toBe(16);

		const out = tab(ind.value, ind.start, ind.end, true);
		expect(out.value).toBe(multi);
		expect(out.start).toBe(0);
		expect(out.end).toBe(12);

		// Outdenting when selection ends inside the last line's leading spaces moves it as far as the line shrank
		const clamped = tab('  a\n  b', 0, 5, true);
		expect(clamped).toEqual({ value: 'a\nb', start: 0, end: 1 });

		// Shift+Tab at offset 0 on a leading blank line leaves the newline intact
		const blankFirst = tab('\n{title}', 0, 0, true);
		expect(blankFirst).toEqual({ value: '\n{title}', start: 0, end: 0 });
		// Selecting the first newline and indenting indents only line 1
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

		// Multiline `{% if ... %}` header closing on a later line still indents the body
		const multilineIf = '{% if collection in (\n  "Anime",\n  "Games"\n) %}';
		const r4 = enter(multilineIf);
		expect(r4.value).toBe(`${multilineIf}\n  `);
		expect(r4.start).toBe(r4.value.length);

		// Enter at offset 0 on a leading blank line does not copy indentation from line 2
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
		// Line 1 col 1 -> 0; col 2 -> 2 (after 2-code-unit emoji 🎵)
		expect(offsetAtLineCol(src, 1, 1)).toBe(0);
		expect(offsetAtLineCol(src, 1, 2)).toBe(2);
		// Line 2 col 9 -> 'b' in 'bad'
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

		const lines = tokenizeStructure(src);
		expect(lines.map((l) => l.map((t) => t.text).join(''))).toEqual(src.split('\n'));

		// Inline set highlights keyword, variable name, `=`, template vars/limits/slashes/legacy, and `%}`
		expect(lines[1].filter((t) => t.kind !== 'plain')).toEqual([
			{ kind: 'delim', text: '{%' },
			{ kind: 'keyword', text: 'set' },
			{ kind: 'var', text: 'album_slug' },
			{ kind: 'op', text: '=' },
			{ kind: 'var', text: '{album' },
			{ kind: 'limit', text: ':40' },
			{ kind: 'var', text: '}' },
			{ kind: 'slash', text: '/' },
			{ kind: 'legacy', text: '<' },
			{ kind: 'var', text: '{disc_number}' },
			{ kind: 'legacy', text: '><' },
			{ kind: 'var', text: '{track_number}' },
			{ kind: 'legacy', text: '>' },
			{ kind: 'var', text: '{title}' },
			{ kind: 'delim', text: '%}' }
		]);

		// Block set & endset keywords
		expect(lines[2].filter((t) => t.kind !== 'plain')).toEqual([
			{ kind: 'delim', text: '{%' },
			{ kind: 'keyword', text: 'set' },
			{ kind: 'var', text: 'track_name' },
			{ kind: 'delim', text: '%}' }
		]);
		expect(lines[4].filter((t) => t.kind !== 'plain')).toEqual([
			{ kind: 'delim', text: '{%' },
			{ kind: 'keyword', text: 'endset' },
			{ kind: 'delim', text: '%}' }
		]);

		// Enter auto-indents after block `{% set name %}` but not after inline `{% set name = ... %}`
		const blockHeader = '{% set track_name %}';
		expect(enter(blockHeader).value).toBe('{% set track_name %}\n  ');
		const inlineDecl = '{% set album_slug = {album}/{title} %}';
		expect(enter(inlineDecl).value).toBe('{% set album_slug = {album}/{title} %}\n');

		// Unclosed `{%` or inline `{% set =` stays lossless
		const partial = '{% if \n{album:40}/{title}';
		expect(tokenizeStructure(partial).map((l) => l.map((t) => t.text).join(''))).toEqual(
			partial.split('\n')
		);
		const partialSet = '{% set foo = {album:20}/{title}';
		expect(tokenizeStructure(partialSet).map((l) => l.map((t) => t.text).join(''))).toEqual([
			partialSet
		]);
	});
});
