<script lang="ts">
	import { onDestroy } from 'svelte';
	import { SvelteMap } from 'svelte/reactivity';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import FolderTree from '@lucide/svelte/icons/folder-tree';
	import { api, type Album, type AlbumTags } from '#lib/api.ts';
	import { discardTagEdits } from '#lib/ask.svelte.ts';
	import { count, plural } from '#lib/format.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import { BATCH_KINDS, tally, type BatchSet, type SaveJob } from '#lib/tag-batch.svelte.ts';
	import AlbumThumb from './AlbumThumb.svelte';
	import AutocompleteInput from './AutocompleteInput.svelte';
	import Dialog from './Dialog.svelte';
	import Listbox from './Listbox.svelte';

	interface Props {
		/** The albums to edit, in the grid's order. */
		albums: Album[];
		/** Values to suggest for the text fields, by tag: those already in the Library. */
		suggestions: Record<string, string[]>;
		onsave: (jobs: SaveJob[]) => void;
		onclose: () => void;
	}
	let { albums, suggestions, onsave, onclose }: Props = $props();

	/** The tags with a field: the built-in ones, then the custom ones an album has as a whole. */
	const kinds = [
		...BATCH_KINDS,
		...setup.saved.custom_tags.filter((c) => c.scope === 'album').map((c) => c.id)
	];
	const COVERS = 8;
	/** For the fields' ids: two dialogs are up at once while one closes and the next opens. */
	const uid = $props.id();

	/** Each album's tags as read when the dialog opened: the saves are made on these. */
	const read = new SvelteMap<string, AlbumTags>();
	let unread = $state(0);
	let reading = $state(true);

	// Set once the albums are read, by tag.
	/** What each field started with: the value every album shares, or nothing when they differ. */
	let start = $state<Record<string, string | null>>({});
	/** What each field holds. Collection null: Keep each album's. */
	let values = $state<Record<string, string | null>>({});
	/** Not every album has the same value (or one couldn't be read). */
	let mixed = $state<Record<string, boolean>>({});

	let counts = $derived(Object.fromEntries(kinds.map((k) => [k, tally([...read.values()], k)])));

	/** Closed: no more albums are read. */
	let closed = false;
	onDestroy(() => (closed = true));

	async function readAll() {
		// A few at a time: each is a local read of the album's files.
		let next = 0;
		const worker = async () => {
			while (!closed && next < albums.length) {
				const album = albums[next++];
				try {
					read.set(album.id, await api.albumTags(album.id));
				} catch {
					unread++;
				}
			}
		};
		await Promise.all(Array.from({ length: Math.min(4, albums.length) }, worker));
		if (closed) return;
		for (const kind of kinds) {
			const found = counts[kind];
			const shared = !unread && found.length === 1 ? found[0].value : null;
			mixed[kind] = shared === null;
			start[kind] = values[kind] = shared ?? (kind === 'collection' ? null : '');
		}
		reading = false;
	}
	readAll();

	/** A field's value as saving writes it. */
	const typed = (kind: string) => values[kind]?.trim();
	/** Whether the field was changed: a mixed text field left empty keeps each album's own. */
	const changed = (kind: string) =>
		typed(kind) !== start[kind]?.trim() && !(mixed[kind] && kind !== 'collection' && !typed(kind));
	/** Emptied (or None), though Library setup needs it. */
	const emptied = (kind: string) => changed(kind) && !typed(kind) && setup.needs(kind);

	let edited = $derived(kinds.filter(changed));
	let blocked = $derived(kinds.some(emptied));
	/** Tags in the folder structure: changing them moves files. */
	let moving = $derived(
		edited.filter((k) => setup.structureUses.includes(k)).map((k) => setup.label(k))
	);

	/** The collections to pick from: Library setup's, then any a track is in. */
	let choices = $derived([
		...new Set([
			...setup.saved.collections,
			...[...read.values()].flatMap((tags) =>
				tags.tracks.map((t) => t.values.collection).filter(Boolean)
			)
		])
	]);

	/** A value as the counts name it. */
	function named(kind: string, value: string | null) {
		if (value === null) return 'tracks differ';
		if (value === '') return kind === 'collection' ? 'None' : 'empty';
		return value;
	}
	function summary(kind: string) {
		const all = counts[kind].map((c) => `${named(kind, c.value)} ${count(c.albums)}`);
		return {
			shown: all.slice(0, 3).join(' · '),
			more: all.length - 3,
			rest: all.slice(3).join(' · ')
		};
	}

	function save() {
		// Once: a second click (or Ctrl+Enter) while it closes would send the batch again.
		if (closed || reading || !edited.length || blocked) return;
		const set: BatchSet = {};
		for (const kind of edited) set[kind] = typed(kind) ?? '';
		closed = true;
		onsave(albums.map((album) => ({ album, set, tags: read.get(album.id) ?? null })));
	}

	async function cancel() {
		if (edited.length && !(await discardTagEdits())) return;
		// No more reads, though it takes a moment to close.
		closed = true;
		onclose();
	}

	function onkeydown(e: KeyboardEvent) {
		if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
			e.preventDefault();
			save();
		}
	}
</script>

<Dialog width={560} onclose={cancel} aria-labelledby="{uid}-title" {onkeydown}>
	<header>
		<p class="eyebrow">Edit tags</p>
		<h2 id="{uid}-title">
			{plural(albums.length, 'album')}
		</h2>
		<div class="covers" aria-hidden="true">
			{#each albums.slice(0, COVERS) as album (album.id)}
				<span data-tip={album.title}><AlbumThumb {album} size={36} /></span>
			{/each}
			{#if albums.length > COVERS}<span class="more tabular">
					+{count(albums.length - COVERS)}
				</span>{/if}
		</div>
	</header>

	<div class="body">
		{#if reading}
			<p class="status">
				<span class="spin"><LoaderCircle size={15} /></span>
				Reading {plural(albums.length, 'album')}…
			</p>
		{:else}
			{#if unread}
				<p class="status warn">
					{plural(unread, "album's", "albums'")} tags couldn't be read. They aren't counted below, and
					saving tries them again.
				</p>
			{/if}
			<div class="fields">
				{#each kinds as kind (kind)}
					{const sum = $derived(summary(kind))}
					<div class="field">
						<label class="label" for="{uid}-{kind}">
							{setup.label(kind)}{#if changed(kind)}<i class="dot"></i>{/if}
						</label>
						{#if kind === 'collection'}
							<Listbox
								id="{uid}-{kind}"
								class={[changed(kind) && 'changed']}
								label={setup.label(kind)}
								value={values.collection}
								options={[
									...(mixed.collection ? [{ value: null, label: 'Keep existing' }] : []),
									{ value: '', label: 'None' },
									...choices.map((c) => ({ value: c, label: c }))
								]}
								onchoose={(v) => (values.collection = v)}
								invalid={emptied(kind)}
							/>
						{:else}
							<AutocompleteInput
								id="{uid}-{kind}"
								class={{ changed: changed(kind), invalid: emptied(kind) }}
								bind:value={() => values[kind] ?? '', (v) => (values[kind] = v)}
								options={suggestions[kind]}
								placeholder={mixed[kind] ? 'Tracks differ (leave blank to keep)' : ''}
							/>
						{/if}
						{#if emptied(kind)}
							<span class="note error">
								{setup.label(kind)} is required by Library setup and can't be {kind === 'collection'
									? 'None'
									: 'empty'}.
							</span>
						{:else if sum.more > 0}
							<details class="note tabular">
								<summary>
									<ChevronRight size={13} />
									{changed(kind) ? 'Was ' : ''}{sum.shown} · +{count(sum.more)} more
								</summary>
								{sum.rest}
							</details>
						{:else if sum.shown}
							<span class="note tabular">{changed(kind) ? 'Was ' : ''}{sum.shown}</span>
						{/if}
					</div>
				{/each}
			</div>
		{/if}
	</div>

	<footer>
		<p class="moves icon-line">
			{#if moving.length}
				<FolderTree size={14} />
				<span>
					{moving.join(' and ')}
					{moving.length === 1 ? 'is' : 'are'} used in the folder structure; saving may move albums.
				</span>
			{/if}
		</p>
		<div class="buttons">
			<button class="btn" onclick={cancel}>Cancel</button>
			<button
				class="btn primary"
				onclick={save}
				disabled={reading || !edited.length || blocked}
				data-tip="Ctrl+Enter"
			>
				Save {plural(albums.length, 'album')}
			</button>
		</div>
	</footer>
</Dialog>

<style>
	header {
		padding: 22px 24px 8px;
	}
	h2 {
		margin: 2px 0 0;
		font-size: 22px;
		letter-spacing: -0.02em;
	}
	.covers {
		display: flex;
		align-items: center;
		gap: 6px;
		margin-top: 14px;
		min-width: 0;
		overflow: hidden;
	}
	.more {
		flex: none;
		font-size: 12.5px;
		color: var(--text-2);
		padding-left: 4px;
	}
	.body {
		padding: 12px 24px 18px;
	}
	.status {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 0 0 14px;
		color: var(--text-2);
	}
	.status.warn {
		color: var(--warn);
		font-size: 13px;
	}
	.fields {
		display: grid;
		gap: 16px;
	}
	.field {
		display: grid;
		gap: 6px;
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
		border-radius: var(--max-radius);
		background: var(--accent);
	}
	.fields :global(.input)::placeholder {
		font-style: italic;
	}
	.note {
		font-size: 12.5px;
		color: var(--text-3);
		overflow-wrap: anywhere;
	}
	summary:hover {
		color: var(--text-2);
	}
	.note.error {
		color: var(--danger);
	}
	footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 14px 20px;
		border-top: 1px solid var(--border);
	}
	.moves {
		font-size: 12.5px;
		color: var(--text-2);
	}
	.buttons {
		display: flex;
		gap: 8px;
		margin-left: auto;
		flex: none;
	}
	@media (max-width: 760px) {
		footer {
			flex-wrap: wrap;
		}
	}
</style>
