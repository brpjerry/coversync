import { describe, expect, it } from 'vitest';
import {
	editEnter,
	editTab,
	extractLimits,
	extractTemplateCollections,
	insertSnippet,
	offsetAtLineCol,
	rewriteLimit,
	tokenizeStructure
} from './structure-editor';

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
			{ kind: 'dir-delim', text: '{%' },
			{ kind: 'keyword', text: 'if' },
			{ kind: 'var', text: 'collection' },
			{ kind: 'op', text: '==' },
			{ kind: 'string', text: '"Soundtracks"' },
			{ kind: 'op', text: 'and' },
			{ kind: 'op', text: 'not' },
			{ kind: 'flag', text: 'single' },
			{ kind: 'dir-delim', text: '%}' }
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
	it('preserves exact text on unclosed directives, escaped quotes, and CRLF line endings', () => {
		const messy = '{% if collection == "A \\"B\\""\r\n  {album}';
		const lines = tokenizeStructure(messy);
		expect(lines.map((l) => l.map((t) => t.text).join(''))).toEqual([
			'{% if collection == "A \\"B\\""',
			'  {album}'
		]);
		expect(lines[0].find((t) => t.kind === 'string')?.text).toBe('"A \\"B\\""');
	});

	// Bugs caught: 0, False positives: 0
	it('extracts unique collection names from equality and membership conditions', () => {
		const src = [
			'{% if collection == "Soundtracks" %}',
			'  {collection}/{album}',
			'{% elif collection in ("Anime (2020)", \'Games\', "Soundtracks") %}',
			'  {collection}/{album_artist}/{album}',
			'{% elif album == \'collection == "Fake"\' or collection != "A \\"Quoted\\" Mix" %}',
			'  {album_artist}/{album}',
			'{% endif %}/{title}'
		].join('\n');
		expect(extractTemplateCollections(src)).toEqual([
			'Soundtracks',
			'Anime (2020)',
			'Games',
			'A "Quoted" Mix'
		]);
		expect(extractTemplateCollections('{album_artist}/{album}/{title}')).toEqual([]);
	});

	// Bugs caught: 0, False positives: 0
	it('indents and outdents single lines and multi-line selections cleanly', () => {
		// Single caret Tab inserts two spaces
		const a = editTab('{album}', 0, 0, false);
		expect(a).toEqual({ value: '  {album}', start: 2, end: 2 });

		// Shift+Tab outdents up to two spaces without crossing line start
		const b = editTab('  {album}', 3, 3, true);
		expect(b).toEqual({ value: '{album}', start: 1, end: 1 });
		const b2 = editTab(' {album}', 1, 1, true);
		expect(b2).toEqual({ value: '{album}', start: 0, end: 0 });

		// Multi-line selection indents and outdents every covered line (skipping trailing col 0)
		const multi = 'line1\nline2\nline3';
		const ind = editTab(multi, 0, 12, false); // "line1\nline2\n" -> lines 1 & 2 only
		expect(ind.value).toBe('  line1\n  line2\nline3');
		expect(ind.start).toBe(2);
		expect(ind.end).toBe(16);

		const out = editTab(ind.value, ind.start, ind.end, true);
		expect(out.value).toBe(multi);
		expect(out.start).toBe(0);
		expect(out.end).toBe(12);

		// Outdenting when selection ends inside the last line's leading spaces clamps to line start
		const clamped = editTab('  a\n  b', 0, 5, true);
		expect(clamped).toEqual({ value: 'a\nb', start: 0, end: 2 });

		// Shift+Tab at offset 0 on a leading blank line leaves the newline intact
		const blankFirst = editTab('\n{title}', 0, 0, true);
		expect(blankFirst).toEqual({ value: '\n{title}', start: 0, end: 0 });
		// Selecting the first newline and indenting indents only line 1
		const indentBlankFirst = editTab('\n{title}', 0, 1, false);
		expect(indentBlankFirst).toEqual({ value: '  \n{title}', start: 2, end: 3 });
	});

	// Bugs caught: 0, False positives: 0
	it('auto-indents on Enter after block-opening directives and preserves current indentation', () => {
		const afterIf = '{% if collection %}';
		const r1 = editEnter(afterIf, afterIf.length, afterIf.length);
		expect(r1.value).toBe('{% if collection %}\n  ');
		expect(r1.start).toBe(r1.value.length);

		const indentedLine = '  {collection}/{album}';
		const r2 = editEnter(indentedLine, indentedLine.length, indentedLine.length);
		expect(r2.value).toBe('  {collection}/{album}\n  ');

		const nestedElif = '  {% elif genre == "Rock" %}';
		const r3 = editEnter(nestedElif, nestedElif.length, nestedElif.length);
		expect(r3.value).toBe('  {% elif genre == "Rock" %}\n    ');

		// Multiline `{% if ... %}` header closing on a later line still indents the body
		const multilineIf = '{% if collection in (\n  "Anime",\n  "Games"\n) %}';
		const r4 = editEnter(multilineIf, multilineIf.length, multilineIf.length);
		expect(r4.value).toBe(`${multilineIf}\n  `);
		expect(r4.start).toBe(r4.value.length);

		// Enter at offset 0 on a leading blank line does not copy indentation from line 2
		const leadBlank = '\n  {title}';
		const r5 = editEnter(leadBlank, 0, 0);
		expect(r5).toEqual({ value: '\n\n  {title}', start: 1, end: 1 });
	});

	// Bugs caught: 0, False positives: 0
	it('inserts multi-line snippets preserving line indentation and selecting placeholders', () => {
		const src = '  ';
		const snippet = '{% if collection == "Soundtracks" %}\n  {collection}/{album}\n{% endif %}';
		const res = insertSnippet(src, 2, 2, snippet, 'Soundtracks');
		expect(res.value).toBe(
			'  {% if collection == "Soundtracks" %}\n    {collection}/{album}\n  {% endif %}'
		);
		expect(res.value.slice(res.start, res.end)).toBe('Soundtracks');

		// Fixed empty-quote slot avoids matching `collection` on the left of `==`
		const emptySlot = '{% if collection == "" %}\n  {collection}/{album}\n{% endif %}';
		const slot = insertSnippet('', 0, 0, emptySlot, '""');
		const at = slot.start + 1;
		const filled = slot.value.slice(0, at) + 'collection' + slot.value.slice(at);
		expect(filled.slice(at, at + 'collection'.length)).toBe('collection');
		expect(filled.startsWith('{% if collection == "collection" %}')).toBe(true);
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

	// Bugs caught: 0, False positives: 0
	it('extracts and rewrites variable length limits without touching quoted directive strings', () => {
		const src = '{% if album == "{album:10}" %}\n  {album:40}/{title}\n{% endif %}';
		expect(extractLimits(src)).toEqual([
			['album', '40'],
			['title', '']
		]);
		expect(rewriteLimit(src, 'album', '25')).toBe(
			'{% if album == "{album:10}" %}\n  {album:25}/{title}\n{% endif %}'
		);
		expect(rewriteLimit(src, 'album', '')).toBe(
			'{% if album == "{album:10}" %}\n  {album}/{title}\n{% endif %}'
		);
	});

	// Bugs caught: 0, False positives: 1
	it('tokenizes, indents, and handles limits for inline and block {% set %} declarations', () => {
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
			{ kind: 'dir-delim', text: '{%' },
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
			{ kind: 'dir-delim', text: '%}' }
		]);

		// Block set & endset keywords
		expect(lines[2].filter((t) => t.kind !== 'plain')).toEqual([
			{ kind: 'dir-delim', text: '{%' },
			{ kind: 'keyword', text: 'set' },
			{ kind: 'var', text: 'track_name' },
			{ kind: 'dir-delim', text: '%}' }
		]);
		expect(lines[4].filter((t) => t.kind !== 'plain')).toEqual([
			{ kind: 'dir-delim', text: '{%' },
			{ kind: 'keyword', text: 'endset' },
			{ kind: 'dir-delim', text: '%}' }
		]);

		// Apostrophe in inline `{% set %}` does not break subsequent collection extraction
		expect(extractTemplateCollections(src)).toEqual(['Anime']);

		// Limits include tags inside inline `{% set %}` and exclude declared variable names
		expect(extractLimits(src)).toEqual([
			['album', '40'],
			['title', ''],
			['collection', ''],
			['album_artist', '']
		]);
		const updated = rewriteLimit(src, 'album', '30');
		expect(updated).toContain('{% set album_slug = {album:30}/');
		expect(updated).toContain('{album:30}/{track_name}');
		expect(rewriteLimit(src, 'album_slug', '20')).toBe(src);

		// Enter auto-indents after block `{% set name %}` but not after inline `{% set name = ... %}`
		const blockHeader = '{% set track_name %}';
		expect(editEnter(blockHeader, blockHeader.length, blockHeader.length).value).toBe(
			'{% set track_name %}\n  '
		);
		const inlineDecl = '{% set album_slug = {album}/{title} %}';
		expect(editEnter(inlineDecl, inlineDecl.length, inlineDecl.length).value).toBe(
			'{% set album_slug = {album}/{title} %}\n'
		);

		// Unclosed `{%` or inline `{% set =` stays lossless and does not drop later limits
		const partial = '{% if \n{album:40}/{title}';
		expect(tokenizeStructure(partial).map((l) => l.map((t) => t.text).join(''))).toEqual(
			partial.split('\n')
		);
		expect(extractLimits(partial)).toEqual([
			['album', '40'],
			['title', '']
		]);
		const partialSet = '{% set foo = {album:20}/{title}';
		expect(tokenizeStructure(partialSet).map((l) => l.map((t) => t.text).join(''))).toEqual([
			partialSet
		]);
		expect(extractLimits(partialSet)).toEqual([
			['album', '20'],
			['title', '']
		]);
		expect(extractTemplateCollections(partialSet)).toEqual([]);
	});
});
