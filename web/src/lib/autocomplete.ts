import { fold } from './format.ts';

/** The options with `query` in them, whatever its case and accents. Those that start with it come first. */
export function filterSuggestions(options: readonly string[], query: string): readonly string[] {
	const needle = fold(query.trim());
	if (!needle) return options;

	const prefix: string[] = [];
	const contains: string[] = [];
	for (const item of options) {
		const hay = fold(item);
		if (hay.startsWith(needle)) prefix.push(item);
		else if (hay.includes(needle)) contains.push(item);
	}
	return [...prefix, ...contains];
}
