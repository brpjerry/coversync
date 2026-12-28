<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import LibraryBig from '@lucide/svelte/icons/library-big';
	import type { BatchItem, ImportBatch } from '#lib/batch.svelte.ts';
	import { count } from '#lib/format.ts';
	import AlbumList from './AlbumList.svelte';
	import Dialog, { focus } from './Dialog.svelte';

	interface Props {
		batch: ImportBatch;
		/** Back to a failed album's dialog, in this batch. */
		onretry: (item: BatchItem) => void;
		/** Open an imported album in the Library. */
		onshow: (item: BatchItem) => void;
		onlibrary: () => void;
		ondone: () => void;
	}
	let { batch, onretry, onshow, onlibrary, ondone }: Props = $props();

	let totals = $derived(
		(['imported', 'importing', 'skipped', 'failed', 'waiting'] as const)
			.filter((status) => batch.count(status))
			.map((s) => `${count(batch.count(s))} ${s === 'waiting' ? 'not imported' : s}`)
			.join(' · ')
	);
</script>

<Dialog width={720} onclose={ondone} aria-labelledby="batch-title">
	<header>
		<h2 id="batch-title">
			{#if batch.count('importing')}
				Importing…
			{:else}
				Imported {count(batch.count('imported'))} of {count(batch.items.length)}
				{batch.items.length === 1 ? 'album' : 'albums'}
			{/if}
		</h2>
		<p class="tabular">{totals}</p>
	</header>
	<AlbumList items={batch.items} status={(item) => item.status}>
		{#snippet line(item)}
			{#if item.status === 'imported'}
				<Check size={13} /> {item.dest}
			{:else if item.status === 'importing'}
				<span class="spin"><LoaderCircle size={13} /></span> Importing…
			{:else if item.status === 'failed'}
				<TriangleAlert size={13} /> {item.error}
			{:else if item.status === 'skipped'}
				Skipped (kept in Inbox)
			{:else}
				Not imported
			{/if}
		{/snippet}
		{#snippet action(item)}
			{#if item.status === 'imported'}
				<button class="btn" onclick={() => onshow(item)}>Show</button>
			{:else if item.status === 'failed'}
				<button class="btn" onclick={() => onretry(item)}>Retry</button>
			{/if}
		{/snippet}
	</AlbumList>
	<footer>
		<button class="btn" onclick={onlibrary}><LibraryBig size={15} /> Show in Library</button>
		<button class="btn primary" onclick={ondone} {@attach focus}>Done</button>
	</footer>
</Dialog>

<style>
	header {
		padding: 22px 24px 12px;
	}
	h2 {
		margin: 0;
		font-size: 22px;
		letter-spacing: -0.02em;
	}
	header p {
		margin: 4px 0 0;
		color: var(--text-2);
	}
	footer {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		padding: 14px 20px;
		border-top: 1px solid var(--border);
	}
</style>
