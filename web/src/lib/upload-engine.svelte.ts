// Sends uploads: files go to the server in chunks, through the upload API
// (see README.md, Uploading albums). All uploads share one pool of chunks in
// flight, and the next upload starts while the last chunks of the one before
// are on their way, so the link stays full. The pool is bounded twice, by
// requests and by bytes: many small files go fastest with many requests at
// once, large chunks with a few.

import type { FinishedUpload, ServerUpload } from './api';
import type { Picked } from './upload-files';

type Phase =
	/** Waiting for the uploads ahead of it. */
	| 'queued'
	| 'starting'
	| 'sending'
	/** The connection dropped, or coversyncd is away: trying again at `retryAt`. */
	| 'retrying'
	/** All sent: the server moves it into the uploads folder. */
	| 'finishing'
	| 'done'
	| 'failed'
	| 'cancelled';

/** How the engine reaches the server. Errors carry the HTTP `status`, 0 when no answer came. */
export interface Transport {
	start(folder: string, files: { path: string; size: number }[]): Promise<ServerUpload>;
	status(id: string): Promise<ServerUpload>;
	put(
		id: string,
		index: number,
		offset: number,
		body: Blob,
		progress: (sent: number) => void,
		signal: AbortSignal
	): Promise<void>;
	finish(id: string): Promise<FinishedUpload>;
	cancel(id: string): Promise<void>;
}

export interface Options {
	/** Chunks in flight at once, across all uploads. */
	parallel: number;
	/** Bytes in flight at once, beyond the first chunk. */
	budget?: number;
	/** Waits before each try after a failure in a row, in ms; the last one repeats. */
	delays?: number[];
}

interface Chunk {
	index: number;
	offset: number;
	length: number;
}

interface Flight {
	/** Bytes of the chunk handed to the network so far. */
	sent: number;
	stop: AbortController;
}

/** Retried failures that aren't the connection's: after this many in a row, the upload fails. */
const SERVER_FAILURES = 3;
const DELAYS = [1000, 2000, 4000, 8000, 15000];

const statusOf = (e: unknown) =>
	typeof (e as { status?: unknown })?.status === 'number' ? (e as { status: number }).status : 0;

/**
 * Whether trying again may help: no answer at all, a proxy that couldn't
 * reach coversyncd, the session ended (it waits for signing back in), or an
 * error on the server.
 */
function transient(status: number) {
	return status === 0 || status === 401 || status === 408 || status === 429 || status >= 500;
}
/** Failures a connection or a restart explains, tried again for as long as the page is open. */
const unlimited = (status: number) => status === 401 || lost(status);
/** No answer from coversyncd: the connection dropped, or it's restarting. */
const lost = (status: number) => status === 0 || status === 502 || status === 503 || status === 504;

/** One upload, as the panel shows it and the uploader sends it. */
export class Upload {
	phase = $state<Phase>('queued');
	/** Why it failed, or the last failure while it retries. */
	error = $state<string | null>(null);
	/** When it tries again (ms since the epoch), while retrying. */
	retryAt = $state<number | null>(null);
	result = $state<FinishedUpload | null>(null);
	/** `received` and its rate in bytes a second, brought up to date a few times a second. */
	sent = $state(0);
	rate = $state(0);
	/** The Inbox albums found in it, once scanned. */
	albums = $state<string[]>([]);
	/** The Inbox has been scanned since it was done. */
	scanned = $state(false);

	readonly size: number;
	/** The server's id for it, once started. */
	id: string | null = null;
	/** Bytes the server has said it has, or acknowledged since. */
	confirmed = 0;
	pending: Chunk[] = [];
	inflight = new Map<Chunk, Flight>();
	/** Failures in a row, for the waits between tries. */
	failures = 0;
	/** What failed, to try again: starting, sending (after asking how far it got) or finishing. */
	step = $state<'start' | 'resume' | 'finish'>('start');
	/**
	 * The most it has been shown to have sent, so the progress shown doesn't
	 * go back when bytes on their way are lost to a dropped connection.
	 */
	held = 0;
	/** Asking the server how far it got, to carry on. */
	asking = false;
	/** The connection was lost since the server last said how far it got. */
	lost = false;
	timer: ReturnType<typeof setTimeout> | undefined;

	constructor(
		readonly picked: Picked,
		/** Bytes per chunk. */
		readonly chunk: number
	) {
		this.size = picked.files.reduce((total, f) => total + f.file.size, 0);
	}

	/** The folder it goes into, '' for loose files; once done, the one it went into. */
	get folder() {
		return this.result?.folder ?? this.picked.folder;
	}

	/** Bytes sent: those the server has, and those of chunks on their way. */
	get received(): number {
		if (this.phase === 'done') return this.size;
		if (this.phase === 'retrying') return this.held;
		let n = this.confirmed;
		for (const f of this.inflight.values()) n += f.sent;
		return Math.max(this.held, Math.min(n, this.size));
	}

	/**
	 * Whether Cancel can stop it: not once it's finishing, nor while a finish
	 * whose answer was lost is asked again, as it may have gone through.
	 */
	get cancellable() {
		return (
			this.active &&
			this.phase !== 'finishing' &&
			!(this.phase === 'retrying' && this.step === 'finish')
		);
	}

	get active() {
		return (
			this.phase === 'queued' ||
			this.phase === 'starting' ||
			this.phase === 'sending' ||
			this.phase === 'retrying' ||
			this.phase === 'finishing'
		);
	}
}

export class Uploader {
	/** Uploads waiting, under way and over, until they're dismissed. */
	items = $state<Upload[]>([]);
	/** Something is still under way. */
	busy = $derived(this.items.some((u) => u.active));
	/** Called when an upload moved to another phase, or got further. */
	changed: (upload: Upload) => void = () => {};
	/** Chunks in flight. */
	#busy = 0;
	/** Their bytes. */
	#load = 0;

	constructor(
		private transport: Transport,
		private options: Options
	) {}

	/** Queue an upload of `picked`, sent in chunks of `chunk` bytes. */
	add(picked: Picked, chunk: number): Upload {
		const upload = new Upload(picked, chunk);
		this.items.push(upload);
		this.changed(upload);
		this.#pump();
		return upload;
	}

	/** Stop an upload, and remove what the server has of it. Finishing can't be stopped. */
	cancel(u: Upload) {
		if (!u.cancellable) return;
		const id = u.id;
		// Being started: the start's answer is dropped when it comes.
		this.#halt(u, 'cancelled');
		if (id) this.#drop(id);
		this.changed(u);
		this.#pump();
	}

	/** Try a failed or cancelled upload again, from the start; or one waiting to retry, now. */
	retry(u: Upload) {
		if (u.phase === 'retrying') return void this.#again(u);
		if (u.phase === 'failed' || u.phase === 'cancelled') this.#startOver(u);
	}

	/** The connection is back: every upload waiting to retry tries now. */
	retryAll() {
		for (const u of this.items) if (u.phase === 'retrying') this.#again(u);
	}

	/** Take an upload that's over off the list. */
	dismiss(u: Upload) {
		this.items = this.items.filter((x) => x !== u);
	}

	/** Take every upload that's over off the list. */
	clear() {
		this.items = this.items.filter((u) => u.active);
	}

	/** Queue it again, from the start. */
	#startOver(u: Upload) {
		this.#halt(u, 'queued');
		u.id = null;
		u.error = null;
		u.confirmed = u.sent = u.rate = 0;
		u.failures = 0;
		u.lost = false;
		this.changed(u);
		this.#pump();
	}

	/**
	 * Hand out chunks while there's room, and start the next upload once
	 * none are left to hand out.
	 */
	#pump() {
		while (this.#busy < this.options.parallel) {
			const u = this.items.find((x) => x.phase === 'sending' && x.pending.length);
			if (!u) break;
			if (this.#busy && this.#load + u.pending[0].length > (this.options.budget ?? Infinity)) break;
			void this.#send(u, u.pending.shift()!);
		}
		// One at a time, and not while one waits to retry: coversyncd is away.
		const waiting = (x: Upload) =>
			x.phase === 'starting' ||
			(x.phase === 'sending' && x.pending.length) ||
			x.phase === 'retrying';
		if (this.items.some(waiting)) return;
		const next = this.items.find((x) => x.phase === 'queued');
		if (next) void this.#start(next);
	}

	async #start(u: Upload) {
		u.phase = 'starting';
		this.changed(u);
		const files = u.picked.files.map((f) => ({ path: f.path, size: f.file.size }));
		try {
			const started = await this.transport.start(u.picked.folder, files);
			if (u.phase !== 'starting') {
				// Cancelled meanwhile.
				this.#drop(started.id);
				return;
			}
			u.id = started.id;
			this.#plan(u, started);
			u.phase = 'sending';
		} catch (e) {
			if (u.phase === 'starting') this.#trouble(u, 'start', e);
		} finally {
			this.changed(u);
			this.#settle(u);
			this.#pump();
		}
	}

	/** The chunks the server lacks, from each file's ranges. */
	#plan(u: Upload, server: ServerUpload) {
		const chunk = u.chunk;
		u.pending = [];
		u.confirmed = 0;
		for (const f of server.files) {
			let at = 0;
			const gaps: [number, number][] = [];
			for (const [start, end] of f.ranges) {
				if (start > at) gaps.push([at, start]);
				at = Math.max(at, end);
				u.confirmed += end - start;
			}
			if (at < f.size) gaps.push([at, f.size]);
			for (const [start, end] of gaps)
				for (let offset = start; offset < end; offset += chunk)
					u.pending.push({ index: f.index, offset, length: Math.min(chunk, end - offset) });
		}
	}

	async #send(u: Upload, chunk: Chunk) {
		this.#busy++;
		this.#load += chunk.length;
		const flight: Flight = { sent: 0, stop: new AbortController() };
		u.inflight.set(chunk, flight);
		const file = u.picked.files[chunk.index].file;
		const body = file.slice(chunk.offset, chunk.offset + chunk.length);
		try {
			await this.transport.put(
				u.id!,
				chunk.index,
				chunk.offset,
				body,
				(sent) => {
					flight.sent = Math.min(sent, chunk.length);
					this.changed(u);
				},
				flight.stop.signal
			);
			if (u.inflight.get(chunk) === flight) {
				u.inflight.delete(chunk);
				u.confirmed += chunk.length;
				u.failures = 0;
				this.changed(u);
			}
		} catch (e) {
			// Stopped on purpose (cancelled, or another chunk's failure): nothing to say.
			if (u.inflight.get(chunk) === flight) {
				u.held = u.received;
				u.inflight.delete(chunk);
				await this.#troubleSending(u, chunk, e);
			}
		} finally {
			this.#busy--;
			this.#load -= chunk.length;
		}
		this.#settle(u);
		this.#pump();
	}

	/**
	 * A chunk failed. The whole upload retries, asking the server how far it
	 * got, unless the browser can't read the file any more (moved, changed, on
	 * a disk that went): trying again won't help that.
	 */
	async #troubleSending(u: Upload, chunk: Chunk, e: unknown) {
		this.#trouble(u, 'resume', e);
		if (u.phase !== 'retrying') return;
		const file = u.picked.files[chunk.index];
		const readable = await file.file
			.slice(chunk.offset, chunk.offset + 1)
			.arrayBuffer()
			.then((b) => b.byteLength === 1)
			.catch(() => false);
		if (!readable && u.phase === 'retrying')
			this.#fail(u, `Couldn't read “${file.path}” anymore. It may have been moved or modified.`);
	}

	/** Something failed while doing `step`: try again later if that may help, else fail. */
	#trouble(u: Upload, step: Upload['step'], e: unknown) {
		const status = statusOf(e);
		if (status === 404 && u.id) {
			// It may have finished before coversyncd restarted: sent again, it
			// would be in the Inbox twice.
			if (step === 'finish')
				return this.#fail(
					u,
					'coversyncd restarted while finishing this upload. Check the Inbox for the album before trying again.'
				);
			// coversyncd restarted while it was away, and knows no uploads from before.
			if (u.lost) return this.#startOver(u);
			return this.#fail(
				u,
				'Upload no longer exists on coversyncd (canceled elsewhere, uploads folder changed, expired, or coversyncd restarted).'
			);
		}
		if (!transient(status)) return this.#fail(u, (e as Error).message);
		if (lost(status) && u.id) u.lost = true;
		if (u.phase !== 'retrying') u.held = u.received;
		u.failures++;
		if (!unlimited(status) && u.failures > SERVER_FAILURES)
			return this.#fail(u, (e as Error).message);
		this.#halt(u, 'retrying');
		u.step = step;
		u.error = (e as Error).message;
		const delays = this.options.delays ?? DELAYS;
		const wait = delays[Math.min(u.failures, delays.length) - 1];
		u.retryAt = Date.now() + wait;
		u.timer = setTimeout(() => this.#again(u), wait);
		this.changed(u);
	}

	/** Try again what failed. */
	async #again(u: Upload) {
		if (u.phase !== 'retrying' || u.asking) return;
		clearTimeout(u.timer);
		u.retryAt = null;
		this.changed(u);
		if (u.step === 'start') return this.#start(u);
		if (u.step === 'finish') return this.#finish(u);
		u.asking = true;
		let server: ServerUpload;
		try {
			server = await this.transport.status(u.id!);
		} catch (e) {
			u.asking = false;
			if (u.phase === 'retrying') this.#trouble(u, 'resume', e);
			return;
		}
		u.asking = false;
		if (u.phase !== 'retrying') return;
		u.lost = false;
		this.#plan(u, server);
		u.phase = 'sending';
		u.error = null;
		this.changed(u);
		this.#settle(u);
		this.#pump();
	}

	/** All sent: finish it. */
	#settle(u: Upload) {
		if (u.phase === 'sending' && !u.pending.length && !u.inflight.size) void this.#finish(u);
	}

	async #finish(u: Upload) {
		u.phase = 'finishing';
		u.error = null;
		this.changed(u);
		try {
			u.result = await this.transport.finish(u.id!);
			u.phase = 'done';
			u.failures = 0;
		} catch (e) {
			this.#trouble(u, 'finish', e);
		}
		this.changed(u);
		// Uploads queued while it retried go on.
		this.#pump();
	}

	/** Fail, and remove what the server has of it: trying again starts over. */
	#fail(u: Upload, error: string) {
		const id = u.id;
		this.#halt(u, 'failed');
		u.error = error;
		u.id = null;
		if (id) this.#drop(id);
		this.changed(u);
		this.#pump();
	}

	/** Move to `phase`, stopping the chunks in flight and any wait. */
	#halt(u: Upload, phase: Phase) {
		u.phase = phase;
		clearTimeout(u.timer);
		u.retryAt = null;
		u.pending = [];
		for (const f of u.inflight.values()) f.stop.abort();
		u.inflight.clear();
		if (phase !== 'retrying') u.held = 0;
	}

	/** Cancel upload `id` on the server. If that fails, the server removes it after a day without data. */
	#drop(id: string) {
		this.transport.cancel(id).catch(() => {});
	}
}
