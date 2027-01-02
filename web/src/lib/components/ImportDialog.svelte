<script lang="ts">
	import { untrack, type Component } from 'svelte';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import { fade, fly } from 'svelte/transition';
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
		coverUrl,
		fullCoverUrl,
		musicbrainzArtUrl,
		type Album,
		type ImportEdits,
		type ImportPlan
	} from '#lib/api.ts';
	import { readPref, writePref } from '#lib/browse.ts';
	import { date, plural } from '#lib/format.ts';
	import { LiveAnswer } from '#lib/live-answer.svelte.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import type { BatchControls } from '#lib/batch.svelte.ts';
	import { buildImportEdits } from '#lib/import-edits.ts';
	import { albumValue, NUMERIC } from '#lib/tag-form.ts';
	import AutocompleteInput from './AutocompleteInput.svelte';
	import SuggestPanel, { type ChosenArt } from './SuggestPanel.svelte';
	import BatchStrip from './BatchStrip.svelte';
	import Dialog, { focus } from './Dialog.svelte';
	import Listbox from './Listbox.svelte';

	interface Props {
		album: Album;
		plan: ImportPlan;
		/** Made in the album's tag editor, say. */
		baseEdits?: ImportEdits;
		customTagValues?: Record<string, string[]>;
		onclose: () => void;
		/**
		 * `art`: an image chosen here, base64-encoded; `suggested`: how many suggested
		 * values were accepted; `musicbrainzArt`: the release whose MusicBrainz cover
		 * to use. Resolves to an error, or null.
		 */
		onimport: (
			edits: ImportEdits,
			art?: string,
			suggested?: number,
			musicbrainzArt?: string
		) => Promise<string | null>;
		/** For one of several albums imported in a row. */
		batch?: BatchControls;
		/** Out of sight, but kept, while another album of the batch is shown. */
		hidden?: boolean;
	}
	let {
		album,
		plan,
		baseEdits = {},
		customTagValues = {},
		onclose,
		onimport,
		batch,
		hidden = false
	}: Props = $props();
	/** Imported, or being imported: what it was is shown instead of the form. */
	let done = $derived(!!batch && !batch.item.open);
	/** A batch's dialogs all stay, so each heading has an id of its own. */
	const uid = $props.id();
	/** The quick choice used on the album before, as it was when this one opened. */
	let preset = $state(untrack(() => batch?.batch.preset));
	/** A batch's later albums replace the one before at once rather than fading in over the grid. */
	const motion = untrack(() =>
		batch?.batch.items.some((i) => i.opened && i !== batch.item) ? 0 : 1
	);

	// Start from the opening plan's failing and differing kinds, and add any a
	// later plan finds (one for another collection, say). Fields stay once shown,
	// so typing never makes an input vanish under the cursor.
	const initial = untrack(() => $state.snapshot(plan));
	const tracks = initial.tracks;
	let failing = $state([...initial.failing]);
	let disagree = $state([...initial.disagree]);
	let customTags = $derived(setup.saved.custom_tags);
	let albumCustomIds = $derived(customTags.filter((c) => c.scope === 'album').map((c) => c.id));
	let trackCustomIds = $derived(customTags.filter((c) => c.scope === 'track').map((c) => c.id));
	let customIdSet = $derived(new Set(customTags.map((c) => c.id)));
	/** Without the collection, which has a field of its own. */
	let requiredAlbumCols = $derived(
		[...failing.filter((k) => setup.albumKinds.includes(k)), ...disagree].filter(
			(k) => k !== 'collection'
		)
	);
	/** The custom tags edited once per album can always be edited here. */
	let albumCols = $derived([
		...requiredAlbumCols,
		...albumCustomIds.filter((id) => !requiredAlbumCols.includes(id))
	]);
	let trackCols = $derived([
		...failing.filter((k) => !setup.albumKinds.includes(k)),
		...trackCustomIds.filter((id) => !failing.includes(id))
	]);
	const originalById = new Map(tracks.map((t) => [t.id, t]));
	const original = (id: number, k: string) => originalById.get(id)?.values[k] ?? '';

	/** The value most tracks have, to pre-fill album fields with or show as an example. */
	function consensus(k: string, list = tracks) {
		const counts = new Map<string, number>();
		for (const t of list) {
			const v = t.values[k];
			if (v) counts.set(v, (counts.get(v) ?? 0) + 1);
		}
		return [...counts].sort((a, b) => b[1] - a[1])[0]?.[0] ?? '';
	}
	/** The one most tracks have; '' if none has any. */
	const hadCollection = consensus('collection');
	/** Kept in this browser, so the next dialog starts with it. */
	const COLLECTION_KEY = 'coversync.collection';
	/** An album without a collection starts on the one picked last, if Library setup still has it. */
	const last = readPref(COLLECTION_KEY, '');
	const carried = untrack(
		() => (!hadCollection && setup.saved.collections.includes(last) && last) || ''
	);
	/** A tag that can't be read is replaced only by what's typed or ticked here. */
	const unreadable = (k: string) => tracks.some((t) => t.unreadable.includes(k));
	/** Library setup's, and any the tracks have. */
	let collectionChoices = $derived([
		...new Set(
			[...setup.saved.collections, ...tracks.map((t) => t.values.collection ?? '')].filter(Boolean)
		)
	]);
	let picked = $state(hadCollection || carried);
	/** None if Library setup drops the one picked while the dialog is open. */
	let collection = $derived(collectionChoices.includes(picked) ? picked : '');
	/** Remembered for the next dialog as soon as it's picked. */
	function pickCollection(value: string) {
		picked = value;
		writePref(COLLECTION_KEY, value);
	}

	/** What was typed or accepted, by field: a track (null: the album) and a tag. */
	const typed = new SvelteMap<string, string>();
	const getTyped = (id: number | null, k: string) => typed.get(`${id}:${k}`);
	/** Without a value, the field has what it started with again. */
	function setField(id: number | null, k: string, v?: string) {
		if (v === undefined) typed.delete(`${id}:${k}`);
		else typed.set(`${id}:${k}`, v);
	}
	const getField = (id: number | null, k: string) => getTyped(id, k) ?? startValue(id, k);

	/** The album fields the first plan asks for. */
	const asked = untrack(() => requiredAlbumCols);
	function startValue(id: number | null, k: string) {
		if (id !== null) return original(id, k);
		return customIdSet.has(k) && !asked.includes(k) ? (albumValue(tracks, k) ?? '') : prefill(k);
	}
	/**
	 * Those start with the value most tracks have, as long as the album stays in the
	 * collection its tracks have: another one may not need the tag, and the import
	 * would write that value to every track.
	 */
	function prefill(k: string) {
		const stays = tracks.every((t) => (t.values.collection ?? '') === collection);
		const differingTotal = k === 'track_total' && initial.disagree.includes(k);
		return asked.includes(k) && stays && !unreadable(k) && !differingTotal ? consensus(k) : '';
	}

	/** Suggestions accepted for tags without a field here, and how many values in all. */
	let accepted = $state<ImportEdits>({});
	let suggested = $state(0);

	// The plan's values already have the base edits; what's typed here goes on top.
	const base = untrack(() => $state.snapshot(baseEdits));
	let edits = $derived(
		buildImportEdits({
			tracks,
			base,
			accepted,
			albumCols,
			trackCols,
			custom: customIdSet,
			required: requiredAlbumCols,
			value: getField,
			collection
		})
	);

	let planAttempt = $state(0);
	// Made again as values change, for the preview of where files go and the
	// server's checks, and when a batch comes back to it (the setup may have
	// changed meanwhile).
	const planned = new LiveAnswer(() => {
		void planAttempt;
		// Imported, or on its way: there's nothing left to check.
		if (done || hidden) return;
		const e = $state.snapshot(edits);
		return () => api.importPlan(album.id, e);
	});
	/** The latest plan. */
	let live = $derived(planned.value ?? initial);
	let liveTrackById = $derived(new Map(live.tracks.map((t) => [t.id, t])));
	/** Needed by Library setup or the folder structure. */
	let collectionRequired = $derived(live.kinds.includes('collection'));
	const lacking = (k: string) => (unreadable(k) ? "missing or can't be read" : 'missing');
	const missingOnTracks = (k: string) => live.tracks.filter((t) => t.missing.includes(k)).length;

	/** Whether the tracks differ in it and its field is empty, or a track needs a value (see below). */
	function needsValue(k: string) {
		if (live.disagree.includes(k)) return !getField(null, k).trim();
		if (live.failing.includes(k)) {
			return live.tracks.some((t) => trackNeedsValue(t.id, k));
		}
		return false;
	}

	/** Whether the latest plan misses a value that hasn't been typed since. */
	function trackNeedsValue(id: number, k: string) {
		const t = liveTrackById.get(id);
		if (!t?.missing.includes(k)) return false;
		const pending = edits[id]?.[k]?.trim() ?? '';
		return !pending || pending === (t.values[k] ?? '');
	}

	let missing = $derived(
		albumCols.filter(needsValue).length +
			tracks.reduce((n, t) => n + trackCols.filter((k) => trackNeedsValue(t.id, k)).length, 0) +
			Number(collectionRequired && !collection)
	);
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
	/** The image to import, either kind. */
	let chosen = $derived(
		upload ??
			(mbArt && {
				url: musicbrainzArtUrl(mbArt.release),
				name: 'MusicBrainz cover',
				width: mbArt.width,
				height: mbArt.height
			})
	);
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

	const labels = (kinds: string[]) => kinds.map((k) => setup.label(k)).join(', ');

	/** What the import does with the album art. */
	let artNote = $derived.by(() => {
		const a = live.art;
		const from = upload ? 'Selected image' : mbArt ? 'MusicBrainz cover' : a.source;
		if (!from) return null;
		const ext = upload
			? ({ 'image/png': 'png', 'image/webp': 'webp' }[upload.type] ?? 'jpg')
			: mbArt?.extension;
		const file = a.placement === 'embedded' ? null : ext ? `${a.file_name}.${ext}` : a.file;
		const embed = a.placement === 'embedded' || a.placement === 'both';
		// An image chosen here replaces the art the tracks have.
		const into = embed
			? chosen
				? 'embedded in every track'
				: a.embed
					? `embedded in ${plural(a.embed, 'track')} without art`
					: null
			: null;
		const did = [file && `saved as ${file}`, into].filter(Boolean).join(', and ');
		// "embedded art in …" starts the sentence; a file name stays as it's spelled.
		const what = from.startsWith('embedded ') ? `E${from.slice(1)}` : from;
		return did ? `${what} will be ${did}.` : `${what} will be kept unchanged.`;
	});

	// Add fields for tags a later plan finds failing (for another collection,
	// say) or differing.
	$effect(() => {
		const newFailing = live.failing.filter((k) => !failing.includes(k));
		const newDisagree = live.disagree.filter((k) => !failing.includes(k) && !disagree.includes(k));
		if (!newFailing.length && !newDisagree.length) return;
		failing = [...failing, ...newFailing];
		disagree = [...disagree.filter((k) => !newFailing.includes(k)), ...newDisagree];
	});

	let destDir = $derived.by(() => {
		const dest = live.tracks[0]?.dest;
		return dest ? dest.slice(0, dest.lastIndexOf('/')) : null;
	});

	let busy = $state(false);
	let error = $state<string | null>(null);
	let artMissing = $derived(artNeeded && !chosen);
	/** Missing values, and the album art if it's needed. */
	let outstanding = $derived(missing + (artMissing ? 1 : 0));
	const requestedTrackFields = new SvelteSet<string>(
		untrack(() =>
			initial.tracks.flatMap((t) =>
				t.missing
					.filter((k) => k !== 'collection' && !setup.albumKinds.includes(k))
					.map((k) => `${t.id}:${k}`)
			)
		)
	);
	$effect(() => {
		for (const t of live.tracks) {
			for (const k of t.missing) {
				if (k !== 'collection' && !setup.albumKinds.includes(k)) {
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
		!planned.busy &&
			!planned.error &&
			outstanding === 0 &&
			live.failing.length === 0 &&
			live.disagree.length === 0 &&
			live.problems.length === 0 &&
			!busy
	);

	// For the batch's strip, as the album is edited here.
	$effect(() => {
		if (batch && !hidden)
			batch.item.needs = outstanding ? statusText() : (planned.error ?? live.problems[0] ?? null);
	});

	function statusText() {
		const values = plural(missing, 'value');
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
			$state.snapshot(edits),
			upload?.data,
			suggested,
			upload ? undefined : mbArt?.release
		);
		busy = false;
	}

	function fillBlanks(k: string) {
		const first = tracks.map((t) => getField(t.id, k).trim()).find(Boolean);
		if (!first) return;
		for (const t of tracks) if (!getField(t.id, k).trim()) setField(t.id, k, first);
	}
	function numberTracks() {
		tracks.forEach((t, i) => setField(t.id, 'track_number', String(i + 1)));
	}

	function onkeydown(e: KeyboardEvent) {
		if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) submit();
	}
	/** The batch's next album to decide on, once this one is imported. */
	let next = $derived(batch && done ? batch.batch.nextWaiting() : null);

	/** Focus the first thing to do: when it opens, and when a batch comes back to it. */
	function start(dialog: HTMLElement) {
		if (hidden) return;
		// The first of these that can take the focus: shown and not disabled.
		const usable = (sel: string) =>
			[...dialog.querySelectorAll<HTMLElement>(sel)].find(
				(el) => el.offsetParent !== null && !(el as HTMLButtonElement).disabled
			);
		focus(
			usable('input.missing, .art-choose') ??
				usable('.collection [role=combobox]') ??
				usable('.foot .btn.primary') ??
				dialog
		);
	}
</script>

{#snippet info(Icon: Component<{ size?: number }>, text: string)}
	<p class="autofilled icon-line"><Icon size={14} /> <span>{text}</span></p>
{/snippet}

<Dialog
	width={960}
	{onclose}
	{hidden}
	{motion}
	aria-labelledby="import-title-{uid}"
	class="cover-colors"
	style="--cover: {album.color ?? 'initial'}; --accent: var(--glow)"
	{onkeydown}
	{onpaste}
	{@attach start}
>
	{#if batch && !hidden}
		<div class="batch-row">
			<BatchStrip batch={batch.batch} onjump={batch.onjump} />
		</div>
	{/if}
	<header class="head">
		<span class="art">
			{#if chosen}{#key chosen}<img
						src={chosen.url}
						alt=""
						in:fade={{ duration: 240 }}
					/>{/key}{:else if album.has_cover}<img src={coverUrl(album, 256)} alt="" />{:else}<Disc3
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
		<div class={['status', { done: outstanding === 0 }]} style:display={done ? 'none' : undefined}>
			<span class="status-icon">
				{#if outstanding === 0}<CircleCheck size={18} />{:else}<CircleAlert size={18} />{/if}
			</span>
			<span class="status-text">
				{#if outstanding === 0}
					{artNeeded ? 'All required tags and album art are set.' : 'All required tags are set.'}
				{:else}
					<b>{statusText()}</b>
					Required by Library rules{requiredAlbumCols.length ||
					failing.some((k) => !setup.albumKinds.includes(k))
						? ' and folder structure'
						: ''} before importing.
				{/if}
			</span>
			<span class="meter">
				<span style:transform="scaleX({total ? 1 - outstanding / total : 1})"></span>
			</span>
		</div>

		<div class="body" style:display={done ? 'none' : undefined}>
			{#if initial.suggest}
				<SuggestPanel
					albumId={album.id}
					{tracks}
					{base}
					fields={{ track: trackCols, album: albumCols }}
					{getField}
					{getTyped}
					{setField}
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
					onart={(art, auto) => {
						// Ticked by default, it never replaces an image chosen by hand.
						if (art && auto && upload) return;
						mbArt = art;
						if (art) upload = artError = null;
					}}
				/>
			{/if}
			{#if live.autofilled.length}
				{@render info(
					WandSparkles,
					`Autofilled: ${labels(live.autofilled)}. Configurable in Inbox setup.`
				)}
			{/if}
			{#if live.split.length}
				{@render info(Split, `Split names: ${labels(live.split)}. Configurable in Library setup.`)}
			{/if}
			{#if live.substituted.length}
				{@render info(
					Replace,
					`Updated by substitutions: ${labels(live.substituted)}. Configurable in Library setup.`
				)}
			{/if}
			{#if live.tracks.some((t) => t.to_flac)}
				{const converted = $derived(live.tracks.filter((t) => t.to_flac))}
				{const which = $derived(
					converted.length === live.tracks.length
						? 'all tracks'
						: converted.map((t) => t.file_name).join(', ')
				)}
				{@render info(
					AudioWaveform,
					`Converted to FLAC: ${which} (Library stores lossless audio as FLAC).`
				)}
			{/if}
			{#if artNote}
				{@render info(ImageIcon, `${artNote} Configurable in Library setup.`)}
			{/if}
			{#if live.problems.length}
				<ul class="problems" transition:fly={{ y: -6, duration: 200 }}>
					{#each live.problems as p (p)}<li class="icon-line">
							<TriangleAlert size={15} />
							{p}
						</li>{/each}
				</ul>
			{/if}

			{#if collectionChoices.length || collectionRequired}
				<label class="field collection">
					<span class="field-label">Collection</span>
					<Listbox
						label="Collection"
						value={collection}
						options={[
							{ value: '', label: 'None' },
							...collectionChoices.map((c) => ({ value: c, label: c }))
						]}
						onchoose={pickCollection}
						invalid={collectionRequired && !collection}
					/>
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
					<h3 class="eyebrow">Album art</h3>
					<div
						class={['art-drop', { missing: artMissing, over: dragging }]}
						role="group"
						aria-label="Album art"
						ondragover={(e) => {
							e.preventDefault();
							dragging = true;
						}}
						ondragleave={() => (dragging = false)}
						{ondrop}
					>
						{#if chosen}
							{#key chosen}
								<img class="art-preview" src={chosen.url} alt="Chosen album art" in:fade />
							{/key}
						{:else}
							<span class="art-empty"><ImagePlus size={24} strokeWidth={1.6} /></span>
						{/if}
						<span class="art-text">
							{#if chosen}
								<b>{chosen.name}</b>
								<span class="tabular">{chosen.width} × {chosen.height}</span>
							{:else}
								<b>No cover art</b>
								<span>Required by Library rules. Drop, paste, or choose an image.</span>
							{/if}
							{#if artError}<span class="art-error" transition:fade>{artError}</span>{/if}
						</span>
						<span class="art-actions">
							<button class="btn sm art-choose" onclick={() => picker?.click()}>
								<ImagePlus size={14} />
								{chosen ? 'Choose another' : 'Choose image'}
							</button>
							{#if chosen}
								<button
									class="icon-btn"
									onclick={() => (upload = mbArt = artError = null)}
									aria-label="Remove the chosen image"
								>
									<Trash2 size={16} />
								</button>
							{/if}
						</span>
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
					<h3 class="eyebrow">Album</h3>
					<div class="album-fields">
						{#each albumCols as k (k)}
							{const differs = $derived(live.disagree.includes(k))}
							{const empty = $derived(needsValue(k))}
							{const isCustom = $derived(customIdSet.has(k))}
							{const isOptionalCustom = $derived(
								isCustom && !failing.includes(k) && !disagree.includes(k)
							)}
							<label class="field">
								<span class="field-label">
									{setup.label(k)}
									<span class={['note', { bad: empty }]}>
										{#if empty && differs}
											{const existing = $derived(consensus(k, live.tracks))}
											Tracks differ. Enter one value for the album.{#if existing}
												{' '}Existing value: “{existing}”.{/if}
										{:else if empty}
											{const existing = $derived(
												live.tracks.find((t) => t.values[k] && !t.missing.includes(k))?.values[k]
											)}
											{lacking(k)} on {missingOnTracks(k)} of {tracks.length}{#if existing}
												{' '}· one track has “{existing}”{/if}
										{:else if differs && getField(null, k) === consensus(k)}
											tracks differ; most have this
										{:else if getTyped(null, k) === undefined && prefill(k)}
											prefilled from other tracks
										{:else if !isOptionalCustom && !live.failing.includes(k) && !getField(null, k).trim()}
											not needed for this branch
										{/if}
									</span>
								</span>
								<AutocompleteInput
									class={{ missing: empty }}
									bind:value={() => getField(null, k), (v) => setField(null, k, v)}
									options={customTagValues[k]}
									disabled={setup.notEditable.includes(k)}
									placeholder={setup.notEditable.includes(k)
										? 'Read-only'
										: isOptionalCustom && albumValue(tracks, k) === null
											? 'Tracks differ (leave blank to keep)'
											: isOptionalCustom
												? `Optional · applies to all ${tracks.length} tracks`
												: `Applies to all ${tracks.length} tracks`}
								/>
							</label>
						{/each}
					</div>
				</section>
			{/if}

			{#if trackCols.length}
				<section>
					<h3 class="eyebrow">Tracks</h3>
					<div class="table" style:--cols={trackCols.length}>
						<div class="thead">
							<span class="file-col">File</span>
							{#each trackCols as k (k)}
								<span class="col-head">
									{setup.label(k)}
									{#if k === 'track_number'}
										<button
											class="mini"
											onclick={numberTracks}
											data-tip="Number the tracks 1 to {tracks.length}"
										>
											<ListOrdered size={13} /> 1–{tracks.length}
										</button>
									{:else}
										<button
											class="mini"
											onclick={() => fillBlanks(k)}
											data-tip="Copy the first value into empty cells"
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
									{const neededHere = $derived(!!liveTrackById.get(t.id)?.missing.includes(k))}
									<AutocompleteInput
										class={{ missing: trackNeedsValue(t.id, k) }}
										bind:value={() => getField(t.id, k), (v) => setField(t.id, k, v)}
										options={customTagValues[k]}
										disabled={setup.notEditable.includes(k)}
										placeholder={setup.notEditable.includes(k)
											? 'Read-only'
											: neededHere
												? 'Required'
												: 'Optional'}
										aria-label="{setup.label(k)}, {t.title}"
										inputmode={NUMERIC.has(k) ? 'numeric' : undefined}
									/>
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
						/> Move · removes original from Inbox{/if}{#if live.added}{` · preserves Inbox date (${date(live.added)})`}{/if}
				</span>
				<span class="dest-path" data-tip>
					{#if planned.busy}<span class="spin"><LoaderCircle size={13} /></span>{/if}
					{destDir ?? 'Destination appears once required folder-structure tags are filled in'}
				</span>
				{#if error}<span class="error" transition:fade>{error}</span>{/if}
				{#if planned.error}
					<span class="error" transition:fade>
						{planned.error}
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
</Dialog>

<style>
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
		font-family: var(--mono);
		font-size: 12.5px;
		overflow-wrap: anywhere;
	}
	.head {
		display: flex;
		align-items: center;
		gap: 16px;
		padding: 20px 22px 16px;
		background: linear-gradient(
			to bottom,
			color-mix(in oklab, var(--tint) calc(100% * var(--depth)), transparent),
			transparent
		);
	}
	.art {
		flex: none;
		display: grid;
		place-items: center;
		width: 72px;
		height: 72px;
		border-radius: min(12px, var(--max-radius));
		overflow: hidden;
		background: var(--surface-hover);
		color: var(--text-3);
		box-shadow: 0 10px 24px -10px rgb(0 0 0 / calc(0.7 * var(--depth)));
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
	header .eyebrow {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-weight: 600;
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
		border-radius: min(14px, var(--max-radius));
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
		border-radius: var(--max-radius);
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
		/* May shrink below its content's widest line: long release names wrap or are
		   cut short instead of widening the dialog. */
		grid-template-columns: minmax(0, 1fr);
		padding: 16px 22px 8px;
		display: grid;
		gap: 20px;
		align-content: start;
	}
	h3 {
		margin-bottom: 10px;
	}
	.autofilled {
		font-size: 13px;
		color: var(--text-2);
	}
	.autofilled :global(svg) {
		color: var(--accent);
	}
	.art-drop {
		display: flex;
		align-items: center;
		gap: 14px;
		padding: 12px 14px;
		border-radius: min(14px, var(--max-radius));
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
		border-radius: min(10px, var(--max-radius));
		background: var(--surface-hover);
		color: var(--text-3);
	}
	.art-preview {
		flex: none;
		width: 56px;
		height: 56px;
		border-radius: min(10px, var(--max-radius));
		object-fit: cover;
		box-shadow: 0 8px 18px -10px rgb(0 0 0 / calc(0.7 * var(--depth)));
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
		border-radius: min(12px, var(--max-radius));
		background: var(--warn-surface);
		border: 1px solid var(--warn-border);
		color: var(--warn-text);
		font-size: 13.5px;
	}
	.problems :global(svg) {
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
		--listbox-height: 38px;
		--listbox-font-size: 14px;
	}

	.body :global(.input) {
		height: 38px;
		font-size: 14px;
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
		border-radius: var(--max-radius);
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
		font-family: var(--mono);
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

	@media (max-width: 760px) {
		.foot {
			flex-direction: column;
			align-items: stretch;
		}
		.table {
			overflow-x: auto;
		}
		/* Too narrow to cut short: the title on two lines, the path in full, scrolling
		   past three lines so the buttons stay on screen. */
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
