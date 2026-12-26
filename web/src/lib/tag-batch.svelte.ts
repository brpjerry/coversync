// Editing several Library albums' tags at once (Edit tags… and Collection ▾
// in the Library's selection bar): a few album-wide tags set on every track
// of each album, saved one album after another as the album editor saves.

import { api, ApiError, TagConflict, type Album, type AlbumTags } from './api';

/** The built-in tags the batch sets: Collection, Album artist and Genre. */
export const BATCH_KINDS = ['collection', 'album_artist', 'genre'] as const;
export type BatchKind = (typeof BATCH_KINDS)[number];
/** The value to give each kind set; a kind left out keeps each album's own. '' clears (None). */
export type BatchSet = Partial<Record<string, string>>;

/** The value every track of the album has for `kind` ('' for none), or null when they differ. */
export function albumValue(tags: AlbumTags, kind: string): string | null {
	const seen = new Set(tags.tracks.map((t) => t.values[kind] ?? ''));
	return seen.size <= 1 ? ([...seen][0] ?? '') : null;
}

/**
 * How many albums have each value of `kind`, most first. `value` null counts
 * albums whose tracks differ, listed last.
 */
export function tally(all: AlbumTags[], kind: string): { value: string | null; albums: number }[] {
	const counts = new Map<string | null, number>();
	for (const tags of all) {
		const value = albumValue(tags, kind);
		counts.set(value, (counts.get(value) ?? 0) + 1);
	}
	return [...counts]
		.map(([value, albums]) => ({ value, albums }))
		.sort((a, b) => +(a.value === null) - +(b.value === null) || b.albums - a.albums);
}

/**
 * An album's tags as a batch keeps them: the version, each track's id and
 * path, and the batch's tags (not its lyrics, say, for thousands of tracks).
 */
export function slim(tags: AlbumTags, kinds: readonly string[] = BATCH_KINDS): AlbumTags {
	return {
		version: tags.version,
		tracks: tags.tracks.map(({ id, rel_path, values }) => ({
			id,
			rel_path,
			values: Object.fromEntries(kinds.map((k) => [k, values[k] ?? ''])),
			other: []
		}))
	};
}

/** What saving `set` writes to the album: by track id, each kind the track doesn't have that value of yet. */
export function batchEdits(tags: AlbumTags, set: BatchSet): Record<number, Record<string, string>> {
	const out: Record<number, Record<string, string>> = {};
	for (const t of tags.tracks)
		for (const [kind, value] of Object.entries(set))
			if (value !== undefined && (t.values[kind] ?? '') !== value) (out[t.id] ??= {})[kind] = value;
	return out;
}

export type SaveStatus = 'waiting' | 'saving' | 'saved' | 'unchanged' | 'failed';

/** An album to save. */
export interface SaveJob {
	album: Album;
	set: BatchSet;
	/** Its tags as shown when the values were picked: a save refuses an album changed since. Read just before its save if none. */
	tags?: AlbumTags | null;
}

export interface SaveItem {
	album: Album;
	set: BatchSet;
	tags: AlbumTags | null;
	status: SaveStatus;
	/** Why it failed, or what went wrong with a save (files not moved). */
	problem: string | null;
	/** Files the save moved to fit the folder structure. */
	moved: number;
	/** The save, to undo it. */
	save: number | null;
}

/**
 * Albums saved one after another. A batch added while others save joins
 * their run; `finished` hears the run's albums once all are done.
 */
export class TagSaves {
	items = $state<SaveItem[]>([]);
	/** Albums of the run done with, in order: the next one waiting is `items[done]`. */
	done = $state(0);
	#run: Promise<void> | null = null;

	constructor(
		private hooks: {
			/** Albums were added, or one started saving. */
			progress?: (saves: TagSaves) => void;
			finished?: (items: SaveItem[]) => void;
		} = {}
	) {}

	/** Albums are waiting or saving. */
	get running(): boolean {
		return this.done < this.items.length;
	}

	/** Whether the album with this id is waiting its turn or being saved. */
	status(id: string): 'waiting' | 'saving' | null {
		for (let i = this.done; i < this.items.length; i++)
			if (this.items[i].album.id === id) return i === this.done ? 'saving' : 'waiting';
		return null;
	}

	/** Save these albums after any already waiting. Resolves when the run is done. */
	add(jobs: SaveJob[]): Promise<void> {
		for (const { album, set, tags } of jobs)
			this.items.push({
				album,
				set,
				tags: tags ?? null,
				status: 'waiting',
				problem: null,
				moved: 0,
				save: null
			});
		this.hooks.progress?.(this);
		return (this.#run ??= this.#saveAll().finally(() => (this.#run = null)));
	}

	async #saveAll() {
		// Albums added meanwhile are at the end: they're saved in turn.
		while (this.running) {
			const item = this.items[this.done];
			item.status = 'saving';
			this.hooks.progress?.(this);
			await save(item);
			// Done with: the report keeps the album and what went wrong, not its tracks.
			item.tags = null;
			this.done++;
		}
		const all = this.items;
		this.items = [];
		this.done = 0;
		this.hooks.finished?.(all);
	}
}

const GONE = 'Album is no longer in the Library (it may have been moved or removed).';

async function save(item: SaveItem) {
	try {
		const tags = item.tags ?? (await api.albumTags(item.album.id));
		const kinds = batchEdits(tags, item.set);
		if (!Object.keys(kinds).length) {
			// As read when the values were picked: it may have changed since.
			if (item.tags) {
				const now = await api.album(item.album.id);
				if (now.version !== tags.version) throw new TagConflict('', now);
			}
			item.status = 'unchanged';
			return;
		}
		const result = await api
			.writeTags(item.album.id, {
				kinds,
				version: tags.version,
				base_tracks: tags.tracks.map(({ id, rel_path }) => ({ id, rel_path }))
			})
			.catch((e: ApiError) => {
				if (e.answered) throw e;
				// A save the daemon had begun goes on all the same.
				throw new Error("Couldn't confirm save. Check the album before trying again.");
			});
		item.status = 'saved';
		item.moved = result.files_moved;
		item.save = result.save_id ?? null;
		item.problem = result.warning ?? null;
	} catch (e) {
		item.status = 'failed';
		if (e instanceof TagConflict) {
			// The album as it is now, under its new id if it has one, to select again.
			if (e.album) item.album = e.album;
			item.problem = e.album ? 'Album changed elsewhere after tags were read; not saved.' : GONE;
		} else item.problem = e instanceof ApiError && e.status === 404 ? GONE : (e as Error).message;
	}
}
