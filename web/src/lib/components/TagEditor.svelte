<script lang="ts">
	import FolderInput from '@lucide/svelte/icons/folder-input';
	import Undo2 from '@lucide/svelte/icons/undo-2';
	import Check from '@lucide/svelte/icons/check';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import { onDestroy, untrack } from 'svelte';
	import { slide } from 'svelte/transition';
	import { SvelteSet } from 'svelte/reactivity';
	import {
		api,
		TagConflict,
		type AlbumDetail,
		type AlbumTags,
		type ImportEdits,
		type TagWriteResult
	} from '#lib/api.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import { toast } from '#lib/toast.svelte.ts';
	import { undoAction } from '#lib/undo-saves.ts';
	import {
		ALBUM_CORE,
		CORE,
		MULTILINE,
		NUMERIC,
		TRACK_CORE,
		changeCount,
		changed,
		edits,
		invalid,
		kindsIn,
		otherTags,
		setAll,
		shared,
		valueOf,
		type Values
	} from '#lib/tag-form.ts';
	import AutocompleteInput from './AutocompleteInput.svelte';
	import Listbox from './Listbox.svelte';
	import ShowAll from './ShowAll.svelte';

	interface Props {
		detail: AlbumDetail;
		/** A save, answered; `id` is the album's id as it was. */
		onsaved: (result: TagWriteResult, id: string) => void;
		oncancel: () => void;
		/**
		 * Inbox albums, which are read-only (no Save): import with the
		 * current edits applied to the Library copy.
		 */
		onimport?: (edits: ImportEdits) => void;
		/** Hears whether there are edits that weren't sent, and whether some are being saved. */
		ondraft?: (unsaved: boolean, saving: boolean) => void;
		/** The album changed elsewhere since `detail`: the edits can't be saved. */
		outdated?: boolean;
		/**
		 * A save was refused, as the album changed elsewhere since `detail`. `now` is the
		 * album as it is now (null when it's gone), and `id` the album's id as it was.
		 */
		onrefused?: (now: AlbumDetail | null, id: string) => void;
		/** Read the album again: it changed while its tags were read, perhaps. */
		onreload?: () => void;
		/** Distinct values currently used in the Library for each custom tag. */
		customTagValues?: Record<string, string[]>;
		/** Show tracks hidden by Library setup's hide-tracks rules in per-track rows. */
		showHidden?: boolean;
		/** Toggle showing hidden tracks in this album sheet. */
		ontogglehidden?: () => void;
	}
	let {
		detail,
		onsaved,
		oncancel,
		onimport,
		ondraft,
		outdated = false,
		customTagValues = {},
		showHidden = false,
		ontogglehidden,
		onrefused,
		onreload
	}: Props = $props();

	/** The editor's own names for the fields up front. */
	const LABEL: Record<string, string> = {
		album: 'Album',
		album_artist: 'Album artist',
		date: 'Date',
		genre: 'Genre',
		track_number: '#',
		disc_number: 'Disc',
		title: 'Title',
		artist: 'Artist'
	};
	const label = (kind: string) => LABEL[kind] ?? setup.label(kind);
	/**
	 * The album's collection is picked from Library setup's (see
	 * CustomTagsSetup), never typed; an Inbox album's in the import dialog.
	 */
	const COLLECTION = 'collection';
	let albumCustom = $derived(
		setup.saved.custom_tags.filter((c) => c.scope === 'album').map((c) => c.id)
	);
	let trackCustom = $derived(
		setup.saved.custom_tags.filter((c) => c.scope === 'track').map((c) => c.id)
	);
	let upfrontAlbum = $derived([...ALBUM_CORE, ...albumCustom]);
	let upfrontAll = $derived([...CORE, ...albumCustom, ...trackCustom]);
	const WIDE = new Set(['album', 'album_artist']);

	// Those of the album whose tags it shows, which a newer one's replace once read.
	// svelte-ignore state_referenced_locally
	let tracks = $state(detail.tracks);
	let ids = $derived(tracks.map((t) => t.id));
	let hiddenCount = $derived(tracks.filter((t) => t.hidden).length);
	let shownTracks = $derived(showHidden ? tracks : tracks.filter((t) => !t.hidden));

	let failed = $state<string | null>(null);
	let base = $state<Values>({});
	let form = $state<Values>({});
	let other = $state<AlbumTags['tracks']>([]);
	/** Kinds added with "Add a tag", shown though no track has them yet. */
	const added = new SvelteSet<string>();
	/** Album-wide fields opened to edit each track's value. */
	const perTrack = new SvelteSet<string>();
	/** Show all tags is open. */
	let allTags = $state(false);
	/** The values being saved. */
	let sent = $state.raw<Values | null>(null);
	/**
	 * The album whose values the form holds: Save and Import wait while a newer one's
	 * tags are read, as the form's tracks are still the older's.
	 */
	let showing = $state.raw<AlbumDetail | null>(null);
	let loading = $derived(!showing && !failed);
	/** Reads started: only the latest one's answer counts. */
	let reads = 0;

	/**
	 * Read the tags of `detail`. Another version of the album (as saved here, say) is read
	 * in place: what's shown stays until the new values replace it, and edits stay on top.
	 */
	async function load() {
		const read = ++reads;
		failed = null;
		const shown = detail;
		try {
			const [tags] = await Promise.all([api.albumTags(shown.id), setup.load()]);
			// A later read (of a newer version, say) answers instead.
			if (read !== reads) return;
			// The tag list always has kinds once it's loaded.
			if (!setup.kinds.length) {
				failed = 'Could not load tag catalog.';
				return;
			}
			// Tracks and values from another version than the one shown (and
			// saved against) can't be paired.
			if (tags.version !== shown.version) {
				failed = 'This album was modified while loading its tags. Try again to reload.';
				return;
			}
			const upfront = [...CORE, ...setup.saved.custom_tags.map((c) => c.id)];
			const values: Values = {};
			for (const t of shown.tracks) {
				const read = tags.tracks.find((x) => x.id === t.id)?.values ?? {};
				// Every field up front exists on every track, so inputs can bind to it.
				values[t.id] = { ...Object.fromEntries(upfront.map((k) => [k, ''])), ...read };
			}
			const typed = edits(form, base, ids);
			tracks = shown.tracks;
			base = structuredClone(values);
			form = values;
			let gone = 0;
			for (const [id, fields] of Object.entries(typed))
				if (form[+id]) Object.assign(form[+id], fields);
				else gone++;
			other = tags.tracks;
			showing = shown;
			// A track the save moved to another album (a new genre, say).
			if (gone)
				toast(
					`Edits made to ${gone === 1 ? '1 track' : `${gone} tracks`} moved to another album by the save couldn't be kept.`,
					'error',
					8000
				);
		} catch (e) {
			if (read === reads) failed = (e as Error).message;
		}
	}
	$effect(() => {
		void detail;
		untrack(load);
	});
	/** The album may have changed since, too. */
	function retry() {
		onreload?.();
		load();
	}

	const anyChanged = (kind: string) => ids.some((id) => changed(form, base, id, kind));
	const wrong = (id: number, kind: string) =>
		changed(form, base, id, kind) && invalid(kind, valueOf(form, id, kind));
	/** How the field for `kind` on the tracks `of` looks. */
	const marks = (kind: string, of: number[]) => ({
		changed: of.some((id) => changed(form, base, id, kind)),
		invalid: of.some((id) => wrong(id, kind))
	});

	let changes = $derived(changeCount(form, base, ids));
	let errors = $derived(ids.some((id) => Object.keys(form[id] ?? {}).some((k) => wrong(id, k))));

	/** The other kinds the album has, or was given, in catalog order. */
	let extra = $derived.by(() => {
		const present = kindsIn(base, form);
		const all = setup.kinds.length ? setup.kinds.map((k) => k.id) : [...present].sort();
		return all.filter(
			(k) => !upfrontAll.includes(k) && k !== COLLECTION && (present.has(k) || added.has(k))
		);
	});
	let extraGroups = $derived(
		setup.groups
			.map((g) => ({
				...g,
				kinds: extra.filter((k) => setup.kinds.find((x) => x.id === k)?.group === g.id)
			}))
			.filter((g) => g.kinds.length)
	);
	let extraChanged = $derived(extra.filter(anyChanged).length);
	/** Kinds "Add a tag" offers: those not shown, that can be typed. */
	let addable = $derived(
		setup.groups
			.map((g) => ({
				...g,
				kinds: setup.kinds.filter(
					(k) =>
						k.group === g.id &&
						!upfrontAll.includes(k.id) &&
						k.id !== COLLECTION &&
						!extra.includes(k.id) &&
						!setup.notEditable.includes(k.id)
				)
			}))
			.filter((g) => g.kinds.length)
	);
	let others = $derived(otherTags(other));
	/**
	 * A Library album's collections to pick from: Library setup's, and any
	 * its tracks are in or are to be put in (one removed from setup since).
	 */
	let collections = $derived(
		onimport
			? []
			: [
					...new Set([
						...setup.saved.collections,
						...ids.flatMap((id) => [valueOf(base, id, COLLECTION), valueOf(form, id, COLLECTION)])
					])
				].filter(Boolean)
	);
	/**
	 * Every track goes in the collection; None ('') takes them out of theirs;
	 * null ("Differs per track") keeps each one's.
	 */
	function setCollection(value: string | null) {
		for (const id of ids) (form[id] ??= {})[COLLECTION] = value ?? valueOf(base, id, COLLECTION);
	}

	function addKind(kind: string) {
		if (!kind) return;
		added.add(kind);
		requestAnimationFrame(() =>
			document.querySelector<HTMLElement>(`[data-kind="${kind}"] .all`)?.focus()
		);
	}

	$effect(() => ondraft?.(changeCount(form, sent ?? base, ids) > 0, sent !== null));
	onDestroy(() => ondraft?.(false, false));

	/** What an album-wide field says when it shows no single value. */
	function placeholder(kind: string): string {
		const now = shared(form, ids, kind);
		if (now === '' && ids.some((id) => valueOf(base, id, kind) !== '') && anyChanged(kind))
			return 'Cleared on all tracks';
		if (now !== null) return '';
		return ids.some((id) => changed(form, base, id, kind))
			? 'Differs per track'
			: 'Mixed (leave blank to keep)';
	}

	export function revert() {
		form = structuredClone($state.snapshot(base));
		added.clear();
	}

	async function save() {
		// The album as saved: once answered, `detail` may be another's (the sheet
		// closed, and another album opened).
		const album = detail;
		const id = album.id;
		// Edits typed while it's saved stay edits.
		const values = (sent = $state.snapshot(form));
		try {
			const result = await api.writeTags(id, {
				kinds: edits(values, base, ids),
				version: album.version,
				base_tracks: album.tracks.map(({ id, rel_path }) => ({ id, rel_path }))
			});
			const files = (n: number) => `${n} ${n === 1 ? 'file' : 'files'}`;
			// Named: another album's toast, with its own Undo, may still be up.
			const { title } = result.album ?? album;
			toast(
				`Saved tags to ${files(result.files_written)} of “${title}”` +
					(result.files_moved
						? ` and moved ${files(result.files_moved)} to match the folder structure`
						: ''),
				'success',
				8000,
				undoAction([result.save_id])
			);
			if (result.warning) toast(result.warning, 'error', 10000);
			// Saved: no longer a draft, while the album is reloaded with them.
			base = values;
			onsaved(result, id);
		} catch (e) {
			if (e instanceof TagConflict) {
				toast(
					e.album
						? 'Not saved: this album was modified elsewhere.'
						: 'Not saved: this album is no longer in the Library.',
					'error',
					8000
				);
				onrefused?.(e.album, id);
			} else toast((e as Error).message, 'error', 6000);
		} finally {
			sent = null;
		}
	}
</script>

<!-- The field for `kind`: one track's, or the album's, which sets every track's. -->
{#snippet input(id: number | null, kind: string, aria: string)}
	{const of = $derived(id === null ? ids : [id])}
	{const get = () => shared(form, of, kind) ?? ''}
	{const set = (v: string) => setAll(form, base, of, kind, v)}
	{const field = $derived({
		class: ['input', id === null && 'all', marks(kind, of)],
		readonly: setup.notEditable.includes(kind),
		placeholder: id === null ? placeholder(kind) : undefined,
		'aria-label': aria
	})}
	{#if MULTILINE.has(kind)}
		<textarea {...field} spellcheck="false" bind:value={get, set}></textarea>
	{:else}
		<AutocompleteInput
			{...field}
			options={customTagValues[kind] ?? []}
			inputmode={NUMERIC.has(kind) ? 'numeric' : undefined}
			bind:value={get, set}
		/>
	{/if}
{/snippet}

{#snippet toggle(kind: string)}
	<button
		type="button"
		class={['per-track', { open: perTrack.has(kind) }]}
		aria-expanded={perTrack.has(kind)}
		onclick={() => (perTrack.has(kind) ? perTrack.delete(kind) : perTrack.add(kind))}
	>
		<ChevronRight size={13} /> Per track
	</button>
{/snippet}

{#snippet tracksOf(kind: string)}
	<div class="track-values" transition:slide={{ duration: 200 }}>
		{#each shownTracks as t, i (t.id)}
			<label class={['track-value', { 'hidden-track': t.hidden }]}>
				<span class="which tabular" data-tip>
					<b>{t.track_no ?? i + 1}</b>
					{t.title || t.rel_path}
				</span>
				{@render input(t.id, kind, `${label(kind)}, track ${i + 1}`)}
			</label>
		{/each}
	</div>
{/snippet}

<div class="editor">
	{#if loading}
		<p class="status"><span class="spin"><LoaderCircle size={15} /></span> Loading tags…</p>
	{:else if failed}
		<p class="status failed">
			{failed}
			<button class="link" onclick={retry}>Try again</button>
		</p>
	{:else}
		<section>
			<h3 class="eyebrow">Album</h3>
			<div class="album-grid">
				{#each ALBUM_CORE as kind (kind)}
					<div class={['field', { wide: WIDE.has(kind) }]}>
						<span class="label">
							{label(kind)}{#if anyChanged(kind)}<i class="dot"></i>{/if}
							{@render toggle(kind)}
						</span>
						{@render input(null, kind, label(kind))}
					</div>
				{/each}
				{#if collections.length}
					{const value = $derived(shared(form, ids, COLLECTION))}
					<div class="field">
						<span class="label">
							Collection{#if anyChanged(COLLECTION)}<i class="dot"></i>{/if}
						</span>
						<Listbox
							class={marks(COLLECTION, ids)}
							label="Collection"
							{value}
							options={[
								...(value === null || shared(base, ids, COLLECTION) === null
									? [{ value: null, label: 'Differs per track' }]
									: []),
								{ value: '', label: 'None' },
								...collections.map((c) => ({ value: c, label: c }))
							]}
							onchoose={setCollection}
						/>
					</div>
				{/if}
				{#each albumCustom as kind (kind)}
					<div class="field">
						<span class="label">
							{label(kind)}{#if anyChanged(kind)}<i class="dot"></i>{/if}
							{@render toggle(kind)}
						</span>
						{@render input(null, kind, label(kind))}
					</div>
				{/each}
			</div>
			{#each upfrontAlbum.filter((k) => perTrack.has(k)) as kind (kind)}
				<div class="per-track-block" transition:slide={{ duration: 200 }}>
					<h4>{label(kind)}, per track</h4>
					{@render tracksOf(kind)}
				</div>
			{/each}
		</section>

		{#if trackCustom.length}
			<section>
				<h3 class="eyebrow">Custom track tags</h3>
				{#each trackCustom as kind (kind)}
					<div class="per-track-block">
						<h4>
							{label(kind)}{#if anyChanged(kind)}<i class="dot"></i>{/if}
						</h4>
						{@render tracksOf(kind)}
					</div>
				{/each}
			</section>
		{/if}

		<section>
			<div class="tracks-head">
				<h3 class="eyebrow">Tracks</h3>
				{#if hiddenCount > 0 && ontogglehidden}
					<button
						type="button"
						class="hidden-toggle"
						aria-pressed={showHidden}
						onclick={ontogglehidden}
					>
						{#if showHidden}
							<EyeOff size={13} /> Hide {hiddenCount} hidden
						{:else}
							<Eye size={13} /> Show {hiddenCount} hidden
						{/if}
					</button>
				{/if}
			</div>
			<div class="table" role="group" aria-label="Track tags">
				<div class="thead">
					{#each TRACK_CORE as kind (kind)}<span class="col-{kind}">
							{label(kind)}
						</span>{/each}
				</div>
				{#each shownTracks as t, i (t.id)}
					<div class={['tr', { 'hidden-track': t.hidden }]} style:--i={Math.min(i, 24)}>
						{#each TRACK_CORE as kind (kind)}
							<input
								class={['input cell', `col-${kind}`, marks(kind, [t.id])]}
								bind:value={form[t.id][kind]}
								aria-label="{label(kind)}, track {i + 1}"
								inputmode={NUMERIC.has(kind) ? 'numeric' : undefined}
								spellcheck="false"
							/>
						{/each}
					</div>
				{/each}
			</div>
		</section>

		<ShowAll
			label="Show all tags"
			count={extra.length + others.length}
			badge={extraChanged ? `${extraChanged} changed` : undefined}
			bind:open={allTags}
		>
			<div class="all-tags">
				{#each extraGroups as g (g.id)}
					<div class="group">
						<h4>{g.label}</h4>
						{#each g.kinds as kind (kind)}
							<div class="row" data-kind={kind}>
								<span class="label">
									{label(kind)}{#if anyChanged(kind)}<i class="dot"></i>{/if}
								</span>
								{@render input(null, kind, label(kind))}
								{#if tracks.length > 1}{@render toggle(kind)}{/if}
							</div>
							{#if perTrack.has(kind)}{@render tracksOf(kind)}{/if}
						{/each}
					</div>
				{/each}
				{#if addable.length}
					<label class="add">
						<span>Add a tag</span>
						<Listbox
							label="Add a tag"
							value=""
							options={[
								{ value: '', label: 'Choose a tag…', disabled: true },
								...addable.map((g) => ({
									label: g.label,
									options: g.kinds.map((k) => ({ value: k.id, label: k.label }))
								}))
							]}
							onchoose={addKind}
						/>
					</label>
				{/if}
				{#if others.length}
					<div class="group other">
						<h4>Other file tags</h4>
						<p class="note">
							Preserved on save, but read-only here (unrecognized tags, binary/described tags, and
							secondary tag blocks). Legacy TRACKNUM tags are removed when saving a track number.
						</p>
						<dl>
							{#each others as o (o.key)}
								<dt>{o.key}</dt>
								<dd>
									{#if o.values !== null}
										{#each o.values as v, n (n)}<span class="value">{v}</span>{/each}
									{:else}
										<details>
											<summary><ChevronRight size={13} /> Differs per track</summary>
											<ul>
												{#each o.tracks as t (t.id)}
													{const track = $derived(tracks.find((x) => x.id === t.id))}
													<li>
														<span class="which tabular">
															<b>{track?.track_no ?? '–'}</b>
															{track?.title ?? ''}
														</span>
														{#each t.values as v, n (n)}<span class="value">{v}</span>{/each}
													</li>
												{/each}
											</ul>
										</details>
									{/if}
								</dd>
							{/each}
						</dl>
					</div>
				{/if}
			</div>
		</ShowAll>
	{/if}

	<div class={['float-bar savebar', { dirty: changes > 0 }]}>
		<span class="summary tabular">
			{#if changes > 0}
				<b>{changes}</b>
				{changes === 1 ? 'change' : 'changes'}{onimport ? '' : ' unsaved'}
				{#if onimport}<span class="hint">· applied to Library copy on import</span>{/if}
			{:else}
				No changes
			{/if}
		</span>
		<div class="buttons">
			<button class="btn" onclick={changes ? revert : oncancel}>
				{#if changes}<Undo2 size={15} /> Revert{:else if onimport}Cancel{:else}Done{/if}
			</button>
			{#if !onimport}
				<button
					class="btn primary"
					onclick={save}
					disabled={changes === 0 || errors || sent !== null || outdated || showing !== detail}
				>
					{#if sent}<span class="spin"><LoaderCircle size={15} /></span>{:else}<Check
							size={15}
						/>{/if}
					Save
				</button>
			{/if}
			{#if onimport}
				<button
					class="btn primary"
					onclick={() => onimport(edits(form, base, ids))}
					disabled={errors || outdated || showing !== detail}
				>
					<FolderInput size={15} /> Import
				</button>
			{/if}
		</div>
	</div>
</div>

<style>
	.editor {
		display: grid;
		gap: 26px;
		padding: 4px 16px 0;
	}
	h3 {
		margin-bottom: 12px;
	}

	.album-grid {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 14px;
	}
	.field {
		display: grid;
		gap: 6px;
	}
	.field.wide {
		grid-column: span 2;
	}
	.label {
		display: flex;
		align-items: center;
		gap: 6px;
		font-size: 12.5px;
		font-weight: 550;
		color: var(--text-2);
	}
	.dot {
		width: 6px;
		height: 6px;
		border-radius: 999px;
		background: var(--accent);
	}
	.editor :global(.input)::placeholder {
		font-style: italic;
	}

	.table {
		display: grid;
		gap: 6px;
	}
	.thead,
	.tr {
		display: grid;
		grid-template-columns: 64px 64px minmax(0, 1.4fr) minmax(0, 1fr);
		gap: 8px;
	}
	.thead span {
		font-size: 12px;
		color: var(--text-3);
		padding: 0 12px;
	}
	.tr {
		animation: row-in 420ms var(--ease-out) both;
		animation-delay: calc(var(--i) * 18ms);
	}
	.tr.hidden-track,
	.track-value.hidden-track {
		opacity: 0.68;
	}
	.tr.hidden-track:focus-within,
	.track-value.hidden-track:focus-within {
		opacity: 1;
	}
	.tracks-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
	.hidden-toggle {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		padding: 3px 10px;
		border-radius: 999px;
		border: 1px solid var(--border);
		background: var(--surface);
		font-size: 12px;
		font-weight: 540;
		color: var(--text-2);
		transition:
			background 140ms,
			border-color 140ms,
			color 140ms;
	}
	.hidden-toggle:hover {
		background: var(--surface-hover);
		border-color: var(--border-strong);
		color: var(--text);
	}
	@keyframes row-in {
		from {
			opacity: 0;
			transform: translateY(6px);
		}
	}
	.cell {
		height: 36px;
		font-size: 14px;
	}
	.col-track_number,
	.col-disc_number {
		text-align: center;
	}

	.savebar {
		position: sticky;
		bottom: 16px;
		justify-content: space-between;
		gap: 16px;
		padding: 10px 10px 10px 18px;
		transition:
			border-color 240ms,
			box-shadow 240ms;
	}
	.savebar:not(.dirty) {
		border-color: var(--border);
		box-shadow: var(--shadow);
	}
	.summary {
		font-size: 13.5px;
		color: var(--text-2);
	}
	.hint {
		color: var(--text-3);
	}
	.summary b {
		display: inline-block;
		color: var(--accent);
	}
	.buttons {
		display: flex;
		gap: 8px;
	}

	/* Each track's value of a field. */
	.per-track {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		margin-left: auto;
		padding: 1px 6px 1px 2px;
		border-radius: 6px;
		font-size: 11.5px;
		font-weight: 550;
		color: var(--text-3);
		transition: color 140ms;
	}
	.per-track:hover {
		color: var(--text);
	}
	.per-track :global(svg) {
		transition: rotate 180ms var(--ease-out);
	}
	.per-track.open :global(svg) {
		rotate: 90deg;
	}
	.per-track-block {
		margin-top: 16px;
	}
	h4 {
		margin: 0 0 8px;
		font-size: 12.5px;
		font-weight: 600;
		color: var(--text-2);
	}
	.track-values {
		display: grid;
		gap: 6px;
		margin: 4px 0 12px;
	}
	.track-value {
		display: grid;
		grid-template-columns: minmax(0, 220px) minmax(0, 1fr);
		gap: 10px;
		align-items: center;
	}
	.which {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-size: 13px;
		color: var(--text-2);
	}
	.which b {
		display: inline-block;
		min-width: 1.6em;
		color: var(--text-3);
		font-weight: 500;
	}

	/* Show all tags. */
	.all-tags {
		display: grid;
		gap: 22px;
	}
	.group {
		display: grid;
		gap: 8px;
	}
	.row {
		display: grid;
		grid-template-columns: minmax(0, 200px) minmax(0, 1fr) auto;
		gap: 10px;
		align-items: center;
	}
	.row .label {
		min-width: 0;
	}
	.add {
		display: flex;
		align-items: center;
		gap: 10px;
		font-size: 13px;
		color: var(--text-2);
		--listbox-width: auto;
		--listbox-height: 36px;
	}
	.other .note {
		margin: 0;
		font-size: 12.5px;
		color: var(--text-3);
	}
	.other dl {
		display: grid;
		grid-template-columns: minmax(0, 220px) minmax(0, 1fr);
		gap: 6px 12px;
		margin: 4px 0 0;
		font-size: 13px;
	}
	.other dt {
		font-family: var(--mono);
		font-size: 12px;
		color: var(--text-2);
		overflow-wrap: anywhere;
	}
	.other dd {
		margin: 0;
		color: var(--text-2);
		overflow-wrap: anywhere;
		white-space: pre-wrap;
	}
	.other summary {
		color: var(--text-3);
	}
	/* A key held several times: each value on its own line. */
	.other .value {
		display: block;
	}
	.other ul {
		margin: 6px 0 0;
		padding: 0;
		list-style: none;
		display: grid;
		gap: 4px;
	}
	.status {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 8px 0;
		color: var(--text-2);
		font-size: 13.5px;
	}
	.status.failed {
		color: var(--warn-text);
	}
	.link {
		color: var(--accent);
		font-weight: 600;
	}

	@media (max-width: 760px) {
		.album-grid {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
		.thead,
		.tr {
			grid-template-columns: 44px 44px minmax(0, 1fr);
			row-gap: 4px;
		}
		/* Under the title, and closer to it than to the next track. */
		.col-artist {
			grid-column: 3;
		}
		.table {
			gap: 14px;
		}
		.row,
		.track-value,
		.other dl {
			grid-template-columns: minmax(0, 1fr);
		}
	}
	/* Phones: a sheet along the bottom edge, summary and buttons on their own rows. */
	@media (max-width: 600px) {
		.savebar {
			bottom: 0;
			flex-wrap: wrap;
			justify-content: flex-end;
			/* Bleed past .editor's 16px and AlbumDetail's phone .body 4px to the sheet's edges. */
			margin: 0 -20px;
			padding: 10px 16px;
		}
		.summary {
			flex: 1 1 100%;
			padding-left: 4px;
		}
	}
</style>
