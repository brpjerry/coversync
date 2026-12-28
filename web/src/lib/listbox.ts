import { fold } from '#lib/format.ts';

export interface Option<V> {
	value: V;
	label: string;
	/** Listed, but can't be chosen: a prompt such as "Choose a device". */
	disabled?: boolean;
}
export interface OptionGroup<V> {
	label: string;
	options: Option<V>[];
}

/** The options in the order they're listed, those in groups included. */
export const flat = <V>(items: readonly (Option<V> | OptionGroup<V>)[]): Option<V>[] =>
	items.flatMap((i) => ('options' in i ? i.options : [i]));

/**
 * The option `by` places from `at` (or from either end of the list, -1 and its
 * length). Where that can't be chosen, the last one on the way that can, or the
 * first past it; `at` again when there's none.
 */
export function move(options: readonly Option<unknown>[], at: number, by: number): number {
	const way = Math.sign(by);
	let found = -1;
	for (let i = at + way, n = 1; options[i] && (n <= Math.abs(by) || found < 0); i += way, n++)
		if (!options[i].disabled) found = i;
	return found < 0 && options[at] ? at : found;
}

/**
 * The option that `text`, typed while `at` was current, jumps to, or -1. More
 * letters narrow it down from there; one letter, or one again and again, goes
 * through the options that start with it.
 */
export function typed(options: readonly Option<unknown>[], text: string, at: number): number {
	const find = (start: string, from: number) => {
		for (let n = 0; n < options.length; n++) {
			const i = (from + n) % options.length;
			if (!options[i].disabled && fold(options[i].label).startsWith(start)) return i;
		}
		return -1;
	};
	const word = fold(text);
	const letters = [...word];
	if (!letters.length) return -1;
	const whole = letters.length > 1 ? find(word, Math.max(at, 0)) : -1;
	if (whole >= 0 || letters.some((l) => l !== letters[0])) return whole;
	return find(letters[0], at + 1);
}
