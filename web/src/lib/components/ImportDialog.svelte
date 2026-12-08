<script lang="ts">
	import { untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { fade, fly } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import X from '@lucide/svelte/icons/x';
	import FolderInput from '@lucide/svelte/icons/folder-input';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Copy from '@lucide/svelte/icons/copy';
	import Move from '@lucide/svelte/icons/move';
	import ListOrdered from '@lucide/svelte/icons/list-ordered';
	import ArrowDownToLine from '@lucide/svelte/icons/arrow-down-to-line';
	import Disc3 from '@lucide/svelte/icons/disc-3';
	import WandSparkles from '@lucide/svelte/icons/wand-sparkles';
	import ImageIcon from '@lucide/svelte/icons/image';
	import Split from '@lucide/svelte/icons/split';
	import Replace from '@lucide/svelte/icons/replace';
	import AudioWaveform from '@lucide/svelte/icons/audio-waveform';
	import ImagePlus from '@lucide/svelte/icons/image-plus';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		api,
		ApiError,
		coverUrl,
		fullCoverUrl,
		musicbrainzArtUrl,
		type Album,
		type CustomTag,
		type ImportEdits,
		type ImportPlan
	} from '#lib/api.ts';
	import { accent, shade } from '#lib/color.ts';
	import { readPref, writePref } from '#lib/browse.ts';
	import { session } from '#lib/session.svelte.ts';
	import type { BatchControls } from '#lib/batch.svelte.ts';
	import AutocompleteInput from './AutocompleteInput.svelte';
	import SuggestPanel, { type ChosenArt } from './SuggestPanel.svelte';
	import BatchStrip from './BatchStrip.svelte';

	interface Props {
		album: Album;
		plan: ImportPlan;
		/** Edits made before the dialog opened (e.g. in the album's tag editor). */
		baseEdits?: ImportEdits;
		label: (id: string) => string;
		/** Kinds asked for once per album rather than per track. */
		albumKinds: string[];
		/** Library setup's collections, which the album can go in. */
		collections: string[];
		/** Custom tags configured in Library setup, always shown and editable here. */
		customTags?: CustomTag[];
		/** Distinct values currently used in the Library for each custom tag. */
		customTagValues?: Record<string, string[]>;
		notEditable: string[];
		/** Core tag kinds, shown up front among suggestions. */
		coreKinds: string[];
		/** Every tag kind, in catalog order. */
		kindOrder: string[];
		onclose: () => void;
		/**
		 * Runs the import (with album art chosen here, base64, how many
		 * suggested values were accepted, and the release whose MusicBrainz
		 * cover to use); resolves to an error or null.
		 */
		onimport: (
			edits: ImportEdits,
			art?: string,
			suggested?: number,
			musicbrainzArt?: string
		) => Promise<string | null>;
		/** One of several albums imported in a row: their strip, Skip and Stop, and picks carried over. */
		batch?: BatchControls;
		/** Kept, out of sight, while another album of the batch is shown. */
		hidden?: boolean;
	}
	let {
		album,
		plan,
		baseEdits = {},
		label,
		albumKinds,
		collections,
		customTags = [],
		customTagValues = {},
		notEditable,
		coreKinds,
		kindOrder,
		onclose,
		onimport,
		batch,
		hidden = false
	}: Props = $props();
	/** Imported, or being imported: what it was is shown instead of the form. */
	let done = $derived(!!batch && !batch.item.open);
	/** Each dialog of a batch stays, so its heading's id is its own. */
	const uid = $props.id();
	/** The suggestions' quick choice used on the album before, as it was when this one opened. */
	let preset = $state(untrack(() => batch?.batch.preset));
	/** A batch's later albums replace the one before at once rather than fading in over the grid. */
	const motion = untrack(() =>
		batch?.batch.items.some((i) => i.opened && i !== batch.item) ? 0 : 1
	);

	// Start from the opening plan's failing/disagreeing kinds, and add any
	// new ones a later plan finds (e.g. switching collection into a branch
	// that needs another tag). Fields stay once shown so typing never makes
	// an input vanish under the cursor.
	const initial = untrack(() => $state.snapshot(plan)) as ImportPlan;
	const tracks = initial.tracks;
	let failing = $state([...initial.failing]);
	/** Album-wide tags the tracks differ in, which the folder structure needs alike. */
	let disagree = $state(initial.disagree.filter((k) => !initial.failing.includes(k)));
	let albumCustomIds = $derived(customTags.filter((c) => c.scope === 'album').map((c) => c.id));
	let trackCustomIds = $derived(customTags.filter((c) => c.scope === 'track').map((c) => c.id));
	let customIdSet = $derived(new Set(customTags.map((c) => c.id)));
	/** Required/disagreeing album tags (excluding collection, which has its own select). */
	let requiredAlbumCols = $derived(
		[...failing.filter((k) => albumKinds.includes(k)), ...disagree].filter(
			(k) => k !== 'collection'
		)
	);
	/** The collection has a field of its own; album-scoped custom tags are always editable here. */
	let albumCols = $derived([
		...requiredAlbumCols,
		...albumCustomIds.filter((id) => !requiredAlbumCols.includes(id))
	]);
	let trackCols = $derived([
		...failing.filter((k) => !albumKinds.includes(k)),
		...trackCustomIds.filter((id) => !failing.includes(id))
	]);
	/** The date added an album keeps (Preserve modification date), as a date. */
	const addedDate = (seconds: number) =>
		new Date(seconds * 1000).toLocaleDateString(undefined, { dateStyle: 'medium' });
	const originalById = new Map(tracks.map((t) => [t.id, t]));
	const original = (id: number, k: string) => originalById.get(id)?.values[k] ?? '';

	/** The value most tracks already agree on, used to pre-fill album fields or show examples. */
	function consensus(k: string, list = tracks) {
		const counts = new Map<string, number>();
		for (const t of list) {
			const v = t.values[k];
			if (v) counts.set(v, (counts.get(v) ?? 0) + 1);
		}
		return [...counts].sort((a, b) => b[1] - a[1])[0]?.[0] ?? '';
	}
	const startRequiredCols = untrack(() => requiredAlbumCols);
	const startCols = untrack(() => albumCols);
	const startTrackCols = untrack(() => trackCols);
	const allTracksEqual = (k: string) => {
		const first = tracks[0]?.values[k] ?? '';
		return tracks.every((t) => (t.values[k] ?? '') === first);
	};
	const customMixed = (k: string) => !allTracksEqual(k);
	/** The album's collection: the one its tracks have, offered even if Library setup has no such one; None if they have none. */
	const hadCollection = consensus('collection');
	/** The collection last picked, in this browser: the next dialog's. */
	const COLLECTION_KEY = 'coversync.collection';
	/** An album without one starts on the one picked last, if Library setup still has it. */
	const last = readPref(COLLECTION_KEY, (v): v is string => typeof v === 'string', '');
	const carried = untrack(() => (!hadCollection && collections.includes(last) && last) || '');
	/** Only prefill opening fields when every track already matches the opening collection choice. */
	const prefillStart = untrack(() =>
		tracks.every((t) => (t.values.collection ?? '') === (hadCollection || carried))
	);
	const prefilled = new SvelteSet(
		startRequiredCols.filter(
			(k) => prefillStart && !(k === 'track_total' && initial.disagree.includes(k)) && consensus(k)
		)
	);
	const savedPrefills = new Set<string>();
	let albumValues = $state<Record<string, string>>(
		Object.fromEntries(
			startCols.map((k) => [
				k,
				startRequiredCols.includes(k)
					? prefilled.has(k)
						? consensus(k)
						: ''
					: allTracksEqual(k)
						? (tracks[0]?.values[k] ?? '')
						: ''
			])
		)
	);
	/** Library setup's, and any the tracks have. */
	let collectionChoices = $derived([
		...new Set([...collections, ...tracks.map((t) => t.values.collection ?? '')].filter(Boolean))
	]);
	let picked = $state(hadCollection || carried);
	/** None if Library setup drops the one picked while the dialog is open. */
	let collection = $derived(collectionChoices.includes(picked) ? picked : '');
	/** A collection picked here is the next dialog's as soon as it's picked. */
	function pickCollection(value: string) {
		if (value !== picked) {
			for (const k of savedPrefills) startAlbum[k] = '';
			for (const k of [...prefilled]) {
				if ((albumValues[k] ?? '') === (startAlbum[k] ?? '')) {
					albumValues[k] = '';
					startAlbum[k] = '';
					prefilled.delete(k);
				}
			}
		}
		picked = value;
		writePref(COLLECTION_KEY, value);
	}
	let trackValues = $state<Record<number, Record<string, string>>>(
		Object.fromEntries(
			tracks.map((t) => [
				t.id,
				Object.fromEntries(startTrackCols.map((k) => [k, t.values[k] ?? '']))
			])
		)
	);

	// What the fields held when the dialog opened (a field added since, its prefill).
	const startAlbum: Record<string, string> = untrack(() => ({ ...albumValues }));
	const startTrack: Record<number, Record<string, string>> = untrack(() =>
		$state.snapshot(trackValues)
	);
	/** A field still holds what the dialog put in it: nothing has been typed there. */
	const pristine = (id: number | null, k: string) =>
		id === null
			? (albumValues[k] ?? '') === (startAlbum[k] ?? consensus(k))
			: (trackValues[id]?.[k] ?? '') === (startTrack[id]?.[k] ?? original(id, k));

	/** Suggestions accepted for tags without a field here, and accepted values in all. */
	let accepted = $state<ImportEdits>({});
	let suggested = $state(0);

	function effective(id: number, k: string) {
		return albumCols.includes(k)
			? (albumValues[k] ?? '').trim() || accepted[id]?.[k] || original(id, k)
			: (trackValues[id]?.[k] ?? '').trim();
	}
	/** Suggestions fill in the fields above as if typed. */
	const getField = (id: number | null, k: string) =>
		id === null ? (albumValues[k] ?? '') : (trackValues[id]?.[k] ?? '');
	function setField(id: number | null, k: string, v: string, action?: 'save' | 'restore') {
		if (id === null) {
			if (action === 'save') {
				if (prefilled.has(k)) savedPrefills.add(k);
				else savedPrefills.delete(k);
			}
			prefilled.delete(k);
			if (action === 'restore' && savedPrefills.delete(k)) {
				v = startAlbum[k];
				if (v) prefilled.add(k);
			}
			albumValues[k] = v;
		} else if (trackValues[id]) {
			trackValues[id][k] = v;
		}
	}

	// The plan's values already include the base edits; what's typed here goes on top.
	const base = untrack(() => $state.snapshot(baseEdits)) as ImportEdits;
	let edits = $derived.by(() => {
		const out: ImportEdits = structuredClone(base);
		for (const [id, values] of Object.entries(accepted)) Object.assign((out[+id] ??= {}), values);
		const editable = new Set([...failing, ...disagree, ...albumCustomIds, ...trackCustomIds]);
		for (const t of tracks) {
			for (const k of editable) {
				if (k === 'collection') continue;
				const isCustom = customIdSet.has(k);
				if (albumCols.includes(k)) {
					const typed = (albumValues[k] ?? '').trim();
					if (isCustom && !failing.includes(k) && !disagree.includes(k)) {
						if (typed) {
							if (typed !== original(t.id, k)) (out[t.id] ??= {})[k] = typed;
						} else if (!customMixed(k) && original(t.id, k)) {
							(out[t.id] ??= {})[k] = '';
						}
					} else {
						const v = effective(t.id, k);
						if (v && v !== original(t.id, k)) (out[t.id] ??= {})[k] = v;
					}
				} else {
					const v = (trackValues[t.id]?.[k] ?? '').trim();
					if (isCustom) {
						if (v !== original(t.id, k)) (out[t.id] ??= {})[k] = v;
					} else if (v && v !== original(t.id, k)) {
						(out[t.id] ??= {})[k] = v;
					}
				}
			}
			if (collection !== (t.values.collection ?? '')) (out[t.id] ??= {}).collection = collection;
		}
		return out;
	});

	/** The latest plan from the server (updated as edits and collection change). */
	let live = $state<ImportPlan>(initial);
	let liveTrackById = $derived(new Map(live.tracks.map((t) => [t.id, t])));
	/** Library setup or the active folder-structure branch requires a collection. */
	let collectionRequired = $derived(
		live.kinds.includes('collection') || live.failing.includes('collection')
	);
	const missingOnTracks = (k: string) => live.tracks.filter((t) => t.missing.includes(k)).length;

	/**
	 * Whether an album field still needs a value under the latest plan: either
	 * the tracks disagree on it, or at least one track's branch still lacks a
	 * usable value and has no outgoing edit differing from what `live` checked.
	 */
	function needsValue(k: string) {
		if (live.disagree.includes(k)) return !(albumValues[k] ?? '').trim();
		if (live.failing.includes(k)) {
			return live.tracks.some((t) => trackNeedsValue(t.id, k));
		}
		return false;
	}

	/** Whether a specific track's cell still needs a value under the latest plan. */
	function trackNeedsValue(id: number, k: string) {
		const t = liveTrackById.get(id);
		if (!t?.missing.includes(k)) return false;
		const pending = edits[id]?.[k]?.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '') ?? '';
		return !pending || pending === (t.values[k] ?? '');
	}

	// Album fields count once (one input), track fields once per track that needs them.
	let missing = $derived(
		albumCols.filter(needsValue).length +
			tracks.reduce((n, t) => n + trackCols.filter((k) => trackNeedsValue(t.id, k)).length, 0) +
			Number(collectionRequired && !collection)
	);
	/** The rules require album art and the album has none. */
	const artNeeded = initial.art.missing;

	type Upload = {
		url: string;
		data: string;
		name: string;
		type: string;
		width: number;
		height: number;
	};
	let upload = $state<Upload | null>(null);
	/** MusicBrainz's cover, ticked among the suggestions; an upload takes its place. */
	let mbArt = $state<ChosenArt | null>(null);
	let artError = $state<string | null>(null);
	let dragging = $state(false);
	let picker = $state<HTMLInputElement>();
	const ART_TYPES = ['image/jpeg', 'image/png', 'image/webp'];
	const MAX_ART = 32 * 1024 * 1024;

	async function choose(file: File | undefined | null) {
		if (!file) return;
		artError = null;
		if (!ART_TYPES.includes(file.type)) {
			artError = 'Choose a JPEG, PNG, or WebP image.';
			return;
		}
		if (file.size > MAX_ART) {
			artError = 'Album art must be 32 MB or smaller.';
			return;
		}
		const url = await new Promise<string>((resolve, reject) => {
			const r = new FileReader();
			r.onload = () => resolve(r.result as string);
			r.onerror = () => reject(r.error);
			r.readAsDataURL(file);
		}).catch(() => '');
		const img = new Image();
		img.src = url;
		await img.decode().catch(() => {});
		if (!url || !img.naturalWidth) {
			artError = "Couldn't read that image.";
			return;
		}
		upload = {
			url,
			data: url.slice(url.indexOf(',') + 1),
			name: file.name,
			type: file.type,
			width: img.naturalWidth,
			height: img.naturalHeight
		};
		mbArt = null;
	}

	function ondrop(e: DragEvent) {
		e.preventDefault();
		dragging = false;
		choose(e.dataTransfer?.files[0]);
	}

	/** A pasted image works too, wherever the focus is. */
	function onpaste(e: ClipboardEvent) {
		if (!artNeeded) return;
		const file = [...(e.clipboardData?.files ?? [])].find((f) => f.type.startsWith('image/'));
		if (file) {
			e.preventDefault();
			choose(file);
		}
	}

	/** What the import does with the album art, in a sentence. */
	let artNote = $derived.by(() => {
		const a = live.art;
		// An image chosen here replaces the art the tracks have.
		const chosen = !!(upload || mbArt);
		const from = upload ? 'Selected image' : mbArt ? 'MusicBrainz cover' : a.source;
		if (!from) return null;
		const ext = upload
			? ({ 'image/png': 'png', 'image/webp': 'webp' }[upload.type] ?? 'jpg')
			: mbArt?.extension;
		const file = a.placement === 'embedded' ? null : ext ? `${a.file_name}.${ext}` : a.file;
		const embed = a.placement === 'embedded' || a.placement === 'both';
		const into = embed
			? chosen
				? 'embedded in every track'
				: a.embed
					? `embedded in ${a.embed} ${a.embed === 1 ? 'track' : 'tracks'} without art`
					: null
			: null;
		const did = [file && `saved as ${file}`, into].filter(Boolean).join(', and ');
		// "embedded art in …" starts the sentence; a file name stays as it's spelled.
		const what = from.startsWith('embedded ') ? `E${from.slice(1)}` : from;
		return did ? `${what} will be ${did}.` : `${what} will be kept unchanged.`;
	});

	/** Bumped each time a batch shows it again. */
	let shown = $state(0);
	let wasHidden = untrack(() => hidden);
	$effect(() => {
		if (wasHidden && !hidden) untrack(() => shown++);
		wasHidden = hidden;
	});

	// Re-plan as values change, for the destination preview and server-side
	// checks, again after signing back in (a plan asked for meanwhile failed),
	// and when a batch comes back to it (the setup may have changed meanwhile).
	let planning = $state(false);
	let planError = $state<string | null>(null);
	let planAttempt = $state(0);
	let seq = 0;
	$effect(() => {
		void session.generation;
		// Shown again, it checks afresh (hiding leaves a check under way be).
		void shown;
		void planAttempt;
		// Imported, or on its way: there's nothing left to check.
		if (done) return;
		const e = $state.snapshot(edits) as ImportEdits;
		const mine = ++seq;
		planning = true;
		planError = null;
		const timer = setTimeout(async () => {
			try {
				const p = await api.importPlan(album.id, e);
				if (mine === seq) {
					live = p;
					planError = null;
				}
			} catch (err) {
				if (mine === seq) {
					planError = (err instanceof Error && err.message.trim()) || 'Could not load import plan.';
				}
			} finally {
				if (mine === seq) planning = false;
			}
		}, 350);
		return () => clearTimeout(timer);
	});

	// Add fields for tags a later plan finds newly failing (e.g. switching
	// collection into a branch that needs another tag) or newly differing,
	// preserving values already typed.
	$effect(() => {
		const newFailing = live.failing.filter((k) => !failing.includes(k));
		const newDisagree = live.disagree.filter(
			(k) => !failing.includes(k) && !newFailing.includes(k) && !disagree.includes(k)
		);
		if (!newFailing.length && !newDisagree.length) return;
		untrack(() => {
			for (const k of newFailing) {
				if (k === 'collection') continue;
				if (albumKinds.includes(k)) {
					if (!(k in albumValues)) {
						albumValues[k] = '';
						startAlbum[k] = '';
					}
				} else {
					for (const t of tracks) {
						const v = t.values[k] ?? '';
						if (!(k in trackValues[t.id])) trackValues[t.id][k] = v;
						if (!(k in startTrack[t.id])) startTrack[t.id][k] = v;
					}
				}
			}
			for (const k of newDisagree) {
				if (k === 'collection' || k in albumValues) continue;
				albumValues[k] = '';
				startAlbum[k] = '';
			}
			if (newFailing.length) {
				failing = [...failing, ...newFailing];
				disagree = disagree.filter((k) => !newFailing.includes(k));
			}
			if (newDisagree.length) disagree = [...disagree, ...newDisagree];
		});
	});

	// Keep custom tag field maps initialized if setup updates while the dialog is open.
	$effect(() => {
		const aIds = albumCustomIds;
		const tIds = trackCustomIds;
		untrack(() => {
			for (const k of aIds) {
				if (!(k in albumValues)) {
					const initVal = allTracksEqual(k) ? (tracks[0]?.values[k] ?? '') : '';
					albumValues[k] = initVal;
					startAlbum[k] = initVal;
				}
			}
			for (const k of tIds) {
				for (const t of tracks) {
					const v = t.values[k] ?? '';
					if (!(k in trackValues[t.id])) trackValues[t.id][k] = v;
					if (!(k in startTrack[t.id])) startTrack[t.id][k] = v;
				}
			}
		});
	});

	let destDir = $derived.by(() => {
		const dest = live.tracks[0]?.dest;
		return dest ? dest.slice(0, dest.lastIndexOf('/')) : null;
	});

	let busy = $state(false);
	let error = $state<string | null>(null);
	let artMissing = $derived(artNeeded && !upload && !mbArt);
	/** Missing values plus the album art, if it's needed. */
	let outstanding = $derived(missing + (artMissing ? 1 : 0));
	const requestedTrackFields = new SvelteSet<string>(
		untrack(() =>
			initial.tracks.flatMap((t) =>
				t.missing
					.filter((k) => k !== 'collection' && !albumKinds.includes(k))
					.map((k) => `${t.id}:${k}`)
			)
		)
	);
	$effect(() => {
		for (const t of live.tracks) {
			for (const k of t.missing) {
				if (k !== 'collection' && !albumKinds.includes(k)) {
					requestedTrackFields.add(`${t.id}:${k}`);
				}
			}
		}
	});
	let total = $derived(
		Math.max(
			outstanding,
			requiredAlbumCols.length +
				requestedTrackFields.size +
				Number(collectionRequired) +
				Number(artNeeded)
		)
	);
	let ready = $derived(
		!planning &&
			!planError &&
			outstanding === 0 &&
			live.failing.length === 0 &&
			live.disagree.length === 0 &&
			live.problems.length === 0 &&
			!busy
	);

	// The batch's strip says what this album still needs, as it's edited here.
	$effect(() => {
		if (batch)
			batch.item.needs = outstanding ? statusText() : (planError ?? live.problems[0] ?? null);
	});

	function statusText() {
		const values = `${missing} ${missing === 1 ? 'value' : 'values'}`;
		if (missing && artMissing) return `${values} and album art are missing.`;
		if (artMissing) return 'Album art is missing.';
		return `${values} ${missing === 1 ? 'is' : 'are'} missing.`;
	}

	async function submit() {
		if (!ready || done) return;
		writePref(COLLECTION_KEY, collection);
		busy = true;
		error = null;
		error = await onimport(
			$state.snapshot(edits) as ImportEdits,
			upload?.data,
			suggested,
			upload ? undefined : mbArt?.release
		);
		busy = false;
	}

	function fillBlanks(k: string) {
		const first = tracks.map((t) => trackValues[t.id][k].trim()).find(Boolean);
		if (!first) return;
		for (const t of tracks) if (!trackValues[t.id][k].trim()) trackValues[t.id][k] = first;
	}
	function numberTracks() {
		tracks.forEach((t, i) => (trackValues[t.id].track_number = String(i + 1)));
	}

	function onkeydown(e: KeyboardEvent) {
		if (e.key === 'Escape') {
			e.stopPropagation();
			onclose();
		} else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
			submit();
		} else if (batch && e.altKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
			// Another album of the batch, without importing or skipping this one.
			e.preventDefault();
			e.stopPropagation();
			const to = batch.batch.index + (e.key === 'ArrowRight' ? 1 : -1);
			if (to >= 0 && to < batch.batch.items.length) batch.onjump(to);
		}
	}
	/** The next album of the batch still to decide on, after an imported one. */
	let next = $derived(batch && done ? batch.batch.nextWaiting() : null);

	let dialog = $state<HTMLElement>();
	// When it opens, and when a batch comes back to it.
	$effect(() => {
		if (hidden) return;
		// The first of these that can take the focus: shown and not disabled.
		const usable = (sel: string) =>
			[...(dialog?.querySelectorAll<HTMLElement>(sel) ?? [])].find(
				(el) => el.offsetParent !== null && !(el as HTMLButtonElement).disabled
			);
		const field =
			usable('input.missing, .art-choose') ??
			usable('.collection select') ??
			usable('.foot .btn.primary') ??
			dialog;
		field?.focus({ preventScroll: true });
	});
</script>

<div
	class="scrim"
	role="presentation"
	onclick={(e) => e.target === e.currentTarget && onclose()}
	{onkeydown}
	{onpaste}
	style:display={hidden ? 'none' : undefined}
	transition:fade={{ duration: 200 * motion }}
>
	<div
		class="dialog"
		class:batched={!!batch}
		class:done
		role="dialog"
		aria-modal="true"
		aria-labelledby="import-title-{uid}"
		tabindex="-1"
		bind:this={dialog}
		style:--accent={accent(album.color)}
		style:--tint={shade(album.color, 16)}
		transition:fly={{ y: 24, duration: 360 * motion, easing: cubicOut }}
	>
		{#if batch && !hidden}
			<div class="batch-row">
				<BatchStrip batch={batch.batch} onjump={batch.onjump} {label} />
			</div>
		{/if}
		<header class="head">
			<span class="art">
				{#if upload}<img src={upload.url} alt="" in:fade={{ duration: 240 }} />{:else if mbArt}<img
						src={musicbrainzArtUrl(mbArt.release)}
						alt=""
						in:fade={{ duration: 240 }}
					/>{:else if album.has_cover}<img src={coverUrl(album, 256)} alt="" />{:else}<Disc3
						size={28}
						strokeWidth={1.3}
					/>{/if}
			</span>
			<div class="head-text">
				<span class="eyebrow"><FolderInput size={14} /> Import into Library</span>
				<h2 id="import-title-{uid}">{album.title}</h2>
				<p>{album.artist}</p>
			</div>
			<button class="icon-btn close" onclick={onclose} aria-label="Close"><X size={19} /></button>
		</header>

		{#if done && batch}
			<div class="body finished" in:fade={{ duration: 200 }}>
				{#if batch.item.status === 'importing'}
					<span class="finished-icon spin"><LoaderCircle size={28} /></span>
					<p><b>Importing…</b> Runs in the background while you review other albums.</p>
				{:else}
					<span class="finished-icon ok"><CircleCheck size={28} /></span>
					<p><b>Imported</b> to <span class="finished-path">{batch.item.dest}</span></p>
				{/if}
			</div>
		{/if}
		<!-- While the import runs the form stays, out of sight, so a failed one comes back as
		     it was; once the album is in the Library it goes. -->
		{#if batch?.item.status !== 'imported'}
			<div class="status" class:done={outstanding === 0} style:display={done ? 'none' : undefined}>
				<span class="status-icon">
					{#if outstanding === 0}<CircleCheck size={18} />{:else}<CircleAlert size={18} />{/if}
				</span>
				<span class="status-text">
					{#if outstanding === 0}
						{artNeeded ? 'All required tags and album art are set.' : 'All required tags are set.'}
					{:else}
						{#key outstanding}<b in:fly={{ y: -6, duration: 200 }}>{statusText()}</b>{/key}
						Required by Library rules{requiredAlbumCols.length ||
						failing.some((k) => !albumKinds.includes(k))
							? ' and folder structure'
							: ''} before importing.
					{/if}
				</span>
				<span class="meter"
					><span style:transform="scaleX({total ? 1 - outstanding / total : 1})"></span></span
				>
			</div>

			<div class="body" style:display={done ? 'none' : undefined}>
				{#if initial.suggest}
					<SuggestPanel
						albumId={album.id}
						{tracks}
						{base}
						{label}
						order={kindOrder}
						{albumKinds}
						{coreKinds}
						fields={{ track: trackCols, album: albumCols }}
						{getField}
						{setField}
						onclearrestore={() => savedPrefills.clear()}
						onaccept={(e, n) => {
							accepted = e;
							suggested = n;
						}}
						original={initial.art.source
							? {
									thumb: coverUrl(album, 256),
									full: fullCoverUrl(album.id),
									width: initial.art.width,
									height: initial.art.height,
									source: initial.art.source
								}
							: null}
						artChosen={mbArt?.release ?? null}
						{preset}
						onlookup={batch
							? (running) => (batch.item.lookup = running ? 'running' : 'done')
							: undefined}
						onpreset={batch
							? (p) => {
									preset = p;
									batch.batch.preset = p;
								}
							: undefined}
						{pristine}
						onart={(art, auto) => {
							// Ticked by default, it never replaces an image chosen by hand.
							if (art && auto && upload) return;
							mbArt = art;
							if (art) upload = null;
						}}
					/>
				{/if}
				{#if live.autofilled.length}
					<p class="autofilled">
						<WandSparkles size={14} />
						<span>
							Autofilled: {live.autofilled.map((k) => label(k)).join(', ')}. Configurable in Inbox
							setup.
						</span>
					</p>
				{/if}
				{#if live.split.length}
					<p class="autofilled">
						<Split size={14} />
						<span>
							Split names: {live.split.map((k) => label(k)).join(', ')}. Configurable in Library
							setup.
						</span>
					</p>
				{/if}
				{#if live.substituted.length}
					<p class="autofilled">
						<Replace size={14} />
						<span>
							Updated by substitutions: {live.substituted.map((k) => label(k)).join(', ')}.
							Configurable in Library setup.
						</span>
					</p>
				{/if}
				{#if live.tracks.some((t) => t.to_flac)}
					{@const converted = live.tracks.filter((t) => t.to_flac)}
					<p class="autofilled">
						<AudioWaveform size={14} />
						<span>
							Converted to FLAC: {converted.length === live.tracks.length
								? 'all tracks'
								: converted.map((t) => t.file_name).join(', ')} (Library stores lossless audio as FLAC).
						</span>
					</p>
				{/if}
				{#if artNote}
					<p class="autofilled">
						<ImageIcon size={14} />
						<span>{artNote} Configurable in Library setup.</span>
					</p>
				{/if}
				{#if live.problems.length}
					<ul class="problems" transition:fly={{ y: -6, duration: 200 }}>
						{#each live.problems as p (p)}<li><TriangleAlert size={15} /> {p}</li>{/each}
					</ul>
				{/if}

				{#if collectionChoices.length || collectionRequired}
					<label class="field collection">
						<span class="field-label">Collection</span>
						<select
							bind:value={() => collection, pickCollection}
							class:missing={collectionRequired && !collection}
						>
							<option value="">None</option>
							{#each collectionChoices as c (c)}<option value={c}>{c}</option>{/each}
						</select>
						{#if collectionRequired && !collectionChoices.length}
							<span class="note bad">Add one in Library › Custom tags to import this album.</span>
						{/if}
						{#if carried && collection === carried}
							<span class="note">Same as last time</span>
						{/if}
					</label>
				{/if}

				{#if artNeeded}
					<section>
						<h3>Album art</h3>
						<div
							class="art-drop"
							class:missing={artMissing}
							class:over={dragging}
							role="group"
							aria-label="Album art"
							ondragover={(e) => {
								e.preventDefault();
								dragging = true;
							}}
							ondragleave={() => (dragging = false)}
							{ondrop}
						>
							{#if upload}
								<img class="art-preview" src={upload.url} alt="Chosen album art" in:fade />
								<span class="art-text">
									<b>{upload.name}</b>
									<span class="tabular">{upload.width} × {upload.height}</span>
								</span>
								<span class="art-actions">
									<button class="btn art-choose" onclick={() => picker?.click()}>
										<ImagePlus size={14} /> Choose another
									</button>
									<button
										class="icon-btn"
										onclick={() => (upload = null)}
										aria-label="Remove the chosen image"><Trash2 size={16} /></button
									>
								</span>
							{:else if mbArt}
								<img
									class="art-preview"
									src={musicbrainzArtUrl(mbArt.release)}
									alt="MusicBrainz cover"
									in:fade
								/>
								<span class="art-text">
									<b>MusicBrainz cover</b>
									<span class="tabular">{mbArt.width} × {mbArt.height}</span>
								</span>
								<span class="art-actions">
									<button class="btn art-choose" onclick={() => picker?.click()}>
										<ImagePlus size={14} /> Choose another
									</button>
									<button
										class="icon-btn"
										onclick={() => (mbArt = null)}
										aria-label="Remove MusicBrainz cover"><Trash2 size={16} /></button
									>
								</span>
							{:else}
								<span class="art-empty"><ImagePlus size={24} strokeWidth={1.6} /></span>
								<span class="art-text">
									<b>No cover art</b>
									<span>Required by Library rules. Drop, paste, or choose an image.</span>
									{#if artError}<span class="art-error" transition:fade>{artError}</span>{/if}
								</span>
								<span class="art-actions">
									<button class="btn art-choose" onclick={() => picker?.click()}>
										<ImagePlus size={14} /> Choose image
									</button>
								</span>
							{/if}
							<input
								bind:this={picker}
								type="file"
								accept={ART_TYPES.join(',')}
								hidden
								onchange={(e) => {
									choose(e.currentTarget.files?.[0]);
									e.currentTarget.value = '';
								}}
							/>
						</div>
					</section>
				{/if}

				{#if albumCols.length}
					<section>
						<h3>Album</h3>
						<div class="album-fields">
							{#each albumCols as k (k)}
								{@const differs = live.disagree.includes(k)}
								{@const empty = needsValue(k)}
								{@const isCustom = customIdSet.has(k)}
								{@const isOptionalCustom =
									isCustom && !failing.includes(k) && !disagree.includes(k)}
								<label class="field">
									<span class="field-label">
										{label(k)}
										<span class="note" class:bad={empty}>
											{#if empty && differs}
												{@const existing = consensus(k, live.tracks)}
												Tracks differ. Enter one value for the album.{#if existing}
													{' '}Existing value: “{existing}”.{/if}
											{:else if empty}
												{@const failed = new Set(
													live.tracks
														.filter((t) => t.missing.includes(k))
														.map((t) => t.values[k])
														.filter(Boolean)
												)}
												{@const existing = live.tracks.find(
													(t) => t.values[k] && !t.missing.includes(k) && !failed.has(t.values[k])
												)?.values[k]}
												missing on {missingOnTracks(k)} of {tracks.length}{#if existing}
													{' '}· one track has “{existing}”{/if}
											{:else if differs && albumValues[k] === consensus(k)}
												differs across tracks; most tracks have this
											{:else if prefilled.has(k) && albumValues[k] === consensus(k)}
												prefilled from other tracks
											{:else if !isOptionalCustom && !live.failing.includes(k) && !(albumValues[k] ?? '').trim()}
												not needed for this branch
											{/if}
										</span>
									</span>
									{#if isCustom}
										<AutocompleteInput
											class={empty ? 'missing' : ''}
											bind:value={() => albumValues[k] ?? '', (v) => setField(null, k, v)}
											options={customTagValues[k] ?? []}
											disabled={notEditable.includes(k)}
											placeholder={notEditable.includes(k)
												? 'Read-only'
												: isOptionalCustom && customMixed(k)
													? 'Mixed (leave blank to keep)'
													: isOptionalCustom
														? `Optional · applies to all ${tracks.length} tracks`
														: `Applies to all ${tracks.length} tracks`}
										/>
									{:else}
										<input
											class:missing={empty}
											bind:value={() => albumValues[k], (v) => setField(null, k, v)}
											disabled={notEditable.includes(k)}
											placeholder={notEditable.includes(k)
												? 'Read-only'
												: `Applies to all ${tracks.length} tracks`}
											spellcheck="false"
										/>
									{/if}
								</label>
							{/each}
						</div>
					</section>
				{/if}

				{#if trackCols.length}
					<section>
						<h3>Tracks</h3>
						<div class="table" style:--cols={trackCols.length}>
							<div class="thead">
								<span class="file-col">File</span>
								{#each trackCols as k (k)}
									<span class="col-head">
										{label(k)}
										{#if k === 'track_number'}
											<button
												class="mini"
												onclick={numberTracks}
												title="Number the tracks 1 to {tracks.length}"
											>
												<ListOrdered size={13} /> 1–{tracks.length}
											</button>
										{:else}
											<button
												class="mini"
												onclick={() => fillBlanks(k)}
												title="Copy the first value into empty cells"
											>
												<ArrowDownToLine size={13} /> Fill blanks
											</button>
										{/if}
									</span>
								{/each}
							</div>
							{#each tracks as t, i (t.id)}
								<div class="tr" style:--i={Math.min(i, 20)}>
									<span class="file-col">
										<span class="file-title">{t.title}</span>
										<span class="file-name">{t.file_name}</span>
									</span>
									{#each trackCols as k (k)}
										{@const neededHere = !!liveTrackById.get(t.id)?.missing.includes(k)}
										{#if customIdSet.has(k)}
											<AutocompleteInput
												class={trackNeedsValue(t.id, k) ? 'missing' : ''}
												bind:value={() => trackValues[t.id]?.[k] ?? '', (v) => setField(t.id, k, v)}
												options={customTagValues[k] ?? []}
												disabled={notEditable.includes(k)}
												placeholder={notEditable.includes(k)
													? 'Read-only'
													: neededHere
														? 'Required'
														: 'Optional'}
												ariaLabel="{label(k)}, {t.title}"
											/>
										{:else}
											<input
												class:missing={trackNeedsValue(t.id, k)}
												bind:value={trackValues[t.id][k]}
												disabled={notEditable.includes(k)}
												placeholder={notEditable.includes(k)
													? 'Read-only'
													: neededHere
														? 'Required'
														: 'Optional'}
												aria-label="{label(k)}, {t.title}"
												inputmode={k.endsWith('_number') || k.endsWith('_total')
													? 'numeric'
													: undefined}
												spellcheck="false"
											/>
										{/if}
									{/each}
								</div>
							{/each}
						</div>
					</section>
				{/if}
			</div>
		{/if}

		<footer class="foot">
			{#if !done}<div class="dest">
					<span class="mode">
						{#if live.mode === 'copy'}<Copy size={13} /> Copy · keeps original in Inbox{:else}<Move
								size={13}
							/> Move · removes original from Inbox{/if}{#if live.added}{` · preserves Inbox date (${addedDate(live.added)})`}{/if}
					</span>
					<span class="dest-path" title={destDir ?? ''}>
						{#if planning}<span class="spin"><LoaderCircle size={13} /></span>{/if}
						{destDir ?? 'Destination appears once required folder-structure tags are filled in'}
					</span>
					{#if error}<span class="error" transition:fade>{error}</span>{/if}
					{#if planError}
						<span class="error" transition:fade>
							{planError}
							<button type="button" class="mini" onclick={() => planAttempt++}>Retry</button>
						</span>
					{/if}
					{#if batch?.item.error}<span class="error">{batch.item.error}</span>{/if}
				</div>{/if}
			<div class="buttons">
				{#if batch}
					<button class="btn" onclick={batch.onstop}>Stop</button>
					{#if !done}
						<button class="btn" onclick={batch.onskip}>Skip</button>
					{/if}
				{:else}
					<button class="btn" onclick={onclose}>Cancel</button>
				{/if}
				{#if !done}
					<button class="btn primary" onclick={submit} disabled={!ready}>
						{#if busy}<span class="spin"><LoaderCircle size={15} /></span>{:else}<FolderInput
								size={15}
							/>{/if}
						{batch && !batch.batch.last ? 'Import & next' : 'Import'}
					</button>
				{:else if next !== null && batch}
					<button class="btn primary" onclick={() => batch.onjump(next!)}>Next album</button>
				{/if}
			</div>
		</footer>
	</div>
</div>

<style>
	.scrim {
		position: fixed;
		inset: 0;
		z-index: 45;
		display: grid;
		/* Keep long album titles from widening the dialog beyond the scrim. */
		grid-template-columns: minmax(0, 1fr);
		place-items: center;
		padding: 24px;
		background: rgb(0 0 0 / 0.5);
		backdrop-filter: blur(10px);
	}
	.dialog {
		width: min(960px, 100%);
		max-height: calc(100dvh - 48px);
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		/* On a screen too short for it all (a phone held sideways), the
		   editing area keeps some room and the whole dialog scrolls. */
		grid-template-rows: auto auto minmax(6rem, 1fr) auto;
		border-radius: 24px;
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / 0.75);
		overflow: hidden auto;
	}
	/* A batch's strip above the head; an album already imported has no status or form. */
	.dialog.batched {
		grid-template-rows: auto auto auto minmax(6rem, 1fr) auto;
	}
	.dialog.batched.done {
		grid-template-rows: auto auto minmax(6rem, 1fr) auto;
	}
	.batch-row {
		padding: 14px 22px 0;
		min-width: 0;
	}
	.finished {
		display: grid;
		justify-items: center;
		align-content: center;
		gap: 12px;
		text-align: center;
	}
	.finished p {
		margin: 0;
		max-width: 52ch;
		color: var(--text-2);
	}
	.finished b {
		color: var(--text);
	}
	.finished-icon {
		display: grid;
		color: var(--accent);
	}
	.finished-icon.ok {
		color: var(--success);
	}
	.finished-path {
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 12.5px;
		overflow-wrap: anywhere;
	}
	.head {
		display: flex;
		align-items: center;
		gap: 16px;
		padding: 20px 22px 16px;
		background: linear-gradient(to bottom, var(--tint), transparent);
	}
	.art {
		flex: none;
		display: grid;
		place-items: center;
		width: 72px;
		height: 72px;
		border-radius: 12px;
		overflow: hidden;
		background: var(--surface-hover);
		color: var(--text-3);
		box-shadow: 0 10px 24px -10px rgb(0 0 0 / 0.7);
	}
	.art img {
		width: 100%;
		height: 100%;
		object-fit: cover;
	}
	.head-text {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.eyebrow {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 12px;
		font-weight: 600;
		letter-spacing: 0.06em;
		text-transform: uppercase;
		color: var(--accent);
	}
	h2 {
		margin: 4px 0 0;
		font-size: 22px;
		letter-spacing: -0.02em;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.head-text p {
		margin: 0;
		color: var(--text-2);
	}
	.close {
		align-self: flex-start;
	}

	.status {
		display: grid;
		grid-template-columns: auto 1fr;
		gap: 6px 10px;
		align-items: center;
		margin: 0 22px;
		padding: 12px 14px;
		border-radius: 14px;
		background: color-mix(in oklab, var(--danger) 8%, var(--surface));
		border: 1px solid color-mix(in oklab, var(--danger) 30%, transparent);
		font-size: 13.5px;
		color: var(--text-2);
		transition:
			background 300ms,
			border-color 300ms;
	}
	.status.done {
		background: color-mix(in oklab, var(--success) 8%, var(--surface));
		border-color: color-mix(in oklab, var(--success) 35%, transparent);
	}
	.status-icon {
		display: grid;
		color: var(--danger);
	}
	.done .status-icon {
		color: var(--success);
	}
	.status-text b {
		display: inline-block;
		color: var(--text);
	}
	.meter {
		grid-column: 1 / -1;
		height: 4px;
		border-radius: 999px;
		background: var(--border);
		overflow: hidden;
	}
	.meter span {
		display: block;
		height: 100%;
		background: var(--success);
		transform-origin: left;
		transition: transform 400ms var(--ease-out);
	}

	.body {
		overflow-y: auto;
		/* One column that may shrink below its content's widest line: long
		   release names wrap or truncate instead of widening the dialog. */
		grid-template-columns: minmax(0, 1fr);
		padding: 16px 22px 8px;
		display: grid;
		gap: 20px;
		align-content: start;
	}
	h3 {
		margin: 0 0 10px;
		font-size: 12px;
		text-transform: uppercase;
		letter-spacing: 0.08em;
		color: var(--text-3);
	}
	.autofilled {
		display: flex;
		align-items: flex-start;
		gap: 8px;
		margin: 0;
		font-size: 13px;
		color: var(--text-2);
	}
	.autofilled :global(svg) {
		flex: none;
		margin-top: 2px;
		color: var(--accent);
	}
	.art-drop {
		display: flex;
		align-items: center;
		gap: 14px;
		padding: 12px 14px;
		border-radius: 14px;
		border: 1px dashed var(--border-strong);
		background: var(--surface);
		transition:
			border-color 160ms,
			background 160ms;
	}
	.art-drop.missing {
		border-color: color-mix(in oklab, var(--danger) 55%, transparent);
	}
	.art-drop.over {
		border-style: solid;
		border-color: var(--accent);
		background: color-mix(in oklab, var(--accent) 10%, var(--surface));
	}
	.art-empty {
		display: grid;
		place-items: center;
		flex: none;
		width: 56px;
		height: 56px;
		border-radius: 10px;
		background: var(--surface-hover);
		color: var(--text-3);
	}
	.art-preview {
		flex: none;
		width: 56px;
		height: 56px;
		border-radius: 10px;
		object-fit: cover;
		box-shadow: 0 8px 18px -10px rgb(0 0 0 / 0.7);
	}
	.art-text {
		flex: 1;
		min-width: 0;
		display: grid;
		gap: 2px;
		font-size: 13px;
		color: var(--text-2);
	}
	.art-text b {
		color: var(--text);
		font-weight: 580;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.art-error {
		color: var(--danger);
	}
	.art-actions {
		display: flex;
		align-items: center;
		gap: 6px;
		flex: none;
	}
	.art-choose {
		height: 32px;
		padding: 0 12px;
		font-size: 13px;
	}
	/* Phones: the buttons go under the text instead of squeezing it. */
	@media (max-width: 600px) {
		.art-drop {
			flex-wrap: wrap;
		}
		.art-text {
			flex-basis: calc(100% - 70px);
		}
		.art-actions {
			flex-basis: 100%;
			justify-content: flex-end;
		}
	}
	.problems {
		list-style: none;
		margin: 0;
		padding: 10px 14px;
		display: grid;
		gap: 6px;
		border-radius: 12px;
		background: var(--warn-surface);
		border: 1px solid var(--warn-border);
		color: var(--warn-text);
		font-size: 13.5px;
	}
	.problems li {
		display: flex;
		gap: 8px;
		align-items: flex-start;
	}
	.problems :global(svg) {
		flex: none;
		margin-top: 2px;
		color: var(--warn);
	}

	.album-fields {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
		gap: 12px 14px;
	}
	.field {
		display: grid;
		gap: 6px;
	}
	.field-label {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 8px;
		font-size: 12.5px;
		font-weight: 550;
		color: var(--text-2);
	}
	.note {
		font-weight: 500;
		font-size: 11.5px;
		color: var(--accent);
	}
	.note.bad {
		color: var(--danger);
	}

	.collection {
		max-width: 360px;
	}
	input,
	select {
		width: 100%;
		height: 38px;
		padding: 0 12px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		background: var(--surface);
		outline: none;
		font-size: 14px;
		transition:
			border-color 200ms,
			background 200ms,
			box-shadow 200ms;
	}
	input:focus,
	select:focus {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		background: var(--bg-raised);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	/* Failures stand out, with one pulse when the dialog opens. */
	input.missing,
	select.missing {
		border-color: color-mix(in oklab, var(--danger) 70%, transparent);
		background: color-mix(in oklab, var(--danger) 7%, var(--surface));
		animation: flag 1.2s var(--ease-out) 250ms 1;
	}
	input.missing::placeholder {
		color: color-mix(in oklab, var(--danger) 70%, var(--text-3));
	}
	input:disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}
	@keyframes flag {
		30% {
			box-shadow: 0 0 0 5px color-mix(in oklab, var(--danger) 25%, transparent);
		}
	}

	.table {
		display: grid;
		gap: 6px;
	}
	.thead,
	.tr {
		display: grid;
		grid-template-columns: minmax(160px, 1.2fr) repeat(var(--cols), minmax(150px, 1fr));
		gap: 8px;
		align-items: center;
	}
	.thead {
		font-size: 12px;
		color: var(--text-3);
	}
	.col-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 6px;
		padding: 0 4px;
	}
	.mini {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		padding: 2px 8px;
		border-radius: 999px;
		font-size: 11.5px;
		font-weight: 600;
		color: var(--text-2);
		background: var(--surface-hover);
	}
	.mini:hover {
		color: var(--text);
	}
	.tr {
		animation: row-in 360ms var(--ease-out) both;
		animation-delay: calc(var(--i) * 18ms);
	}
	@keyframes row-in {
		from {
			opacity: 0;
			transform: translateY(6px);
		}
	}
	.file-col {
		display: grid;
		min-width: 0;
	}
	.file-title {
		font-size: 13.5px;
		font-weight: 520;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.file-name {
		font-size: 11.5px;
		color: var(--text-3);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 16px;
		padding: 14px 22px 18px;
		border-top: 1px solid var(--border);
	}
	.dest {
		display: grid;
		gap: 3px;
		min-width: 0;
		font-size: 12.5px;
	}
	.mode {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		color: var(--text-2);
	}
	.dest-path {
		display: flex;
		align-items: center;
		gap: 6px;
		color: var(--text-3);
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.error {
		color: var(--danger);
	}
	.buttons {
		display: flex;
		gap: 8px;
		flex: none;
	}
	.spin {
		display: inline-grid;
		animation: spin 900ms linear infinite;
	}
	@keyframes spin {
		to {
			rotate: 360deg;
		}
	}

	@media (max-width: 760px) {
		.scrim {
			padding: 0;
		}
		.dialog {
			max-height: 100dvh;
			height: 100dvh;
			border-radius: 0;
		}
		.foot {
			flex-direction: column;
			align-items: stretch;
		}
		.table {
			overflow-x: auto;
		}
		/* Too narrow to cut short: the title on two lines, the path in full,
		   scrolling past three lines so the buttons stay on screen. */
		h2 {
			display: -webkit-box;
			-webkit-box-orient: vertical;
			-webkit-line-clamp: 2;
			line-clamp: 2;
			white-space: normal;
		}
		.dest-path {
			align-items: flex-start;
			max-height: 4.5em;
			overflow-y: auto;
			white-space: normal;
			overflow-wrap: anywhere;
		}
	}
</style>
