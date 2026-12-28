<script lang="ts">
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import SquareCheck from '@lucide/svelte/icons/square-check';
	import { count } from '#lib/format.ts';
	import type { SaveItem } from '#lib/tag-batch.svelte.ts';
	import AlbumList from './AlbumList.svelte';
	import Dialog, { focus } from './Dialog.svelte';

	interface Props {
		/** The albums whose saves failed, or went wrong (files not moved). */
		items: SaveItem[];
		/** Select these albums (those still in the Library), to try again. */
		onselect?: () => void;
		ondone: () => void;
	}
	let { items, onselect, ondone }: Props = $props();
	const uid = $props.id();
</script>

<Dialog width={640} onclose={ondone} aria-labelledby="{uid}-title">
	<header>
		<h2 id="{uid}-title">
			{count(items.length)}
			{items.length === 1 ? 'album needs' : 'albums need'} attention
		</h2>
	</header>
	<AlbumList {items} status={() => 'failed'}>
		{#snippet line(item)}<TriangleAlert size={13} /> {item.problem}{/snippet}
	</AlbumList>
	<footer>
		{#if onselect}
			<button class="btn" onclick={onselect}><SquareCheck size={15} /> Select these</button>
		{/if}
		<button class="btn primary" onclick={ondone} {@attach focus}>Done</button>
	</footer>
</Dialog>

<style>
	header {
		padding: 22px 24px 12px;
	}
	h2 {
		margin: 0;
		font-size: 20px;
		letter-spacing: -0.02em;
	}
	footer {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		padding: 14px 20px;
		border-top: 1px solid var(--border);
	}
</style>
