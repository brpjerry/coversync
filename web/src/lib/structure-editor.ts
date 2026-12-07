// Pure editing, tokenizing, and inspection helpers for folder structure templates.

export type TokenKind =
	| 'plain'
	| 'slash'
	| 'var'
	| 'limit'
	| 'dir-delim'
	| 'keyword'
	| 'op'
	| 'flag'
	| 'string'
	| 'legacy';

export interface HighlightToken {
	kind: TokenKind;
	text: string;
}

export interface EditResult {
	value: string;
	start: number;
	end: number;
}

export const INDENT = '  ';

const DIRECTIVE_KEYWORDS = new Set(['if', 'elif', 'else', 'endif', 'set', 'endset']);
const DIRECTIVE_OPS = new Set(['and', 'or', 'not', 'in']);
const DIRECTIVE_FLAGS = new Set(['multi_disc', 'single']);

/** Numbers and dates are short already. */
const UNLIMITED = new Set([
	'year',
	'date',
	'track_number',
	'track_total',
	'disc_number',
	'disc_total'
]);

/** True when a directive starting with `{%` at `at` begins with keyword `set`. */
function isSetDirective(source: string, at: number): boolean {
	let i = at + 2;
	while (i < source.length && /[ \t\r\n]/.test(source[i])) i += 1;
	if (!source.startsWith('set', i)) return false;
	const after = source[i + 3];
	return after === undefined || !/[A-Za-z0-9_]/.test(after);
}

/**
 * Find the UTF-16 index of the closing `%}` for a `{%` at `at`, or `-1`
 * if unclosed. Matches Rust `find_directive_end`: `{% set ... %}` scans
 * directly for `%}` so apostrophes in template literals don't open strings.
 */
function findDirectiveEnd(source: string, at: number): number {
	const n = source.length;
	if (isSetDirective(source, at)) {
		return source.indexOf('%}', at + 2);
	}
	let i = at + 2;
	let quote = '';
	while (i < n) {
		const ch = source[i];
		if (quote) {
			if (ch === '\\' && i + 1 < n) {
				i += 2;
				continue;
			}
			if (ch === quote) quote = '';
			i += 1;
			continue;
		}
		if (ch === '"' || ch === "'") {
			quote = ch;
			i += 1;
		} else if (ch === '%' && source[i + 1] === '}') {
			return i;
		} else {
			i += 1;
		}
	}
	return -1;
}

interface ParsedSetDirective {
	name: string;
	/** Start/end offsets of an inline `{% set name = <rhs> %}` body, or `null` for block form. */
	rhsStart: number | null;
	rhsEnd: number | null;
}

function parseSetDirective(source: string, at: number, close: number): ParsedSetDirective | null {
	let i = at + 2;
	while (i < close && /[ \t\r\n]/.test(source[i])) i += 1;
	if (!source.startsWith('set', i)) return null;
	i += 3;
	if (i < close && /[A-Za-z0-9_]/.test(source[i])) return null;
	while (i < close && /[ \t\r\n]/.test(source[i])) i += 1;
	const nameStart = i;
	if (i < close && /[A-Za-z_]/.test(source[i])) {
		i += 1;
		while (i < close && /[A-Za-z0-9_]/.test(source[i])) i += 1;
	}
	if (i === nameStart) return null;
	const name = source.slice(nameStart, i);
	while (i < close && /[ \t\r\n]/.test(source[i])) i += 1;
	if (i === close) {
		return { name, rhsStart: null, rhsEnd: null };
	}
	if (source[i] === '=') {
		return { name, rhsStart: i + 1, rhsEnd: close };
	}
	return null;
}

/** All variable names declared via `{% set name ... %}` in `source`. */
export function extractDeclaredVars(source: string): Set<string> {
	const declared = new Set<string>();
	let i = 0;
	while (i < source.length) {
		const at = source.indexOf('{%', i);
		if (at === -1) break;
		const close = findDirectiveEnd(source, at);
		if (close === -1) break;
		if (isSetDirective(source, at)) {
			const parsed = parseSetDirective(source, at, close);
			if (parsed) declared.add(parsed.name);
		}
		i = close + 2;
	}
	return declared;
}

interface VarSpan {
	start: number;
	end: number;
	id: string;
	max: string;
}

/** Find every `{id}` / `{id:max}` output token outside condition directives (including inside inline `{% set %}` values). */
function scanOutputVars(source: string): VarSpan[] {
	const spans: VarSpan[] = [];
	const scanRange = (from: number, to: number) => {
		let i = from;
		while (i < to) {
			if (source[i] === '{' && source[i + 1] === '%') {
				const close = findDirectiveEnd(source, i);
				if (close === -1 || close >= to) {
					i += 2;
					continue;
				}
				if (isSetDirective(source, i)) {
					const parsed = parseSetDirective(source, i, close);
					if (parsed && parsed.rhsStart !== null && parsed.rhsEnd !== null) {
						scanRange(parsed.rhsStart, parsed.rhsEnd);
					}
				}
				i = close + 2;
				continue;
			}
			if (source[i] === '{') {
				const close = source.indexOf('}', i + 1);
				if (close !== -1 && close < to) {
					const inner = source.slice(i + 1, close);
					const m = /^\s*([a-z0-9_]+)\s*(?::\s*(\d*)\s*)?$/.exec(inner);
					if (m) {
						spans.push({ start: i, end: close + 1, id: m[1], max: m[2] ?? '' });
						i = close + 1;
						continue;
					}
				}
			}
			i += 1;
		}
	};
	scanRange(0, source.length);
	return spans;
}

/** Text tag variables the structure uses (excluding declared `{% set %}` vars), each with its limit (`''` for none). */
export function extractLimits(source: string): [string, string][] {
	const declared = extractDeclaredVars(source);
	const out = new Map<string, string>();
	for (const { id, max } of scanOutputVars(source)) {
		if (!UNLIMITED.has(id) && !declared.has(id) && !out.has(id)) {
			out.set(id, max);
		}
	}
	return [...out];
}

/** Rewrite every `{id}` output token with the new limit; empty or `<= 0` removes it. */
export function rewriteLimit(source: string, id: string, raw: string): string {
	const declared = extractDeclaredVars(source);
	if (declared.has(id)) return source;
	const n = parseInt(raw, 10);
	const replacement = n > 0 ? `{${id}:${n}}` : `{${id}}`;
	const spans = scanOutputVars(source).filter((s) => s.id === id);
	if (spans.length === 0) return source;
	let out = '';
	let cursor = 0;
	for (const span of spans) {
		out += source.slice(cursor, span.start) + replacement;
		cursor = span.end;
	}
	out += source.slice(cursor);
	return out;
}

/**
 * Tokenize a folder structure template into lines of syntax-highlighted spans.
 * Concatenating every token's `.text` on a line always equals that exact line
 * verbatim (preserving every space and tab) so a transparent `<textarea>` stays
 * pixel-aligned with the rendered overlay.
 */
export function tokenizeStructure(source: string): HighlightToken[][] {
	const lines: HighlightToken[][] = [[]];
	const push = (kind: TokenKind, text: string) => {
		if (!text) return;
		const parts = text.split(/\r\n|\r|\n/);
		for (let p = 0; p < parts.length; p++) {
			if (p > 0) lines.push([]);
			const seg = parts[p];
			if (!seg) continue;
			const cur = lines[lines.length - 1];
			const prev = cur[cur.length - 1];
			if (prev && prev.kind === kind) prev.text += seg;
			else cur.push({ kind, text: seg });
		}
	};

	const n = source.length;
	let i = 0;
	let inDirective = false;
	let inInlineSetRhs = false;
	let inVar = false;
	let varSawColon = false;
	let inOptional = false;

	while (i < n) {
		if (inDirective) {
			if (source[i] === '%' && source[i + 1] === '}') {
				push('dir-delim', '%}');
				i += 2;
				inDirective = false;
				continue;
			}
			const ch = source[i];
			if (ch === '"' || ch === "'") {
				const quote = ch;
				let j = i + 1;
				while (j < n && source[j] !== quote) {
					if (source[j] === '\\' && j + 1 < n) j += 2;
					else j += 1;
				}
				if (j < n && source[j] === quote) j += 1;
				push('string', source.slice(i, j));
				i = j;
				continue;
			}
			if ((ch === '=' || ch === '!') && source[i + 1] === '=') {
				push('op', source.slice(i, i + 2));
				i += 2;
				continue;
			}
			if (ch === '(' || ch === ')' || ch === ',') {
				push('op', ch);
				i += 1;
				continue;
			}
			if (/[A-Za-z_]/.test(ch)) {
				let j = i + 1;
				while (j < n && /[A-Za-z0-9_]/.test(source[j])) j += 1;
				const word = source.slice(i, j);
				const kind: TokenKind = DIRECTIVE_KEYWORDS.has(word)
					? 'keyword'
					: DIRECTIVE_OPS.has(word)
						? 'op'
						: DIRECTIVE_FLAGS.has(word)
							? 'flag'
							: 'var';
				push(kind, word);
				i = j;
				continue;
			}
			// Whitespace or other characters inside `{% ... %}`.
			let j = i + 1;
			while (
				j < n &&
				!(source[j] === '%' && source[j + 1] === '}') &&
				!/["'=!(,)A-Za-z_]/.test(source[j])
			) {
				j += 1;
			}
			push('plain', source.slice(i, j));
			i = j;
			continue;
		}

		if (inInlineSetRhs && source[i] === '%' && source[i + 1] === '}') {
			push('dir-delim', '%}');
			i += 2;
			inInlineSetRhs = false;
			inVar = false;
			varSawColon = false;
			inOptional = false;
			continue;
		}

		if (inVar) {
			const ch = source[i];
			if (ch === '}') {
				push('var', '}');
				i += 1;
				inVar = false;
				varSawColon = false;
				continue;
			}
			if (ch === ':') {
				push('limit', ':');
				i += 1;
				varSawColon = true;
				continue;
			}
			let j = i + 1;
			while (
				j < n &&
				source[j] !== '}' &&
				source[j] !== ':' &&
				!(inInlineSetRhs && source[j] === '%' && source[j + 1] === '}')
			) {
				j += 1;
			}
			push(varSawColon ? 'limit' : 'var', source.slice(i, j));
			i = j;
			continue;
		}

		const ch = source[i];
		if (!inOptional && !inInlineSetRhs && ch === '{' && source[i + 1] === '%') {
			push('dir-delim', '{%');
			const dirStart = i;
			i += 2;
			if (isSetDirective(source, dirStart)) {
				// Tokenize `set <name> =` header cleanly, then switch to inline RHS template mode if `=` is present.
				let j = i;
				while (j < n && /[ \t\r\n]/.test(source[j])) j += 1;
				push('plain', source.slice(i, j));
				push('keyword', source.slice(j, j + 3));
				i = j + 3;
				j = i;
				while (j < n && /[ \t\r\n]/.test(source[j])) j += 1;
				push('plain', source.slice(i, j));
				i = j;
				if (i < n && /[A-Za-z_]/.test(source[i])) {
					j = i + 1;
					while (j < n && /[A-Za-z0-9_]/.test(source[j])) j += 1;
					push('var', source.slice(i, j));
					i = j;
					while (j < n && /[ \t\r\n]/.test(source[j])) j += 1;
					push('plain', source.slice(i, j));
					i = j;
					if (source[i] === '=') {
						push('op', '=');
						i += 1;
						inInlineSetRhs = true;
						continue;
					}
				}
				inDirective = true;
				continue;
			}
			inDirective = true;
			continue;
		}
		if (ch === '{') {
			push('var', '{');
			i += 1;
			inVar = true;
			varSawColon = false;
			continue;
		}
		if (ch === '/') {
			push('slash', '/');
			i += 1;
			continue;
		}
		if (ch === '<' && !inOptional) {
			push('legacy', '<');
			i += 1;
			inOptional = true;
			continue;
		}
		if (ch === '>' && inOptional) {
			push('legacy', '>');
			i += 1;
			inOptional = false;
			continue;
		}

		let j = i + 1;
		while (
			j < n &&
			source[j] !== '{' &&
			source[j] !== '/' &&
			source[j] !== '<' &&
			source[j] !== '>' &&
			!(inInlineSetRhs && source[j] === '%' && source[j + 1] === '}')
		) {
			j += 1;
		}
		push('plain', source.slice(i, j));
		i = j;
	}

	return lines;
}

/**
 * Unescape a quoted string literal from inside a `{% ... %}` directive
 * (matching `template.rs`'s `lex_expr` escapes: `\\`, `\"`, `\'`).
 */
function unescapeQuoted(quoted: string): string {
	const inner = quoted.slice(1, -1);
	let out = '';
	for (let i = 0; i < inner.length; i++) {
		if (inner[i] === '\\' && i + 1 < inner.length) {
			out += inner[i + 1];
			i += 1;
		} else {
			out += inner[i];
		}
	}
	return out;
}

/**
 * Extract unique non-empty collection names referenced in `collection == "..."`,
 * `collection != "..."`, `collection in (...)`, or `collection not in (...)`
 * conditions, in order of first appearance.
 */
export function extractTemplateCollections(source: string): string[] {
	const out: string[] = [];
	const add = (raw: string) => {
		const s = unescapeQuoted(raw).trim();
		if (s && !out.includes(s)) out.push(s);
	};

	const tokenRe =
		/"(?:[^"\\]|\\[\s\S])*"|'(?:[^'\\]|\\[\s\S])*'|==|!=|[(),]|[A-Za-z_][A-Za-z0-9_]*/g;

	let cursor = 0;
	while (cursor < source.length) {
		const at = source.indexOf('{%', cursor);
		if (at === -1) break;
		const close = findDirectiveEnd(source, at);
		if (close === -1) break;
		cursor = close + 2;
		if (isSetDirective(source, at)) continue;
		const inner = source.slice(at + 2, close);
		const toks = [...inner.matchAll(tokenRe)].map((m) => m[0]);
		for (let i = 0; i < toks.length; i++) {
			if (toks[i] !== 'collection') continue;
			const next = toks[i + 1];
			if (next === '==' || next === '!=') {
				const str = toks[i + 2];
				if (str && (str[0] === '"' || str[0] === "'")) {
					add(str);
					i += 2;
				}
			} else if (next === 'in' || (next === 'not' && toks[i + 2] === 'in')) {
				let j = next === 'in' ? i + 2 : i + 3;
				if (toks[j] !== '(') continue;
				j += 1;
				while (j < toks.length && toks[j] !== ')') {
					const tok = toks[j];
					if (tok[0] === '"' || tok[0] === "'") add(tok);
					j += 1;
				}
				i = j;
			}
		}
	}
	return out;
}

/** Convert a 1-based `(line, charColumn)` position from the server into a UTF-16 string offset. */
export function offsetAtLineCol(source: string, line: number, column: number): number {
	const targetLine = Math.max(1, line);
	const targetCol = Math.max(1, column);
	let curLine = 1;
	let i = 0;
	while (i < source.length && curLine < targetLine) {
		if (source[i] === '\r') {
			i += source[i + 1] === '\n' ? 2 : 1;
			curLine += 1;
		} else if (source[i] === '\n') {
			i += 1;
			curLine += 1;
		} else {
			i += 1;
		}
	}
	let col = 1;
	while (i < source.length && col < targetCol && source[i] !== '\n' && source[i] !== '\r') {
		const cp = source.codePointAt(i);
		i += cp !== undefined && cp > 0xffff ? 2 : 1;
		col += 1;
	}
	return i;
}

/** Starting offset of the line containing `pos` in `value`. */
function lineStartOf(value: string, pos: number): number {
	return pos === 0 ? 0 : value.lastIndexOf('\n', pos - 1) + 1;
}

/** Handle `Tab` / `Shift+Tab` indentation inside the template editor. */
export function editTab(value: string, start: number, end: number, shift: boolean): EditResult {
	// Single caret with Tab: insert two spaces at the caret.
	if (!shift && start === end) {
		return {
			value: value.slice(0, start) + INDENT + value.slice(end),
			start: start + INDENT.length,
			end: start + INDENT.length
		};
	}

	const blockStart = lineStartOf(value, start);
	// If a multi-line selection ends right at column 0 of a new line, don't indent that trailing line.
	const effectiveEnd = end > start && value[end - 1] === '\n' ? end - 1 : end;
	const nextNl = value.indexOf('\n', effectiveEnd);
	const blockEnd = nextNl === -1 ? value.length : nextNl;
	const block = value.slice(blockStart, blockEnd);
	const lines = block.split('\n');

	let newStart = start;
	let newEnd = end;
	let lineStart = blockStart;
	const updated = lines.map((line, idx) => {
		const thisLineStart = lineStart;
		lineStart += line.length + 1;
		if (!shift) {
			if (idx === 0) newStart += INDENT.length;
			newEnd += INDENT.length;
			return INDENT + line;
		}
		const removed = line.startsWith(INDENT)
			? INDENT.length
			: line.startsWith(' ') || line.startsWith('\t')
				? 1
				: 0;
		if (removed > 0) {
			if (idx === 0) {
				newStart -= Math.min(removed, Math.max(0, start - thisLineStart));
			}
			if (idx === lines.length - 1 && effectiveEnd === end) {
				newEnd -= Math.min(removed, Math.max(0, end - thisLineStart));
			} else {
				newEnd -= removed;
			}
			return line.slice(removed);
		}
		return line;
	});

	const nextValue = value.slice(0, blockStart) + updated.join('\n') + value.slice(blockEnd);
	return {
		value: nextValue,
		start: Math.max(blockStart, newStart),
		end: Math.max(blockStart, newEnd)
	};
}

/** Matches a line ending with an opening or branch-starting directive (`if`, `elif`, `else`, or block `set`). */
const OPENS_BLOCK =
	/\{%\s*(?:if\b(?:[^%"']|%(?!\})|"(?:[^"\\]|\\[\s\S])*"|'(?:[^'\\]|\\[\s\S])*')*|elif\b(?:[^%"']|%(?!\})|"(?:[^"\\]|\\[\s\S])*"|'(?:[^'\\]|\\[\s\S])*')*|else|set\s+[A-Za-z_][A-Za-z0-9_]*)\s*%\}$/;

/** Handle `Enter` with auto-indentation matching the current line (and extra indent after `{% if/elif/else %}`). */
export function editEnter(value: string, start: number, end: number): EditResult {
	const lineStart = lineStartOf(value, start);
	const beforeCaret = value.slice(lineStart, start);
	const baseIndent = beforeCaret.match(/^[ \t]*/)?.[0] ?? '';
	const opensBlock =
		beforeCaret.trimEnd().endsWith('%}') && OPENS_BLOCK.test(value.slice(0, start).trimEnd());
	const extra = opensBlock ? INDENT : '';
	const insertion = '\n' + baseIndent + extra;
	return {
		value: value.slice(0, start) + insertion + value.slice(end),
		start: start + insertion.length,
		end: start + insertion.length
	};
}

/**
 * Insert `text` at `[start, end]`, indenting subsequent lines of a multi-line
 * snippet to match the current line's leading whitespace. If `select` is given,
 * selects the first occurrence of `select` inside the inserted snippet.
 */
export function insertSnippet(
	value: string,
	start: number,
	end: number,
	text: string,
	select?: string
): EditResult {
	const lineStart = lineStartOf(value, start);
	const baseIndent = value.slice(lineStart, start).match(/^[ \t]*/)?.[0] ?? '';
	const indented = text.includes('\n')
		? text
				.split('\n')
				.map((line, idx) => (idx === 0 ? line : baseIndent + line))
				.join('\n')
		: text;
	const nextValue = value.slice(0, start) + indented + value.slice(end);
	if (select) {
		const rel = indented.indexOf(select);
		if (rel !== -1) {
			return {
				value: nextValue,
				start: start + rel,
				end: start + rel + select.length
			};
		}
	}
	const caret = start + indented.length;
	return { value: nextValue, start: caret, end: caret };
}
