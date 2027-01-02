// What several tests share.

import type { ImportTrack } from './api';

/** jsdom has no animations: each is over at once. */
export function stubAnimations() {
	Element.prototype.animate = () => {
		const animation = { cancel() {}, onfinish: null as (() => void) | null };
		queueMicrotask(() => animation.onfinish?.());
		return animation as unknown as Animation;
	};
}

/** A track of an import's plan with these tags. */
export const importTrack = (id: number, values: Record<string, string> = {}): ImportTrack => ({
	id,
	title: `Track ${id}`,
	file_name: `0${id}.flac`,
	values,
	missing: [],
	dest: null,
	autofilled: {},
	unreadable: [],
	to_flac: false
});
