// What every setup store (Library, Inbox, Sync, Appearance) shares: the
// settings as saved and as edited, reading them again after saves made
// elsewhere, and saving them.

import { toast } from './toast.svelte';

/** Settings by name, some in groups of their own (album art, say). */
type Settings = Record<string, unknown>;

const isGroup = (v: unknown): v is Settings =>
	typeof v === 'object' && v !== null && !Array.isArray(v);
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** How many settings differ: those in a group one by one, a list as one. */
function differing(a: Settings, b: Settings): number {
	return Object.keys(a).reduce((n, key) => {
		const [x, y] = [a[key], b[key]];
		return n + (isGroup(x) && isGroup(y) ? differing(x, y) : Number(!same(x, y)));
	}, 0);
}

/** Move the settings of `draft` that `edited` still has as they `were` on to `next`. */
function follow(draft: Settings, edited: Settings, were: Settings, next: Settings) {
	for (const [key, value] of Object.entries(next)) {
		if (isGroup(value))
			follow(draft[key] as Settings, edited[key] as Settings, were[key] as Settings, value);
		else if (same(edited[key], were[key])) draft[key] = value;
	}
}

/** `R` is the daemon's answer, `S` the settings in it that can be edited. */
export abstract class SetupStore<R, S extends object> {
	/** As last saved on the daemon. */
	saved = $state() as S;
	/** Being edited. */
	draft = $state() as S;
	/** How many settings are edited. */
	changes = $derived(
		differing(this.clean(this.saved) as Settings, this.clean(this.draft) as Settings)
	);

	loaded = $state(false);
	failed = $state(false);
	saving = $state(false);

	/** `settings` stand in until the first load. */
	constructor(settings: S) {
		this.saved = settings;
		this.revert();
	}

	/** Ask the daemon for the setup. */
	protected abstract fetch(): Promise<R>;
	/** Save these settings, and say so. */
	protected abstract send(settings: S): Promise<R>;
	/** Keep what else an answer has, and return its settings. */
	protected abstract take(r: R): S;

	/** The settings as they are compared and sent (trimmed, say). */
	protected clean(settings: S): S {
		return settings;
	}

	/** Counts reads, to tell whether a newer one has started. */
	#reads = 0;

	/** Go back to what was last saved. */
	revert() {
		this.draft = $state.snapshot(this.saved) as S;
	}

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
			this.#land(r, this.clean(this.saved));
			this.loaded = true;
			this.failed = false;
		} catch {
			this.failed = !this.loaded;
		}
	}

	/** Save the edits, then read once, for what was saved elsewhere meanwhile. */
	async save() {
		const sent = this.clean($state.snapshot(this.draft) as S);
		this.saving = true;
		try {
			this.#land(await this.send(sent), sent);
		} catch (e) {
			toast((e as Error).message, 'error', 6000);
		} finally {
			this.saving = false;
		}
		await this.refresh();
	}

	/** Settings still as they `were` follow the answer; edited since, they stay. */
	#land(r: R, were: S) {
		const edited = this.clean(this.draft);
		this.saved = this.take(r);
		follow(
			this.draft as Settings,
			edited as Settings,
			were as Settings,
			$state.snapshot(this.saved) as Settings
		);
	}
}
