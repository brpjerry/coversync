<script lang="ts" generics="T extends { album: Album }">
	// How it went for several albums: the part of a dialog that scrolls.
	import type { Snippet } from 'svelte';
	import type { Album } from '#lib/api.ts';
	import type { BatchStatus } from '#lib/batch.svelte.ts';
	import AlbumThumb from './AlbumThumb.svelte';

	interface Props {
		items: T[];
		/** What an album is colored as. */
		status: (item: T) => BatchStatus;
		/** The line under its title. */
		line: Snippet<[T]>;
		action?: Snippet<[T]>;
	}
	let { items, status, line, action }: Props = $props();
</script>

<ol class="body">
	{#each items as item (item)}
		<li class={status(item)}>
			<AlbumThumb album={item.album} size={40} />
			<span class="what">
				<b class="truncate">{item.album.title}</b>
				<span class="how icon-line">{@render line(item)}</span>
			</span>
			{@render action?.(item)}
		</li>
	{/each}
</ol>

<style>
	.body {
		margin: 0;
		padding: 4px 16px 12px;
		list-style: none;
	}
	li {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 8px;
	}
	li + li {
		border-top: 1px solid var(--border);
	}
	.what {
		flex: 1;
		display: grid;
		min-width: 0;
	}
	.how {
		font-size: 12.5px;
		color: var(--text-2);
		overflow-wrap: anywhere;
	}
	.imported .how {
		color: var(--success);
	}
	.failed .how {
		color: var(--danger);
	}
	.skipped,
	.waiting {
		opacity: 0.7;
	}
</style>
