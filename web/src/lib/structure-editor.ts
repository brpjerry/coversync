// Pure editing and tokenizing helpers for folder structure templates.

export type TokenKind =
	'plain' | 'slash' | 'var' | 'limit' | 'delim' | 'keyword' | 'op' | 'flag' | 'string' | 'legacy';

export interface HighlightToken {
	kind: TokenKind;
	text: string;
}

/** Put `text` in place of what's between `from` and `to`, then select `select`, which counts from the start of the new value. */
export interface Edit {
	from: number;
	to: number;
	text: string;
	select: [number, number];
}

const INDENT = '  ';

const WORDS: Record<string, TokenKind> = {
	if: 'keyword',
	elif: 'keyword',
	else: 'keyword',
	endif: 'keyword',
	set: 'keyword',
	endset: 'keyword',
	and: 'op',
	or: 'op',
	not: 'op',
	in: 'op',
	multi_disc: 'flag',
	single: 'flag'
};

/** A `{% … %}`, which the first `%}` ends; of a `{% set name = … %}` only up to the `=`, as text follows. */
const TAG = /(\{%\s*set\s+\w+\s*=|\{%[^]*?(?:%\}|$))/;
/** The tokens in a tag, and in the text around them. */
const IN_TAG =
	/(?<delim>\{%|%\})|(?<string>(?<quote>["'])[^]*?(?:\k<quote>|(?=%\}|$)))|(?<op>[=!]=|[=(),])|(?<word>[A-Za-z_]\w*)|\s+|[^]/g;
const IN_TEXT =
	/(?<delim>%\})|(?<slash>\/)|(?<legacy>[<>]+)|(?<var>\{\s*\w*\s*\}?|\})|(?<limit>:\s*\d*\s*(?=\}))|(?:[^{}:%/<>]|%(?!\}))+|[^]/g;

/**
 * Each line's tokens, to highlight. Their texts joined are exactly that line,
 * so the transparent `<textarea>` stays aligned with what's drawn under it.
 */
export function tokenizeStructure(source: string): HighlightToken[][] {
	const lines: HighlightToken[][] = [[]];
	source.split(TAG).forEach((part, i) => {
		// Every second part is a tag.
		for (const { 0: token, groups = {} } of part.matchAll(i % 2 ? IN_TAG : IN_TEXT)) {
			const name = Object.keys(groups).find((g) => groups[g]) ?? 'plain';
			const kind = name === 'word' ? (WORDS[token] ?? 'var') : (name as TokenKind);
			token.split(/\r?\n/).forEach((text, n) => {
				if (n) lines.push([]);
				if (text) lines.at(-1)!.push({ kind, text });
			});
		}
	});
	return lines;
}

/** Convert a 1-based `(line, charColumn)` position from the server into a UTF-16 string offset. */
export function offsetAtLineCol(source: string, line: number, column: number): number {
	const lines = source.split('\n').slice(0, line);
	const before = [...lines.pop()!].slice(0, column - 1).join('');
	return [...lines, before].join('\n').length;
}

/** Starting offset of the line containing `pos` in `value`. */
const lineStartOf = (value: string, pos: number) => value.slice(0, pos).lastIndexOf('\n') + 1;
/** The spaces and tabs the line containing `pos` starts with, up to `pos`. */
const indentAt = (value: string, pos: number) =>
	/^[ \t]*/.exec(value.slice(lineStartOf(value, pos), pos))![0];

/** Handle `Tab` / `Shift+Tab` indentation inside the template editor. */
export function editTab(value: string, start: number, end: number, shift: boolean): Edit {
	if (!shift && start === end) return insertSnippet(value, start, end, INDENT);
	const from = lineStartOf(value, start);
	// A selection that ends at the start of a line leaves that line out.
	const newline = value.indexOf('\n', end > start && value[end - 1] === '\n' ? end - 1 : end);
	const to = newline < 0 ? value.length : newline;
	const lines = value.slice(from, to).split('\n');
	const moved = lines.map((l) => (shift ? l.replace(/^(?: {1,2}|\t)/, '') : INDENT + l));
	const text = moved.join('\n');
	return {
		from,
		to,
		text,
		select: [
			Math.max(from, start + moved[0].length - lines[0].length),
			Math.max(from + text.lastIndexOf('\n') + 1, end + text.length - (to - from))
		]
	};
}

/** Handle `Enter`: indented as the current line is, and further after a tag that opens a block. */
export function editEnter(value: string, start: number, end: number): Edit {
	const [tag, after] = value
		.slice(0, start)
		.replace(/[ \t]+$/, '')
		.split(TAG)
		.slice(-2);
	const opens = after === '' && /^\{%\s*(?:if|elif|else|set)\b[^]*%\}$/.test(tag);
	return insertSnippet(value, start, end, opens ? `\n${INDENT}` : '\n');
}

/**
 * Insert `before`, `selected` and `after` in place of `[start, end]`, with
 * every new line indented as the current one is, and select `selected`.
 */
export function insertSnippet(
	value: string,
	start: number,
	end: number,
	before: string,
	selected = '',
	after = ''
): Edit {
	const indented = (text: string) => text.replaceAll('\n', `\n${indentAt(value, start)}`);
	const at = start + indented(before).length;
	return {
		from: start,
		to: end,
		text: indented(before + selected + after),
		select: [at, at + selected.length]
	};
}
