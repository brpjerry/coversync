<script lang="ts" module>
	/** The album's own art, shown beside MusicBrainz's. */
	export interface OriginalArt {
		thumb: string;
		full: string;
		width: number | null;
		height: number | null;
		source: string;
	}

	export interface ChosenArt extends MbArt {
		release: string;
	}
</script>

<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { fade, fly, slide } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import { SvelteSet } from 'svelte/reactivity';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import ArrowRight from '@lucide/svelte/icons/arrow-right';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import Info from '@lucide/svelte/icons/info';
	import Languages from '@lucide/svelte/icons/languages';
	import Undo2 from '@lucide/svelte/icons/undo-2';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import ListX from '@lucide/svelte/icons/list-x';
	import {
		api,
		musicbrainzArtUrl,
		type IdentifyState,
		type Identification,
		type ImportEdits,
		type ImportTrack,
		type MbArt
	} from '#lib/api.ts';
	import { duration, pixels, plural } from '#lib/format.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import { presetPick, type TickPreset } from '#lib/batch.svelte.ts';
	import {
		buildSuggestionRows,
		fillsAlbumField,
		linkedSortRowsToSync,
		shouldAutoTick,
		type Row
	} from '#lib/suggest-rows.ts';
	import ShowAll from './ShowAll.svelte';
	import ArtViewer, { type ViewedArt } from './ArtViewer.svelte';
	import Listbox from './Listbox.svelte';
	import Segmented from './Segmented.svelte';

	interface Props {
		albumId: string;
		tracks: ImportTrack[];
		/** Edits made before the dialog opened. They count as current values. */
		base: ImportEdits;
		/** Kinds the dialog has fields for, per track and once per album. */
		fields: { track: string[]; album: string[] };
		/** `id` null for an album field. */
		getField: (id: number | null, kind: string) => string;
		/** Undefined while the field is untouched. */
		getTyped: (id: number | null, kind: string) => string | undefined;
		/** Undefined puts back what the field started with. */
		setField: (id: number | null, kind: string, value: string | undefined) => void;
		/** Hears of accepted suggestions for tags without fields, and how many values are accepted in all. */
		onaccept: (edits: ImportEdits, count: number) => void;
		original: OriginalArt | null;
		/** The release whose MusicBrainz cover the import uses, if any. */
		artChosen: string | null;
		/** `auto`: ticked by default rather than by hand. */
		onart: (art: ChosenArt | null, auto: boolean) => void;
		/**
		 * In a batch: the quick choice used on the album before, applied once the lookup
		 * is back, if the release is surely the album.
		 */
		preset?: TickPreset;
		/** The batch's next album starts with it. */
		onpreset?: (preset: TickPreset) => void;
		/** For the batch's strip. */
		onlookup?: (running: boolean) => void;
	}
	let {
		albumId,
		tracks,
		base,
		fields,
		getField,
		getTyped,
		setField,
		onaccept,
		original,
		artChosen,
		onart,
		preset,
		onpreset,
		onlookup
	}: Props = $props();
	$effect(() => onlookup?.(lookup === null || lookup.state === 'running'));

	const uid = $props.id();
	let lookup = $state<IdentifyState | null>(null);
	let result = $derived(lookup?.state === 'done' ? lookup.result : null);
	let rows = $state<Row[]>([]);
	const chosen = new SvelteSet<string>();
	/** What was typed in the fields before a suggestion filled them, to put back. */
	const restore = new Map<string, string | undefined>();

	const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
	let seq = 0;
	onDestroy(() => seq++);

	/** Picked from the list; undefined for the best match. */
	let picked = $state<string>();
	/** Picked here; undefined for Inbox setup's choice. */
	let romanize = $state<boolean>();

	/** `fresh`: ask AcoustID and MusicBrainz again rather than use saved lookups. */
	async function identify(fresh = false) {
		const mine = ++seq;
		let s: IdentifyState;
		try {
			s = await api.identify(albumId, picked, romanize, fresh);
			while (s.state === 'running') {
				if (mine !== seq) return;
				lookup = s;
				await sleep(300);
				s = await api.identifyStatus(albumId);
			}
		} catch (e) {
			s = { state: 'failed', error: (e as Error).message };
		}
		if (mine !== seq) return;
		lookup = s;
		if (s.state === 'done') {
			rows = buildSuggestionRows(s.result, {
				tracks,
				base,
				order: setup.kinds.map((k) => k.id),
				albumKinds: setup.albumKinds,
				coreKinds: setup.kinds.filter((k) => k.group === 'core').map((k) => k.id),
				fields
			});
			applyDefaults(s.result);
			loadCover(s.result, mine);
		}
	}
	identify();

	/** The shown release's: `art` undefined while it downloads, null if there's none. */
	let cover = $state<{ release: string; art?: MbArt | null; error?: string } | null>(null);
	let artOn = $derived(!!cover?.art && artChosen === cover.release);

	async function loadCover(r: Identification, mine: number) {
		const release = r.release;
		cover = null;
		if (!release || (!release.front_art && !release.release_group)) return;
		cover = { release: release.id };
		try {
			const art = await api.musicbrainzArt(release.id, release.release_group, release.front_art);
			if (mine !== seq) return;
			cover = { release: release.id, art };
			// Ticked only when the release is surely the album: like an empty tag, or
			// in a batch as the quick choice used before says.
			const tick = preset ? presetPick[preset]({ fill: !original }) && !artSmaller : !original;
			if (art && surely(r) && tick) toggleArt(true, true);
		} catch (e) {
			if (mine !== seq) return;
			cover = {
				release: release.id,
				error: (e as Error).message
			};
		}
	}

	function toggleArt(on: boolean, auto = false) {
		onart(on && cover?.art ? { release: cover.release, ...cover.art } : null, auto);
	}

	/** The image the viewer opens on, while it's open. */
	let viewing = $state<number | null>(null);
	let artImages = $derived.by(() => {
		const out: ViewedArt[] = [];
		if (original) {
			const { full: url, width, height, source: note } = original;
			out.push({ label: 'Original', url, width, height, note });
		}
		if (cover?.art) {
			out.push({
				label: 'MusicBrainz',
				url: musicbrainzArtUrl(cover.release),
				width: cover.art.width,
				height: cover.art.height,
				note: cover.art.from === 'release' ? 'release cover' : 'release group cover'
			});
		}
		return out;
	});
	/** Shown while the art downloads, when that failed, and with an image. */
	let artRow = $derived(!!cover && cover.art !== null);
	let offered = $derived(rows.length + (cover?.art ? 1 : 0));
	let artSmaller = $derived(
		!!cover?.art &&
			!!original?.width &&
			!!original.height &&
			cover.art.width * cover.art.height < original.width * original.height
	);

	// Fields added after the lookup take the suggestions already ticked.
	$effect(() => {
		const { album, track } = fields;
		untrack(() => {
			for (const row of rows) {
				if (row.field) continue;
				if (track.includes(row.kind)) {
					row.field = 'track';
				} else if (album.includes(row.kind) && fillsAlbumField(row, tracks)) {
					row.field = 'album';
				} else {
					continue;
				}
				row.core = row.scope !== 'bundle';
				if (chosen.delete(row.key)) toggle(row, true, false);
			}
		});
	});

	function isOn(row: Row) {
		if (row.ids.some((id) => !row.values[id].trim())) return false;
		if (row.field === 'track') {
			return row.ids.every((id) => getField(id, row.kind).trim() === row.values[id].trim());
		}
		if (row.field === 'album') return getField(null, row.kind).trim() === row.value.trim();
		return chosen.has(row.key);
	}

	function toggle(row: Row, on: boolean, sync: boolean | ((row: Row) => boolean) = true) {
		if (row.field) {
			const ids = row.field === 'album' ? [null] : row.ids;
			for (const id of ids) {
				const key = `${id}:${row.kind}`;
				if (on) {
					restore.set(key, getTyped(id, row.kind));
					setField(id, row.kind, id === null ? row.value : row.values[id]);
				} else {
					// Without an entry no suggestion filled it: it had the same value already.
					setField(id, row.kind, restore.has(key) ? restore.get(key) : '');
					restore.delete(key);
				}
			}
		} else if (on) {
			chosen.add(row.key);
		} else {
			chosen.delete(row.key);
		}
		if (sync) {
			for (const sortRow of linkedSortRowsToSync(rows, row, on, isOn)) {
				if (sync === true || sync(sortRow)) toggle(sortRow, on, false);
			}
		}
	}

	/**
	 * Typing a value ticks the row and clearing one unticks it. Putting
	 * MusicBrainz's back (`tick` false) leaves it as it was.
	 */
	function update(row: Row, values: Record<number, string>, tick: boolean) {
		const was = isOn(row);
		Object.assign(row.values, values);
		row.value = row.values[row.ids[0]];
		const want = tick ? row.ids.every((id) => row.values[id].trim()) : was;
		if (want !== was) {
			toggle(row, want);
		} else if (was && row.field) {
			for (const id of row.field === 'album' ? [null] : row.ids) {
				setField(id, row.kind, id === null ? row.value : row.values[id]);
			}
		}
	}
	const typed = (ids: number[], value: string) => Object.fromEntries(ids.map((id) => [id, value]));
	const suggestedFor = (row: Row, ids: number[]) =>
		Object.fromEntries(ids.map((id) => [id, row.suggested[id]]));
	const edited = (row: Row, ids: number[]) =>
		ids.some((id) => row.values[id] !== row.suggested[id]);

	/** Bundles opened to edit each track's value. */
	const opened = new SvelteSet<string>();

	/**
	 * Whether the release is surely the album, so that empty tags are filled and
	 * tags in the original script romanized: it has exactly the album's tracks,
	 * each paired, and no `other_artist`. A box set holding these recordings, or
	 * another artist's cover single, starts unticked.
	 */
	function surely(r: Identification) {
		return (
			!!r.release &&
			r.release.track_count === tracks.length &&
			r.tracks.every((t) => t.via) &&
			!r.other_artist
		);
	}
	function applyDefaults(r: Identification) {
		if (!surely(r)) return;
		const freeFor = (row: Row) => {
			// Never over what was typed in a field. A quick choice from the album
			// before may replace what the files have, though.
			const untouched = (id: number | null) => {
				const v = getField(id, row.kind);
				if (preset) return getTyped(id, row.kind) === undefined;
				return !v.trim() || (row.romanizes && v.trim() === row.current);
			};
			return row.field === 'album'
				? untouched(null)
				: row.field === 'track'
					? row.ids.every((id) => untouched(id))
					: true;
		};
		for (const row of rows) {
			if (isOn(row)) continue;
			if (shouldAutoTick(rows, row, preset, isOn) && freeFor(row)) {
				toggle(row, true, freeFor);
			}
		}
	}

	/** The album art's row too, though a cover smaller than the album's own is never ticked here. */
	function setAll(pick: (row: { fill: boolean; followsArtist?: boolean }) => boolean) {
		for (const row of rows) {
			const want = pick(row);
			if (want !== isOn(row)) toggle(row, want, false);
		}
		const want = pick({ fill: !original });
		if (cover?.art && want !== artOn && !(want && artSmaller)) toggleArt(want);
	}

	/**
	 * Put back the fields this lookup's suggestions filled in, and untick the
	 * rest. A field typed in since, or one that had the suggested value already,
	 * stays.
	 */
	function takeBack() {
		for (const row of rows) {
			if (!row.field) continue;
			for (const id of row.field === 'album' ? [null] : row.ids) {
				const key = `${id}:${row.kind}`;
				const suggested = id === null ? row.value : row.values[id];
				if (restore.has(key) && getField(id, row.kind).trim() === suggested.trim()) {
					setField(id, row.kind, restore.get(key));
				}
			}
		}
		restore.clear();
		chosen.clear();
		if (artOn) toggleArt(false);
	}

	/** Look again, after `takeBack`. */
	function relook(fresh = false) {
		takeBack();
		opened.clear();
		rows = [];
		cover = null;
		identify(fresh);
	}
	function switchRelease(id: string) {
		picked = id;
		relook();
	}
	function setScript(romanized: boolean) {
		if (result?.romanization?.applied === romanized) return;
		romanize = romanized;
		relook();
	}

	let on = $derived(rows.filter(isOn));
	let accepted = $derived(on.reduce((n, r) => n + r.ids.length, 0));
	$effect(() => {
		const out: ImportEdits = {};
		for (const row of on) {
			if (row.field) continue;
			for (const id of row.ids) (out[id] ??= {})[row.kind] = row.values[id].trim();
		}
		onaccept(out, accepted);
	});

	let albumRows = $derived(rows.filter((r) => r.core && r.scope === 'album'));
	let trackGroups = $derived(
		tracks
			.map((t) => ({
				track: t,
				match: result?.tracks.find((x) => x.id === t.id),
				rows: rows.filter((r) => r.core && r.scope === 'track' && r.ids[0] === t.id)
			}))
			.filter((g) => g.rows.length)
	);
	let moreRows = $derived(rows.filter((r) => !r.core));
	let moreOn = $derived(moreRows.filter(isOn).length);
	let unpaired = $derived(
		result?.release ? tracks.filter((t) => !result.tracks.find((x) => x.id === t.id)?.via) : []
	);
	let unpairedTitles = $derived(unpaired.map((t) => t.title || t.file_name).join(', '));
	/** The release's tracks the album has none paired with, in release order, whole discs as one row each. */
	let missingRows = $derived(
		(result?.missing ?? []).map((m) =>
			'disc' in m
				? {
						tracks: m.tracks,
						position: `Disc ${m.disc}`,
						title: [m.format, m.title].filter(Boolean).join(' · ') || 'Disc',
						detail: plural(m.tracks, 'track')
					}
				: {
						tracks: 1,
						position: m.position,
						title: m.title,
						detail: m.length_ms ? duration(m.length_ms) : ''
					}
		)
	);
	const trackCount = (rows: typeof missingRows) => rows.reduce((n, row) => n + row.tracks, 0);
	/** Rows shown before "Show all". */
	const MISSING_SHOWN = 5;

	/** Identifiers read better in a fixed-width face. */
	const ID_KINDS = /^(mb_|acoustid|isrc|barcode)/;

	/** For the right-hand column: which tracks a row covers. */
	function scopeText(row: Row) {
		if (row.scope === 'track') return undefined;
		const n = tracks.length;
		return row.ids.length === n ? `all ${n} tracks` : `${row.ids.length} of ${n} tracks`;
	}

	const STAGES: Record<string, string> = {
		reading: 'Reading tags',
		fingerprinting: 'Fingerprinting audio',
		acoustid: 'Querying AcoustID',
		searching: 'Searching MusicBrainz',
		release: 'Fetching release from MusicBrainz',
		romanizing: 'Looking up romanized titles and names'
	};

	let how = $derived.by(() => {
		if (!result) return '';
		if (result.method === 'chosen') return 'Selected manually';
		if (result.method === 'barcode') return 'Matched by barcode';
		if (result.method === 'isrc') return 'Matched by ISRC';
		if (result.method === 'tags') return 'Matched by title and artist';
		return `Matched by audio: AcoustID recognized ${result.recognized} of ${plural(tracks.length, 'track')}`;
	});

	/** When the saved lookups used were made; nothing when asked just now. */
	let lookedUp = $derived.by(() => {
		if (!result?.saved) return '';
		const at = new Date(result.saved * 1000);
		const now = new Date();
		if (at.toDateString() === now.toDateString()) return 'today';
		return at.toLocaleDateString(undefined, {
			month: 'short',
			day: 'numeric',
			year: at.getFullYear() === now.getFullYear() ? undefined : 'numeric'
		});
	});

	function candidateText(c: Identification['candidates'][number]) {
		const bits = [
			c.title,
			c.artist,
			c.date?.slice(0, 4),
			c.country,
			c.format,
			c.track_count != null ? plural(c.track_count, 'track') : null,
			c.matched ? `${c.matched} recognized` : null
		];
		return bits.filter(Boolean).join(' · ');
	}
</script>

{#snippet missingRow(m: { position: string; title: string; detail: string })}
	<li>
		<span class="position tabular">{m.position}</span>
		<span class="missing-title">{m.title}</span>
		<span class="missing-detail tabular">{m.detail}</span>
	</li>
{/snippet}

{#snippet saved()}
	{#if lookedUp}<span class="saved">{` · looked up ${lookedUp}`}</span>{/if}
{/snippet}

{#snippet reset(row: Row, ids: number[], name: string)}
	{#if edited(row, ids)}
		<button
			class="icon-btn sm"
			style:--size="22px"
			data-tip="Reset to MusicBrainz value"
			aria-label="Reset {name} to MusicBrainz value"
			onclick={() => update(row, suggestedFor(row, ids), false)}
			transition:fade={{ duration: 120 }}
		>
			<Undo2 size={13} />
		</button>
	{/if}
{/snippet}

<!-- The value `ids` get, in one input for all of them. -->
{#snippet editor(row: Row, ids: number[], name: string)}
	{const value = $derived(row.values[ids[0]])}
	<span class={['now grow', { mono: ID_KINDS.test(row.kind) }]} data-value={value}>
		<input
			{value}
			size="1"
			placeholder={row.suggested[ids[0]]}
			aria-label={name}
			data-tip={row.original ? `${value} (${row.original})` : ''}
			spellcheck="false"
			oninput={(e) => update(row, typed(ids, e.currentTarget.value), true)}
			onchange={(e) => {
				if (e.currentTarget.value.trim()) return;
				update(row, suggestedFor(row, ids), false);
				// Without an input event the state never saw it empty, so set the box too.
				e.currentTarget.value = row.values[ids[0]];
			}}
		/>
	</span>
	{@render reset(row, ids, name)}
{/snippet}

<!-- Either image opens full size. -->
{#snippet artSuggestion()}
	{const c = $derived(cover!)}
	<label class={['sugg', { on: artOn, change: !!original }]}>
		<input
			type="checkbox"
			checked={artOn}
			disabled={!c.art}
			onchange={(e) => toggleArt(e.currentTarget.checked)}
		/>
		<span class="kind">Album art</span>
		<span class="diff">
			{#if original}
				<button class="thumb" onclick={() => (viewing = 0)}>
					<img src={original.thumb} alt="Original album art" />
				</button>
				<span class="was tabular">{pixels(original)}</span>
			{:else}
				<span class="was empty">none</span>
			{/if}
			<ArrowRight size={13} />
			{#if c.art}
				<button class="thumb" onclick={() => (viewing = original ? 1 : 0)}>
					<img src={musicbrainzArtUrl(c.release)} alt="MusicBrainz cover" />
				</button>
				<span class="now tabular">{pixels(c.art)}</span>
			{:else if c.error}
				<span class="art-error">{c.error}</span>
			{:else}
				<span class="fetching">
					<span class="spin"><LoaderCircle size={13} /></span> Fetching from Cover Art Archive…
				</span>
			{/if}
		</span>
		{#if c.art?.from === 'release_group'}<span class="scope">release group</span>{/if}
	</label>
{/snippet}

{#snippet suggestion(row: Row, note?: string)}
	{const checked = $derived(isOn(row))}
	{const others = $derived(new Set(Object.values(row.suggested)).size - 1)}
	{const open = $derived(opened.has(row.key))}
	<label class={['sugg', { on: checked, change: !row.fill }]}>
		<input type="checkbox" {checked} onchange={(e) => toggle(row, e.currentTarget.checked)} />
		<span class="kind">{setup.label(row.kind)}</span>
		<span class="diff">
			{#if row.scope === 'bundle'}
				<span class={['was', { empty: row.fill }]}>{row.fill ? 'empty' : 'differs'}</span>
				<ArrowRight size={13} />
				{#if others > 0}
					<span class={['now', { mono: ID_KINDS.test(row.kind) }]} data-tip>
						{row.value}
					</span>
					<button
						class="others tabular"
						aria-expanded={open}
						onclick={() => (open ? opened.delete(row.key) : opened.add(row.key))}
					>
						+{others} more <span class={['chev', { open }]}><ChevronDown size={11} /></span>
					</button>
					{@render reset(row, row.ids, `${setup.label(row.kind)} for every track`)}
				{:else}
					{@render editor(row, row.ids, setup.label(row.kind))}
				{/if}
			{:else}
				{#if row.fill}
					<span class="was empty">empty</span>
				{:else}
					<s class="was" data-tip>{row.mixed ? 'tracks differ' : row.current}</s>
				{/if}
				<ArrowRight size={13} />
				{#if row.original}<span class="roman" data-tip="Romanized from {row.original}">
						<Languages size={12} />
					</span>{/if}
				{@render editor(row, row.ids, setup.label(row.kind))}
			{/if}
		</span>
		{#if note}<span class="scope">{note}</span>{/if}
	</label>
	{#if others > 0 && open}
		<div
			class={['per-track', { on: checked, change: !row.fill }]}
			transition:slide={{ duration: 220, easing: cubicOut }}
		>
			{#each row.ids as id (id)}
				{const t = $derived(tracks.find((x) => x.id === id))}
				{const name = $derived(t?.title || t?.file_name || '')}
				<div class="track-value">
					<span class="pos tabular">
						{result?.tracks.find((x) => x.id === id)?.position ?? '–'}
					</span>
					<span class="track-title truncate" data-tip>{name}</span>
					<span class="diff">{@render editor(row, [id], `${setup.label(row.kind)}, ${name}`)}</span>
				</div>
			{/each}
		</div>
	{/if}
{/snippet}

<section
	class="suggest"
	aria-labelledby="suggest-title-{uid}"
	aria-busy={lookup?.state === 'running'}
>
	<header class="suggest-head">
		<span class={['badge', { busy: !lookup || lookup.state === 'running' }]}>
			<Sparkles size={16} />
		</span>
		<div class="head-main">
			<h3 class="eyebrow" id="suggest-title-{uid}">MusicBrainz suggestions</h3>
			{#if !lookup || lookup.state === 'running'}
				{const s = $derived(lookup?.state === 'running' ? lookup : null)}
				<p class="stage">
					{#key s?.stage}<span in:fade={{ duration: 160 }}>
							{STAGES[s?.stage ?? 'reading']}{#if s?.stage === 'fingerprinting' && s.total}
								· {s.done} of {s.total}{/if}…
						</span>{/key}
				</p>
				<span class={['progress', { known: s?.stage === 'fingerprinting' && !!s.total }]}>
					<span
						style:transform={s?.stage === 'fingerprinting' && s.total
							? `scaleX(${s.done / s.total})`
							: undefined}
					></span>
				</span>
			{:else if lookup.state === 'failed'}
				<p class="stage error icon-line"><TriangleAlert size={14} /> {lookup.error}</p>
			{:else if result?.release}
				{const r = $derived(result.release)}
				<p class="match" in:fade={{ duration: 200 }}>
					<b>{r.title}</b>
					<span>{r.artist}</span>
					{#if r.disambiguation}<span class="dim">({r.disambiguation})</span>{/if}
				</p>
				<p class="facts" in:fade={{ duration: 200 }}>
					{[r.date, r.country, r.format, plural(r.track_count, 'track')]
						.filter(Boolean)
						.join(' · ')}
					<span class="how">
						{how}{@render saved()}
					</span>
				</p>
			{:else}
				<p class="stage">
					{result?.candidates.length
						? 'No confident MusicBrainz match found.'
						: 'No MusicBrainz match found.'}{@render saved()}
				</p>
			{/if}
		</div>
		<div class="head-actions">
			{#if lookup?.state === 'failed'}
				<button class="btn sm" onclick={() => identify()}>
					<RotateCcw size={14} /> Retry
				</button>
			{:else if result}
				{const release = $derived(result.release)}
				{#if release}
					<a
						class="btn sm"
						href="https://musicbrainz.org/release/{release.id}"
						target="_blank"
						rel="noreferrer"
					>
						MusicBrainz <ExternalLink size={13} />
					</a>
				{/if}
				<button
					class={['btn sm', { square: release }]}
					onclick={() => relook(true)}
					data-tip={release && 'Look up again'}
					aria-label="Look up again"
				>
					<RefreshCw size={14} />
					{#if !release}Look up again{/if}
				</button>
			{/if}
		</div>
	</header>

	{#if result}
		{#if result.candidates.length > 1 || (!result.release && result.candidates.length > 0)}
			<label class="pick" in:fade={{ duration: 200 }}>
				<span>Release</span>
				<Listbox
					label="Release to use"
					value={result.release?.id ?? ''}
					options={[
						...(result.release ? [] : [{ value: '', label: 'Choose a release…', disabled: true }]),
						...result.candidates.map((c) => ({ value: c.id, label: candidateText(c) }))
					]}
					onchoose={switchRelease}
				/>
			</label>
		{/if}
		{#if result.romanization}
			<div class="script" in:fade={{ duration: 200 }}>
				<Segmented
					label="Script for titles and names"
					options={[
						{ value: true, label: 'Romanized', icon: Languages },
						{ value: false, label: 'Original script' }
					]}
					bind:value={() => result!.romanization!.applied, setScript}
				/>
				{#if result.romanization.left}
					<span class="script-note">{result.romanization.left} kept in the original script</span>
				{/if}
			</div>
		{/if}
		<!-- Not about another artist: `notes` has that. -->
		{#if result.release && (result.release.track_count !== tracks.length || unpaired.length)}
			<p class="note warn icon-line" transition:slide={{ duration: 200 }}>
				<TriangleAlert size={14} />
				<span>
					{#if result.release.track_count !== tracks.length}
						This release has {plural(result.release.track_count, 'track')}, while the album has
						{tracks.length}. It may be a single, compilation, or box set, so nothing is selected by
						default. Pick another release above if one matches better.
					{:else}
						Couldn't match {unpaired.length < tracks.length ? unpairedTitles : 'any track'} to this release,
						so nothing is selected by default.
					{/if}
				</span>
			</p>
		{/if}
		{#each result.notes as note (note)}
			<p class="note icon-line"><Info size={14} /> <span>{note}</span></p>
		{/each}
		{#if unpaired.length && unpaired.length < tracks.length && result.release?.track_count !== tracks.length}
			<p class="note icon-line">
				<Info size={14} />
				<span>
					Not matched on this release, so only album-wide tags are suggested for {unpairedTitles}.
				</span>
			</p>
		{/if}
		{#if result.release && missingRows.length}
			<div class="missing" transition:slide={{ duration: 200 }}>
				<p class="note icon-line">
					<ListX size={14} />
					<span>
						Release tracks not found in this album: {trackCount(missingRows)} of {result.release
							.track_count}
					</span>
				</p>
				<ol class="missing-list">
					{#each missingRows.slice(0, MISSING_SHOWN) as m (m.position)}
						{@render missingRow(m)}
					{/each}
				</ol>
				{#if missingRows.length > MISSING_SHOWN}
					<ShowAll
						label="Show all missing tracks"
						count={trackCount(missingRows.slice(MISSING_SHOWN))}
					>
						<ol class="missing-list">
							{#each missingRows.slice(MISSING_SHOWN) as m (m.position)}
								{@render missingRow(m)}
							{/each}
						</ol>
					</ShowAll>
				{/if}
			</div>
		{/if}

		{#if rows.length || artRow}
			<div class="toolbar" in:fly={{ y: 6, duration: 240, easing: cubicOut }}>
				<span class="tabular">
					<b>{on.length + (artOn ? 1 : 0)}</b> of {plural(offered, 'suggestion')} selected
				</span>
				{#each [['all', 'Select all'], ['fill', 'Empty tags only'], ['none', 'None']] as const as [p, name] (p)}
					<button
						class="link"
						onclick={() => {
							setAll(presetPick[p]);
							onpreset?.(p);
						}}
					>
						{name}
					</button>
				{/each}
			</div>

			{#if albumRows.length || artRow}
				<div class="group">
					<h4 class="eyebrow">Album-wide</h4>
					{#if artRow}{@render artSuggestion()}{/if}
					{#each albumRows as row (row.key)}
						{@render suggestion(row, scopeText(row))}
					{/each}
				</div>
			{/if}

			{#if trackGroups.length}
				<div class="group">
					<h4 class="eyebrow">Tracks</h4>
					{#each trackGroups as g (g.track.id)}
						<div class="track">
							<span class="track-head">
								<span class="pos tabular">{g.match?.position ?? '–'}</span>
								<span class="track-title truncate">{g.track.title || g.track.file_name}</span>
								{#if g.match?.via === 'position'}<span class="via">
										matched by track number
									</span>{:else if g.match?.via === 'title'}<span class="via">
										matched by title
									</span>{/if}
							</span>
							{#each g.rows as row (row.key)}
								{@render suggestion(row)}
							{/each}
						</div>
					{/each}
				</div>
			{/if}

			{#if moreRows.length}
				<ShowAll
					label="Show all suggestions"
					count={moreRows.length}
					badge={moreOn ? `${moreOn} selected` : undefined}
				>
					<div class="group more">
						{#each moreRows as row (row.key)}
							{@render suggestion(row, scopeText(row))}
						{/each}
					</div>
				</ShowAll>
			{/if}
		{/if}
		{#if !rows.length && result.release}
			<p class="agree" in:fade={{ duration: 200 }}>
				<CircleCheck size={15} /> All tags already match MusicBrainz.
			</p>
		{/if}
	{/if}
	{#if viewing !== null && artImages.length}
		<ArtViewer images={artImages} start={viewing} onclose={() => (viewing = null)} />
	{/if}
</section>

<style>
	.suggest {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		min-width: 0;
		gap: 10px;
		padding: 14px 16px 16px;
		border-radius: min(16px, var(--max-radius));
		border: 1px solid color-mix(in oklab, var(--accent) 28%, var(--border));
		background: color-mix(in oklab, var(--accent) 6%, var(--surface));
	}
	.suggest-head {
		display: flex;
		align-items: flex-start;
		gap: 12px;
	}
	.badge {
		flex: none;
		display: grid;
		place-items: center;
		width: 34px;
		height: 34px;
		border-radius: min(10px, var(--max-radius));
		color: var(--accent);
		background: color-mix(in oklab, var(--accent) 16%, transparent);
	}
	.badge.busy :global(svg) {
		animation: twinkle 1.4s ease-in-out infinite;
	}
	@keyframes twinkle {
		50% {
			opacity: 0.45;
			transform: scale(0.85) rotate(12deg);
		}
	}
	.head-main {
		flex: 1;
		min-width: 0;
		display: grid;
		gap: 2px;
	}
	.stage,
	.match,
	.facts {
		margin: 0;
		font-size: 13.5px;
		color: var(--text-2);
	}
	.stage.error {
		color: var(--danger);
	}
	.match {
		display: flex;
		flex-wrap: wrap;
		overflow-wrap: anywhere;
		gap: 0 8px;
		align-items: baseline;
	}
	.match b {
		font-size: 15px;
		color: var(--text);
	}
	.dim,
	.facts {
		color: var(--text-3);
		font-size: 12.5px;
	}
	.how {
		display: block;
		color: var(--accent);
	}
	.how .saved,
	.stage .saved {
		color: var(--text-3);
	}
	.progress {
		display: block;
		height: 3px;
		margin-top: 6px;
		border-radius: var(--max-radius);
		overflow: hidden;
		background: color-mix(in oklab, var(--accent) 15%, transparent);
	}
	.progress span {
		display: block;
		height: 100%;
		width: 40%;
		border-radius: inherit;
		background: var(--accent);
		animation: sweep 1.1s var(--ease-out) infinite;
	}
	.progress.known span {
		width: 100%;
		animation: none;
		transform-origin: left;
		transition: transform 300ms var(--ease-out);
	}
	@keyframes sweep {
		from {
			transform: translateX(-100%);
		}
		to {
			transform: translateX(250%);
		}
	}
	.head-actions {
		flex: none;
		display: flex;
		gap: 6px;
	}
	.head-actions .btn {
		text-decoration: none;
	}
	.head-actions .btn.square {
		justify-content: center;
		width: 32px;
		padding: 0;
	}
	.pick {
		display: flex;
		align-items: center;
		gap: 10px;
		font-size: 12.5px;
		color: var(--text-3);
		--listbox-height: 32px;
		--listbox-padding: 0 8px 0 10px;
		--listbox-radius: 9px;
		--listbox-font-size: 13px;
	}
	.note {
		font-size: 12.5px;
		color: var(--text-2);
	}
	.note :global(svg) {
		color: var(--text-3);
	}
	.note.warn {
		color: var(--warn-text);
	}
	.missing {
		display: grid;
		gap: 6px;
	}
	.missing-list {
		display: grid;
		gap: 1px;
		margin: 0;
		padding: 0 0 0 22px;
		list-style: none;
		font-size: 12.5px;
	}
	.missing-list li {
		display: grid;
		grid-template-columns: minmax(28px, auto) 1fr auto;
		gap: 10px;
		align-items: baseline;
		color: var(--text-2);
	}
	.missing-list .position,
	.missing-list .missing-detail {
		color: var(--text-3);
	}
	.missing-title {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.missing :global(.show-all) {
		padding-left: 16px;
	}
	.note.warn :global(svg) {
		color: var(--warn);
	}
	.toolbar {
		display: flex;
		align-items: center;
		gap: 14px;
		flex-wrap: wrap;
		padding-top: 4px;
		font-size: 12.5px;
		color: var(--text-3);
	}
	.toolbar b {
		color: var(--text);
	}
	.toolbar span {
		margin-right: auto;
	}
	.link {
		color: var(--accent);
		font-size: 12.5px;
	}
	.link:hover {
		text-decoration: underline;
	}
	.group {
		display: grid;
		gap: 2px;
	}
	.group.more {
		padding-top: 6px;
	}
	h4 {
		margin: 6px 0 4px;
		font-size: 11.5px;
	}
	.track {
		display: grid;
		gap: 2px;
		padding: 4px 0;
	}
	.track + .track {
		border-top: 1px solid var(--border);
	}
	.track-head {
		display: flex;
		align-items: baseline;
		gap: 8px;
		padding: 2px 8px;
		font-size: 13px;
		font-weight: 580;
		min-width: 0;
	}
	.pos {
		flex: none;
		min-width: 22px;
		color: var(--text-3);
		font-weight: 500;
	}
	.via {
		flex: none;
		font-size: 11.5px;
		font-weight: 500;
		color: var(--text-3);
	}
	.sugg {
		display: grid;
		grid-template-columns: auto minmax(110px, 170px) minmax(0, 1fr) auto;
		align-items: center;
		gap: 10px;
		padding: 5px 8px;
		border-radius: min(9px, var(--max-radius));
		font-size: 13px;
		cursor: pointer;
		transition: background 140ms;
	}
	.sugg:hover {
		background: color-mix(in oklab, var(--accent) 8%, transparent);
	}
	.kind {
		color: var(--text-2);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.diff {
		display: flex;
		align-items: center;
		gap: 7px;
		min-width: 0;
		color: var(--text-3);
	}
	.diff :global(svg) {
		flex: none;
	}
	.was {
		flex: 0 1 auto;
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.was.empty {
		font-style: italic;
		flex: none;
	}
	s.was {
		text-decoration-color: color-mix(in oklab, var(--text-3) 70%, transparent);
	}
	.now {
		flex: 0 1 auto;
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		color: var(--text-2);
		transition: color 140ms;
	}
	.on .now {
		color: var(--text);
		font-weight: 560;
	}
	.change .now {
		color: color-mix(in oklab, var(--warn) 70%, var(--text-2));
	}
	.on.change .now {
		color: var(--warn);
	}
	/* A hidden copy of the value sizes the input to its text. */
	.grow {
		display: inline-grid;
		min-width: 6ch;
	}
	.grow::after,
	.grow input {
		grid-area: 1 / 1;
		min-width: 0;
		padding: 1px 5px;
		border: 1px solid transparent;
	}
	.grow::after {
		content: attr(data-value) ' ';
		overflow: hidden;
		white-space: pre;
		visibility: hidden;
	}
	.grow input {
		width: 100%;
		height: 100%;
		margin: 0;
		border-radius: min(6px, var(--max-radius));
		background: none;
		outline: none;
		text-overflow: ellipsis;
		cursor: text;
		transition:
			border-color 140ms,
			background 140ms;
	}
	.grow input:hover {
		border-color: var(--border-strong);
	}
	.grow input:focus {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		background: var(--surface);
	}
	.grow input::placeholder {
		color: var(--text-3);
		font-weight: 400;
	}
	.per-track {
		display: grid;
		gap: 2px;
		/* Under the tag's name, clear of the checkbox. */
		margin: 0 0 4px 36px;
		padding-left: 10px;
		border-left: 1px solid var(--border);
	}
	.track-value {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr) minmax(0, 1.6fr);
		align-items: center;
		gap: 8px;
		padding: 1px 8px 1px 0;
		font-size: 12.5px;
	}
	.track-value .track-title {
		color: var(--text-2);
		font-weight: 450;
	}
	.mono {
		font-family: var(--mono);
		font-size: 12px;
	}
	.roman {
		display: grid;
		flex: none;
		color: var(--accent);
	}
	.script {
		display: flex;
		align-items: center;
		gap: 12px;
		flex-wrap: wrap;
	}
	.script-note {
		flex: 1 1 240px;
		font-size: 12.5px;
		color: var(--text-3);
	}
	.others {
		flex: none;
		display: inline-flex;
		align-items: center;
		gap: 3px;
		padding: 1px 6px;
		border-radius: var(--max-radius);
		font-size: 11px;
		color: var(--text-3);
		background: var(--surface-hover);
		transition:
			color 140ms,
			background 140ms;
	}
	.others:hover,
	.others[aria-expanded='true'] {
		color: var(--text);
		background: color-mix(in oklab, var(--accent) 18%, transparent);
	}
	.thumb {
		flex: none;
		display: grid;
		width: 48px;
		height: 48px;
		border-radius: min(7px, var(--max-radius));
		overflow: hidden;
		background: var(--surface);
		box-shadow: 0 0 0 1px var(--border);
		cursor: zoom-in;
		transition:
			box-shadow 140ms,
			transform 140ms var(--ease-out);
	}
	.thumb:hover {
		box-shadow: 0 0 0 1px var(--border-strong);
		transform: scale(1.04);
	}
	.thumb img {
		width: 100%;
		height: 100%;
		object-fit: cover;
	}
	.fetching {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 12.5px;
	}
	.art-error {
		font-size: 12.5px;
		color: var(--danger);
	}
	.chev {
		display: grid;
		transition: transform 220ms var(--ease-out);
	}
	.chev.open {
		transform: rotate(180deg);
	}
	.scope {
		font-size: 11.5px;
		color: var(--text-3);
		white-space: nowrap;
	}
	.agree {
		display: flex;
		align-items: center;
		gap: 7px;
		margin: 0;
		font-size: 13px;
		color: var(--success);
	}

	@media (max-width: 640px) {
		/* The buttons go under the release, which gets the width. */
		.suggest-head {
			flex-wrap: wrap;
		}
		.head-main {
			flex-basis: calc(100% - 46px);
		}
		.head-actions {
			margin-left: 46px;
		}
		.head-actions:empty {
			display: none;
		}
		/* What the tag is now on a line of its own, in full, then what it'd be. */
		.diff {
			flex-wrap: wrap;
			row-gap: 2px;
		}
		.was {
			flex-basis: 100%;
			white-space: normal;
			overflow-wrap: anywhere;
		}
		/* The album's cover keeps its size beside it. */
		.thumb + .was {
			flex-basis: calc(100% - 48px - 7px);
		}
		/* The rest of the second line, beside the arrow. */
		.now {
			flex: 1 1 0;
		}
		.sugg {
			grid-template-columns: auto minmax(0, 1fr);
		}
		.diff {
			grid-column: 2;
		}
		.scope {
			display: none;
		}
		.per-track {
			margin-left: 8px;
		}
		.track-value {
			grid-template-columns: auto minmax(0, 1fr);
		}
		.track-value .diff {
			grid-column: 2;
		}
	}
</style>
