// The page's uploads: what's dropped or picked goes to the uploads folder
// (upload-engine.svelte.ts), and the panel shows how far it is and the Inbox
// albums it became.

import { api, sendChunk, type Album, type UploadsInfo } from './api';
import { notify } from './notify';
import { Uploader, type Options, type Transport } from './upload-engine.svelte.ts';
import { fromEntries, fromFiles, type Picked } from './upload-files';

/** How often progress and rates are brought up to date while uploads go. */
const TICK_MS = 250;
/** Rates are averaged over about this long. */
const RATE_MS = 2000;

/** Problems with where uploads go, which Inbox setup fixes. */
export class UploadsUnavailable extends Error {}

/** The browser's way to the server: the API, with chunks by XMLHttpRequest for their progress. */
const transport: Transport = {
	start: (folder, files) => api.startUpload(folder, files),
	status: (id) => api.upload(id),
	put: sendChunk,
	finish: (id) => api.finishUpload(id),
	cancel: api.cancelUpload
};

/**
 * How much is in flight at once. Over HTTP/2 or 3, requests share one
 * connection: many small files go fastest with many requests at once (twice
 * as fast with 32 as with 8, measured in Chromium), and the server's 16 MiB
 * chunks with about 8 (more is slower). Over HTTP/1.1, browsers open six
 * connections to a server, across its tabs: the page's event stream holds
 * one, and its own requests need another.
 */
function limits(): Options {
	const [nav] = performance.getEntriesByType('navigation') as PerformanceNavigationTiming[];
	const protocol = nav?.nextHopProtocol ?? '';
	return protocol === 'h2' || protocol === 'h3'
		? { parallel: 32, budget: 128 * 2 ** 20 }
		: { parallel: 4 };
}

class Uploads extends Uploader {
	#ticker: ReturnType<typeof setInterval> | undefined;

	constructor() {
		super(transport, limits());
		this.changed = (u) => {
			if (u.active) this.#tick();
			else if (u.phase === 'done')
				notify('Uploaded to Inbox', u.folder || 'Upload', `upload-${u.id}`);
		};
		// Leaving the page stops its uploads: ask first.
		addEventListener('beforeunload', (e) => {
			if (this.busy) e.preventDefault();
		});
		addEventListener('online', () => this.retryAll());
	}

	/**
	 * Upload what was dropped: the drop's entries, from
	 * `DataTransferItem.webkitGetAsEntry()` while the drop was handled. Folders
	 * keep their structure. Returns the folders that had nothing to upload.
	 * Throws `UploadsUnavailable` when uploads can't go anywhere.
	 */
	async drop(entries: FileSystemEntry[]): Promise<Picked[]> {
		const info = await this.#ready();
		return this.#send(await fromEntries(entries, new Set(info.extensions)), info);
	}

	/** Upload files from a file picker (one with `webkitdirectory` gives a folder); as `drop`. */
	async pick(files: Iterable<File>): Promise<Picked[]> {
		const info = await this.#ready();
		return this.#send(fromFiles(files, new Set(info.extensions)), info);
	}

	/** The Inbox's albums were loaded: find those that finished uploads became among them. */
	async albumsLoaded(inbox: Album[]) {
		const shown = new Set(inbox.map((a) => a.id));
		await Promise.all(
			this.items.map(async (u) => {
				if (!u.result) return;
				const found = await api.uploadAlbums(u.result.path).then(
					(r) => r.albums,
					// What was found before, then.
					() => u.albums
				);
				u.albums = found.filter((id) => shown.has(id));
			})
		);
	}

	/** A scan ended: uploads done before it have been scanned. */
	scanFinished() {
		for (const u of this.items) if (u.phase === 'done') u.scanned = true;
	}

	/** Bring progress and rates up to date every tick while something is under way. */
	#tick() {
		if (this.#ticker) return;
		let last = performance.now();
		this.#ticker = setInterval(() => {
			const now = performance.now();
			const dt = now - last;
			last = now;
			for (const u of this.items) {
				const received = u.received;
				const instant = (Math.max(0, received - u.sent) * 1000) / dt;
				u.sent = received;
				if (u.phase !== 'sending' && u.phase !== 'retrying') u.rate = 0;
				// An average that forgets over about RATE_MS, from the first measure.
				else if (u.rate) u.rate += (instant - u.rate) * (1 - Math.exp(-dt / RATE_MS));
				else u.rate = instant;
			}
			if (!this.busy) {
				clearInterval(this.#ticker);
				this.#ticker = undefined;
			}
		}, TICK_MS);
	}

	/** What uploads take, checking that they have somewhere to go. */
	async #ready(): Promise<UploadsInfo> {
		const info = await api.uploads();
		const folder = info.folder;
		if (!folder)
			throw new UploadsUnavailable('Choose an Inbox folder in Inbox setup before uploading.');
		if (folder.exists ? !(folder.dir && folder.writable) : !folder.creatable)
			throw new UploadsUnavailable(
				`coversyncd can't write to the uploads folder (${folder.path}). Choose a writable folder in Inbox setup.`
			);
		return info;
	}

	/** Start uploading each of `picked` that has files; returns those that have none. */
	#send(picked: Picked[], info: UploadsInfo): Picked[] {
		for (const p of picked) if (p.files.length) this.add(p, info.chunk_size);
		return picked.filter((p) => !p.files.length);
	}
}

export const uploads = new Uploads();
