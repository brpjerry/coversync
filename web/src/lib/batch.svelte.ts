// Importing several Inbox albums in a row: each gets its own import dialog,
// and its import runs in the background while the next album is reviewed.

import { api, type Album, type ImportEdits, type ImportPlan, type ImportResult } from './api';

export type BatchStatus = 'waiting' | 'importing' | 'imported' | 'skipped' | 'failed';

/** The suggestions' quick choices: Select all, Empty tags only, None. */
export type TickPreset = 'all' | 'fill' | 'none';

/** Which suggestion rows a quick choice ticks. */
export const presetPick: Record<
	TickPreset,
	(row: { fill: boolean; followsArtist?: boolean }) => boolean
> = {
	all: () => true,
	fill: (row) => row.fill && !row.followsArtist,
	none: () => false
};

/** What an album's import dialog needs from the batch it's in. */
export interface BatchControls {
	batch: ImportBatch;
	item: BatchItem;
	/** `index`: the album's place in the batch. */
	onjump: (index: number) => void;
	onskip: () => void;
	onstop: () => void;
}

export class BatchItem {
	readonly album: Album;
	/** Its plan before any edits (the dialog makes its own as it's edited); null until it's made. */
	plan = $state<ImportPlan | null>(null);
	status = $state<BatchStatus>('waiting');
	/** Why its plan or its import failed. */
	error = $state<string | null>(null);
	/** Where it went in the Library, and its id there, once imported. */
	dest = $state<string | null>(null);
	libraryId = $state<string | null>(null);
	/** Its Smart suggestions lookup, fetched ahead of its dialog. */
	lookup = $state<'idle' | 'running' | 'done'>('idle');
	/** Shown once: its dialog is kept, hidden, while the batch lasts, with what was done in it. */
	opened = $state(false);
	/**
	 * What its dialog, once shown, says it still needs; null when it's ready. Until then
	 * the strip goes by its plan.
	 */
	needs = $state<string | null | undefined>(undefined);
	/** Its first plan, on its way. */
	pending: Promise<ImportPlan | null> | null = null;

	constructor(album: Album) {
		this.album = album;
	}

	/** Not imported, nor being imported. */
	get open() {
		return this.status !== 'importing' && this.status !== 'imported';
	}
}

export class ImportBatch {
	readonly items: BatchItem[];
	index = $state(0);
	/** The suggestions' quick choice last used, for the next album's. */
	preset = $state<TickPreset | undefined>();
	/** Stopped, or every album was imported or skipped: the summary shows. */
	ended = $state(false);
	/** Its summary was closed while imports still ran: a toast tells how they went. */
	dismissed = $state(false);
	/** Its progress toast, while imports run. */
	toast: number | null = null;
	/** The toast saying how its imports went is out. */
	announced = false;
	#fetching = false;

	constructor(albums: Album[]) {
		this.items = albums.map((a) => new BatchItem(a));
	}

	get current(): BatchItem {
		return this.items[this.index];
	}

	count(status: BatchStatus) {
		return this.items.filter((i) => i.status === status).length;
	}

	get waiting() {
		return this.count('waiting');
	}

	/** The next album waiting after the current one, then from the start; null when there's none. */
	nextWaiting(): number | null {
		const n = this.items.length;
		for (let k = 1; k <= n; k++) {
			const i = (this.index + k) % n;
			if (this.items[i].status === 'waiting') return i;
		}
		return null;
	}

	/** The current album is the only one still waiting: its import ends the batch. */
	get last() {
		return this.items.every((i) => i === this.current || i.status !== 'waiting');
	}

	/** Its plan before any edits. It's asked for once, whoever needs it first. */
	firstPlan(item: BatchItem): Promise<ImportPlan | null> {
		if (item.plan) return Promise.resolve(item.plan);
		// Asked again: its earlier failure no longer says how it stands. One
		// listed as failed keeps its reason until it's opened again.
		if (!item.pending && item.status === 'waiting') item.error = null;
		item.pending ??= api.importPlan(item.album.id, {}).then(
			(plan) => {
				if (item.status === 'waiting') item.error = null;
				return (item.plan = plan);
			},
			(e: Error) => {
				item.error = e.message;
				return null;
			}
		);
		return item.pending.finally(() => (item.pending = null));
	}

	/** Plans for every album, a few at a time, for the strip to say what each needs. */
	async loadPlans() {
		let next = 0;
		const work = async () => {
			while (next < this.items.length && !this.ended) {
				await this.firstPlan(this.items[next++]);
				// Lookups wait for an album's plan to say it uses them.
				void this.prefetch();
			}
		};
		await Promise.all(Array.from({ length: 4 }, work));
	}

	/**
	 * Fetch the albums' lookups ahead, one at a time and the current album's
	 * first. AcoustID and MusicBrainz limit how fast lookups go, all together, so
	 * more at a time would only slow the album being reviewed. The daemon keeps
	 * each result for its dialog.
	 */
	async prefetch(sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))) {
		if (this.#fetching) return;
		this.#fetching = true;
		for (let item = this.#nextLookup(); item; item = this.#nextLookup()) {
			item.lookup = 'running';
			try {
				let s = await api.identify(item.album.id);
				while (s.state === 'running' && !this.ended) {
					await sleep(500);
					s = await api.identifyStatus(item.album.id);
				}
			} catch {
				// Its dialog asks again, and says what went wrong.
			}
			item.lookup = 'done';
		}
		this.#fetching = false;
	}

	/**
	 * The next album to look up. One whose plan isn't back yet is waited for (its
	 * plan wakes the worker) rather than passed over; one whose plan failed, or
	 * says it doesn't use suggestions, is passed over.
	 */
	#nextLookup(): BatchItem | undefined {
		if (this.ended) return;
		const n = this.items.length;
		for (let k = 0; k < n; k++) {
			const item = this.items[(this.index + k) % n];
			// An album whose dialog is open looks itself up, its own way (another
			// release, say): a default lookup now would replace it.
			if (item.lookup !== 'idle' || item.status !== 'waiting' || item.opened) continue;
			if (!item.plan && !item.error) return;
			if (item.plan?.suggest) return item;
		}
	}

	/** Resolves once the daemon has imported it, or failed to (null). */
	async import(
		item: BatchItem,
		edits: ImportEdits,
		art?: string,
		musicbrainzArt?: string
	): Promise<ImportResult | null> {
		item.status = 'importing';
		item.error = null;
		try {
			const r = await api.importAlbum(item.album.id, edits, art, musicbrainzArt);
			item.dest = r.dest_dir;
			item.libraryId = r.album_id;
			item.status = 'imported';
			return r;
		} catch (e) {
			item.error = (e as Error).message;
			item.status = 'failed';
			return null;
		}
	}

	/** The current album stays in the Inbox. */
	skip() {
		if (this.current.status === 'waiting' || this.current.status === 'failed') {
			this.current.status = 'skipped';
		}
	}
}
