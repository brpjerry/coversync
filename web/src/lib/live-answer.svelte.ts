// What the server says about something being typed.

import { session } from './session.svelte';

/** Create it as the component is set up. */
export class LiveAnswer<T> {
	/** The last answer, kept while the next is on its way and after an error. */
	value = $state.raw<T | null>(null);
	error = $state<string | null>(null);
	busy = $state(false);

	/**
	 * `question` runs in an effect: it reads what is typed, and returns how to
	 * ask about it, or nothing if there is nothing to ask. It's asked after a
	 * short pause, only the newest answer counts, and signing back in asks
	 * again (the answer while signed out was a 401).
	 */
	constructor(question: () => (() => Promise<T>) | undefined) {
		$effect(() => {
			void session.generation;
			const ask = question();
			this.error = null;
			this.busy = !!ask;
			if (!ask) return;
			let newest = true;
			const timer = setTimeout(async () => {
				try {
					const value = await ask();
					if (newest) this.value = value;
				} catch (e) {
					if (newest) this.error = (e as Error).message;
				}
				if (newest) this.busy = false;
			}, 300);
			return () => {
				newest = false;
				clearTimeout(timer);
			};
		});
	}
}
