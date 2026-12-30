// The theme: how the UI looks. Each browser keeps its own, and app.html sets
// it before the first paint.

import { readPref, writePref } from './browse';

/** Each has a block in themes.css. */
export const THEMES = [
	{ id: 'default', name: 'Default', description: 'Dark or light, like your system.' },
	{ id: 'oled', name: 'OLED', description: 'True black, flat, with small corners.' }
];
const KEY = 'coversync.theme';

class Theme {
	#id = $state('default');

	constructor() {
		this.#show(readPref(KEY, 'default'));
		// Picked in another tab.
		addEventListener('storage', (e) => e.key === KEY && this.#show(e.newValue));
	}

	get id() {
		return this.#id;
	}

	set id(id) {
		writePref(KEY, id);
		this.#show(id);
	}

	/** One that's no longer there is the default. */
	#show(id: string | null) {
		this.#id = THEMES.find((t) => t.id === id)?.id ?? 'default';
		document.documentElement.dataset.theme = this.#id;
	}
}

export const theme = new Theme();
