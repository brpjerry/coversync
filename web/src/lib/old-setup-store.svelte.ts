// What every setup store (Library, Inbox, Sync, Appearance) shares: loading
// the setup, reading it again after saves made elsewhere, and saving it.

import { toast } from './toast.svelte';

export abstract class OldSetupStore<R> {
	loaded = $state(false);
	failed = $state(false);
	saving = $state(false);

	/** How many unsaved changes there are. */
	abstract readonly changes: number;
	/** Go back to what was last saved. */
	abstract revert(): void;
	abstract save(): Promise<void>;

	/** Ask the daemon for the setup. */
	protected abstract fetch(): Promise<R>;
	/** Take an answer: the first one whole; later ones keeping unsaved edits. */
	protected abstract take(r: R, first: boolean): void;

	/** Counts reads, to tell whether a newer one has started. */
	#reads = 0;

	/** Read the setup, unless it has loaded. */
	async load() {
		if (!this.loaded) await this.refresh();
	}

	/** Read the setup as saved, keeping unsaved edits. */
	async refresh() {
		const read = ++this.#reads;
		try {
			const r = await this.fetch();
			// It may be from before a save: the newer read, or the one after the save, has it right.
			if (this.loaded && (read !== this.#reads || this.saving)) return;
			this.take(r, !this.loaded);
			this.loaded = true;
			this.failed = false;
		} catch {
			this.failed = !this.loaded;
		}
	}

	/** Send a save, then read once, for what was saved elsewhere meanwhile. */
	protected async write(send: () => Promise<void>) {
		this.saving = true;
		try {
			await send();
		} catch (e) {
			toast((e as Error).message, 'error', 6000);
		} finally {
			this.saving = false;
		}
		await this.refresh();
	}
}
