import { fold } from './format.ts';

/**
 * Filter autocomplete suggestions against `query` using case- and diacritic-
 * insensitive matching (`fold`), placing prefix matches before substring
 * matches and deduplicating trimmed non-empty options.
 */
export function filterSuggestions(options: readonly string[], query: string): string[] {
	const seen = new Set<string>();
	const unique: string[] = [];
	for (const raw of options) {
		const v = raw.trim();
		if (v && !seen.has(v)) {
			seen.add(v);
			unique.push(v);
		}
	}
	const needle = fold(query.trim());
	if (!needle) return unique;

	const prefix: string[] = [];
	const contains: string[] = [];
	for (const item of unique) {
		const hay = fold(item);
		if (hay.startsWith(needle)) prefix.push(item);
		else if (hay.includes(needle)) contains.push(item);
	}
	return [...prefix, ...contains];
}
