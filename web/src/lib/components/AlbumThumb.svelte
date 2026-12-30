<script lang="ts">
	// An album's cover as a small tile, or a disc if it has none.
	import Disc3 from '@lucide/svelte/icons/disc-3';
	import { coverUrl, type Album } from '#lib/api.ts';

	interface Props {
		album: Album;
		/** In pixels. */
		size: number;
	}
	let { album, size }: Props = $props();
</script>

<span
	class="thumb"
	style:width="{size}px"
	style:height="{size}px"
	style:border-radius="min({Math.ceil(size / 5)}px, var(--max-radius))"
>
	{#if album.has_cover}
		<!-- Gone with a moved album: the tile stays, empty. -->
		<img
			src={coverUrl(album, 256)}
			alt=""
			loading="lazy"
			onerror={(e) => ((e.currentTarget as HTMLImageElement).hidden = true)}
		/>
	{:else}
		<Disc3 size={size < 40 ? 16 : 18} strokeWidth={1.4} />
	{/if}
</span>

<style>
	.thumb {
		flex: none;
		display: grid;
		place-items: center;
		overflow: hidden;
		color: var(--text-3);
		background: var(--surface);
	}
	img {
		width: 100%;
		height: 100%;
		object-fit: cover;
	}
</style>
