<script lang="ts">
	import { onDestroy } from 'svelte';
	import { fade, fly } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import { SvelteMap } from 'svelte/reactivity';
	import Disc3 from '@lucide/svelte/icons/disc-3';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import FolderTree from '@lucide/svelte/icons/folder-tree';
	import { api, coverUrl, type Album, type AlbumTags, type CustomTag } from '#lib/api.ts';
	import { count } from '#lib/format.ts';
	import { BATCH_KINDS, slim, tally, type BatchSet, type SaveJob } from '#lib/tag-batch.svelte.ts';
	import AutocompleteInput from './AutocompleteInput.svelte';
	import Listbox from './Listbox.svelte';

	interface Props {
		/** The albums to edit, in the grid's order. */
		albums: Album[];
		/** Library setup's collections. */
		collections: string[];
		/** Album-scoped custom tags configured in Library setup. */
		customTags?: CustomTag[];
		/** Distinct values currently used in the Library for each custom tag. */
		customTagValues?: Record<string, string[]>;
		/** Values to suggest for the text fields: those already in the Library. */
		suggestions: Record<'album_artist' | 'genre', string[]>;
		/** Library setup needs the tag (a required tag, or in the folder structure): it can't be emptied. */
		needed: (kind: string) => boolean;
		/** The tag is in the folder structure: changing it moves files. */
		moves: (kind: string) => boolean;
		onsave: (jobs: SaveJob[]) => void;
		onclose: () => void;
	}
	let {
		albums,
		collections,
		customTags = [],
		customTagValues = {},
		suggestions,
		needed,
		moves,
		onsave,
		onclose
	}: Props = $props();

	const BUILTIN_LABELS: Record<string, string> = {
		collection: 'Collection',
		album_artist: 'Album artist',
		genre: 'Genre'
	};
	const allKinds = $derived([...BATCH_KINDS, ...customTags.map((c) => c.id)]);
	const labelOf = (kind: string) =>
		BUILTIN_LABELS[kind] ?? customTags.find((c) => c.id === kind)?.label ?? kind;
	const COVERS = 8;
	/** For the fields' ids: two dialogs are up at once while one closes and the next opens. */
	const uid = $props.id();

	/** Each album's tags as read when the dialog opened: the saves are made on these. */
	const read = new SvelteMap<string, AlbumTags>();
	let unread = $state(0);
	let reading = $state(true);

	/** What each field holds: the value every album shares, or nothing when they differ. */
	let start = $state<Record<string, string | null>>({
		collection: null,
		album_artist: '',
		genre: ''
	});
	/** Collection null: Keep each album's. */
	let values = $state<Record<string, string | null>>({
		collection: null,
		album_artist: '',
		genre: ''
	});
	/** Not every album has the same value (or one couldn't be read). */
	let mixed = $state<Record<string, boolean>>({
		collection: true,
		album_artist: true,
		genre: true
	});

	let counts = $derived(
		Object.fromEntries(allKinds.map((k) => [k, tally([...read.values()], k)])) as Record<
			string,
			ReturnType<typeof tally>
		>
	);

	/** Closed: no more albums are read. */
	let closed = false;
	onDestroy(() => (closed = true));

	async function readAll() {
		const kinds = [...allKinds];
		for (const k of kinds) {
			if (!(k in start)) start[k] = k === 'collection' ? null : '';
			if (!(k in values)) values[k] = start[k];
			if (!(k in mixed)) mixed[k] = true;
		}
		// A few at a time: each is a local read of the album's files.
		let next = 0;
		const worker = async () => {
			while (!closed && next < albums.length) {
				const album = albums[next++];
				try {
					read.set(album.id, slim(await api.albumTags(album.id), kinds));
				} catch {
					unread++;
				}
			}
		};
		await Promise.all(Array.from({ length: Math.min(4, albums.length) }, worker));
		if (closed) return;
		for (const kind of kinds) {
			const found = tally([...read.values()], kind);
			const one = !unread && found.length === 1 && found[0].value !== null;
			mixed[kind] = !one;
			start[kind] = one ? found[0].value : kind === 'collection' ? null : '';
			values[kind] = start[kind];
		}
		reading = false;
	}
	readAll();

	/** A value as saving writes it: trimmed of white space as the daemon trims it (U+0085 too). */
	function clean(v: string | null) {
		// Each run of white space matched once (an unanchored `\s+$` retries along a long one).
		return (
			v?.replace(/\p{White_Space}+/gu, (space, at: number) =>
				at === 0 || at + space.length === v.length ? '' : space
			) ?? null
		);
	}
	/** Whether the field was changed: a mixed text field left empty keeps each album's own. */
	function changed(kind: string): boolean {
		const value = clean(values[kind] ?? null);
		if (value === clean(start[kind] ?? null)) return false;
		return !(mixed[kind] && kind !== 'collection' && !value);
	}
	/** Emptied (or None), though Library setup needs it. */
	const emptied = (kind: string) => changed(kind) && !clean(values[kind] ?? null) && needed(kind);

	let edited = $derived(allKinds.filter(changed));
	let blocked = $derived(allKinds.some(emptied));
	let moving = $derived(edited.filter(moves).map(labelOf));

	/** The collections to pick from: Library setup's, then any a track is in. */
	let choices = $derived([
		...new Set([
			...collections,
			...[...read.values()].flatMap((tags) =>
				tags.tracks.map((t) => t.values.collection).filter(Boolean)
			)
		])
	]);

	function fieldSuggestions(kind: string): string[] {
		if (kind === 'album_artist' || kind === 'genre') return suggestions[kind];
		const fromSelected = (counts[kind] ?? []).map((c) => c.value).filter((v): v is string => !!v);
		return [...new Set([...(customTagValues[kind] ?? []), ...fromSelected])];
	}

	/** A value as the counts name it. */
	function named(kind: string, value: string | null) {
		if (value === null) return 'varies within album';
		if (value === '') return kind === 'collection' ? 'None' : 'empty';
		return value;
	}
	function summary(kind: string) {
		const all = (counts[kind] ?? []).map((c) => `${named(kind, c.value)} ${count(c.albums)}`);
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
		for (const kind of edited) set[kind] = clean(values[kind]) ?? '';
		closed = true;
		onsave(albums.map((album) => ({ album, set, tags: read.get(album.id) ?? null })));
	}

	function cancel() {
		if (edited.length && !confirm('Discard these tag changes?')) return;
		// No more reads, though it takes a moment to close.
		closed = true;
		onclose();
	}

	function onkeydown(e: KeyboardEvent) {
		// Keys go to the dialog, not the page under it.
		if (e.key === 'Escape') {
			e.stopPropagation();
			cancel();
		} else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
			e.preventDefault();
			e.stopPropagation();
			save();
		}
	}

	let dialog = $state<HTMLElement>();
	$effect(() => dialog?.focus({ preventScroll: true }));
</script>

<div
	class="scrim"
	role="presentation"
	onclick={(e) => e.target === e.currentTarget && cancel()}
	{onkeydown}
	transition:fade={{ duration: 200 }}
>
	<div
		class="dialog"
		role="dialog"
		aria-modal="true"
		aria-labelledby="{uid}-title"
		tabindex="-1"
		bind:this={dialog}
		transition:fly={{ y: 24, duration: 360, easing: cubicOut }}
	>
		<header>
			<p class="eyebrow">Edit tags</p>
			<h2 id="{uid}-title">
				{count(albums.length)}
				{albums.length === 1 ? 'album' : 'albums'}
			</h2>
			<div class="covers" aria-hidden="true">
				{#each albums.slice(0, COVERS) as album (album.id)}
					<span class="art" title={album.title}>
						{#if album.has_cover}<img
								src={coverUrl(album, 256)}
								alt=""
								onerror={(e) => ((e.currentTarget as HTMLImageElement).hidden = true)}
							/>{:else}<Disc3 size={16} strokeWidth={1.4} />{/if}
					</span>
				{/each}
				{#if albums.length > COVERS}<span class="more tabular"
						>+{count(albums.length - COVERS)}</span
					>{/if}
			</div>
		</header>

		<div class="body">
			{#if reading}
				<p class="status">
					<span class="spin"><LoaderCircle size={15} /></span>
					Reading {count(albums.length)}
					{albums.length === 1 ? 'album' : 'albums'}…
				</p>
			{:else}
				{#if unread}
					<p class="status warn">
						{count(unread)}
						{unread === 1 ? "album's tags couldn't" : "albums' tags couldn't"} be read. They will be re-read
						on save and are excluded from the counts below.
					</p>
				{/if}
				<div class="fields">
					{#each allKinds as kind (kind)}
						{@const sum = summary(kind)}
						<div class="field" class:changed={changed(kind)} class:invalid={emptied(kind)}>
							<label class="label" for="{uid}-{kind}"
								>{labelOf(kind)}{#if changed(kind)}<i class="dot" in:fly={{ y: -4 }}
									></i>{/if}</label
							>
							{#if kind === 'collection'}
								<Listbox
									id="{uid}-{kind}"
									class={[changed(kind) && 'changed']}
									label={labelOf(kind)}
									value={values.collection}
									options={[
										...(mixed.collection ? [{ value: null, label: 'Keep existing' }] : []),
										{ value: '', label: 'None' },
										...choices.map((c) => ({ value: c, label: c }))
									]}
									onchoose={(v) => (values.collection = v)}
									invalid={emptied(kind)}
								/>
							{:else if kind === 'album_artist' || kind === 'genre'}
								<input
									id="{uid}-{kind}"
									bind:value={values[kind]}
									list="{uid}-{kind}-values"
									placeholder={mixed[kind] ? 'Mixed (leave blank to keep)' : ''}
									spellcheck="false"
									autocomplete="off"
								/>
								<datalist id="{uid}-{kind}-values">
									{#each fieldSuggestions(kind) as v (v)}<option value={v}></option>{/each}
								</datalist>
							{:else}
								<AutocompleteInput
									id="{uid}-{kind}"
									class={[
										'italic-placeholder',
										changed(kind) && 'changed',
										emptied(kind) && 'invalid'
									]
										.filter(Boolean)
										.join(' ')}
									bind:value={() => values[kind] ?? '', (v) => (values[kind] = v)}
									options={fieldSuggestions(kind)}
									placeholder={mixed[kind] ? 'Mixed (leave blank to keep)' : ''}
								/>
							{/if}
							{#if emptied(kind)}
								<span class="note error"
									>{labelOf(kind)} is required by Library setup and can't be {kind === 'collection'
										? 'None'
										: 'empty'}.</span
								>
							{:else if sum.more > 0}
								<details class="note tabular">
									<summary
										>{changed(kind) ? 'Was ' : ''}{sum.shown} · +{count(sum.more)} more</summary
									>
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
			<p class="moves">
				{#if moving.length}
					<FolderTree size={14} />
					<span
						>{moving.join(' and ')}
						{moving.length === 1 ? 'is' : 'are'} used in the folder structure; saving may move albums.</span
					>
				{/if}
			</p>
			<div class="buttons">
				<button class="btn" onclick={cancel}>Cancel</button>
				<button
					class="btn primary"
					onclick={save}
					disabled={reading || !edited.length || blocked}
					title="Save (Ctrl+Enter)"
				>
					Save {count(albums.length)}
					{albums.length === 1 ? 'album' : 'albums'}
				</button>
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
		grid-template-columns: minmax(0, 1fr);
		place-items: center;
		padding: 24px;
		background: rgb(0 0 0 / 0.5);
		backdrop-filter: blur(10px);
	}
	.dialog {
		width: min(560px, 100%);
		max-height: calc(100dvh - 48px);
		display: grid;
		/* A short window scrolls the dialog rather than squeeze its fields to nothing. */
		grid-template-rows: auto minmax(6rem, 1fr) auto;
		border-radius: 24px;
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / 0.75);
		overflow: hidden auto;
		outline: none;
	}
	header {
		padding: 22px 24px 8px;
	}
	.eyebrow {
		margin: 0;
		font-size: 12px;
		text-transform: uppercase;
		letter-spacing: 0.08em;
		color: var(--text-3);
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
	.art {
		flex: none;
		display: grid;
		place-items: center;
		width: 36px;
		height: 36px;
		border-radius: 8px;
		overflow: hidden;
		color: var(--text-3);
		background: var(--surface);
	}
	.art img {
		width: 100%;
		height: 100%;
		object-fit: cover;
	}
	.more {
		flex: none;
		font-size: 12.5px;
		color: var(--text-2);
		padding-left: 4px;
	}
	.body {
		padding: 12px 24px 18px;
		overflow-y: auto;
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
		--ac-height: 40px;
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
	input {
		width: 100%;
		height: 40px;
		padding: 0 12px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		outline: none;
		transition:
			border-color 160ms,
			background 160ms,
			box-shadow 200ms;
	}
	input::placeholder {
		color: var(--text-3);
		font-style: italic;
	}
	input:hover {
		border-color: var(--border-strong);
	}
	input:focus {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		background: var(--bg-raised);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	.changed input {
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 8%, var(--surface));
	}
	.invalid input {
		border-color: var(--danger);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--danger) 18%, transparent);
	}
	.note {
		font-size: 12.5px;
		color: var(--text-3);
		overflow-wrap: anywhere;
	}
	summary {
		cursor: pointer;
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
		display: flex;
		align-items: flex-start;
		gap: 6px;
		margin: 0;
		font-size: 12.5px;
		color: var(--text-2);
	}
	.moves :global(svg) {
		flex: none;
		margin-top: 2px;
	}
	.buttons {
		display: flex;
		gap: 8px;
		margin-left: auto;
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
			width: 100%;
			height: 100dvh;
			max-height: 100dvh;
			border-radius: 0;
		}
		footer {
			flex-wrap: wrap;
		}
	}
</style>
