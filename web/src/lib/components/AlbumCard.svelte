<script module lang="ts">
	/** The covers shown so far, by URL. */
	const shown = new Set<string>();
</script>

<script lang="ts">
	import AudioLines from '@lucide/svelte/icons/audio-lines';
	import Play from '@lucide/svelte/icons/play';
	import Disc3 from '@lucide/svelte/icons/disc-3';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import Check from '@lucide/svelte/icons/check';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import { fade, scale } from 'svelte/transition';
	import { coverUrl, type Album } from '#lib/api.ts';
	import { player } from '#lib/player.svelte.ts';
	import { session } from '#lib/session.svelte.ts';

	interface Props {
		album: Album;
		/** The card's width in px, so the browser fetches a sharp enough cover. */
		width: number;
		onopen: (album: Album, cover: HTMLElement) => void;
		onplay: (album: Album) => void;
		/** Open the album's context menu at a viewport position. */
		onmenu: (album: Album, x: number, y: number) => void;
		/** Shown as a warning badge, e.g. "Genre" or "3 missing", with `title` as tooltip. */
		flag?: { text: string; title: string } | null;
		/** Albums are being selected: a click selects this one rather than opening it. */
		selecting?: boolean;
		/** Selected. */
		checked?: boolean;
		/**
		 * Select or deselect it, on a click while selecting, or a Ctrl, ⌘ or
		 * Shift click (which starts selecting); none where albums can't be.
		 */
		onselect?: (album: Album, e: MouseEvent) => void;
		/** Its tags are being saved, or it's waiting its turn (see TagSaves). */
		busy?: 'waiting' | 'saving' | null;
	}
	let {
		album,
		width,
		onopen,
		onplay,
		onmenu,
		flag,
		selecting = false,
		checked = false,
		onselect,
		busy = null
	}: Props = $props();

	function click(e: MouseEvent) {
		if (onselect && (selecting || e.ctrlKey || e.metaKey || e.shiftKey)) {
			e.preventDefault();
			onselect(album, e);
		} else {
			onopen(album, cover);
		}
	}

	function menuKey(e: KeyboardEvent) {
		if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
			e.preventDefault();
			const r = cover.getBoundingClientRect();
			onmenu(album, r.left + r.width / 2, r.top + r.height / 2);
		}
	}

	let loaded = $state(false);
	let cached = $state(false);
	/** The cover shown, and the sign-in it was asked for under. */
	let version = $derived(`${session.generation} ${album.cover_version}`);
	/** The one that failed to load: new art, or signing back in, is worth another try. */
	let failed = $state<string | null>(null);
	let cover: HTMLElement;
	let playing = $derived(player.album?.id === album.id && player.playing);
</script>

<article
	class={['card cover-colors', { selecting, checked, waiting: busy === 'waiting' }]}
	data-album={album.id}
	style:--cover={album.color}
	oncontextmenu={(e) => {
		e.preventDefault();
		onmenu(album, e.clientX, e.clientY);
	}}
>
	<div class="art">
		<button
			class={['cover', { loaded, cached }]}
			bind:this={cover}
			onclick={click}
			onkeydown={menuKey}
			aria-label="{selecting ? 'Select' : 'Open'} {album.title} by {album.artist}"
			aria-pressed={selecting ? checked : undefined}
			aria-haspopup="menu"
		>
			{#if album.has_cover && failed !== version}
				<img
					src={coverUrl(album, 256)}
					srcset="{coverUrl(album, 256)} 256w, {coverUrl(album, 512)} 512w, {coverUrl(
						album,
						1024
					)} 1024w"
					sizes="{Math.ceil(width)}px"
					alt=""
					loading="lazy"
					decoding="async"
					onload={(e) => {
						const img = e.currentTarget as HTMLImageElement;
						// Its card was scrolled out of view and is back. Fading rows of covers in
						// again held up the building of the next ones.
						if (shown.has(img.currentSrc)) cached = true;
						shown.add(img.currentSrc);
						const show = () => (loaded = true);
						// Shown only once decoded. Chromium otherwise draws the card without the
						// cover first and adds it when the decoding is done, and that second drawing
						// could go missing when a fast scroll stopped abruptly (at the top of the
						// list, or under a new touch): a cover shown without a fade stayed blank
						// until its card was hovered.
						img.decode().then(show, show);
					}}
					onerror={() => (failed = version)}
					{@attach (img: HTMLImageElement) => {
						// Cards are rebuilt as the grid scrolls; covers already in the
						// browser's cache show at once instead of fading in again.
						if (img.complete && img.naturalWidth) cached = loaded = true;
					}}
				/>
			{:else}
				<span class="placeholder" aria-hidden="true"><Disc3 size={40} strokeWidth={1.25} /></span>
			{/if}
			{#if flag}
				<span class="flag" data-tip={flag.title} transition:scale={{ start: 0.6, duration: 220 }}>
					<CircleAlert size={13} strokeWidth={2.2} />
					{flag.text}
				</span>
			{/if}
			{#if playing}
				<span class="now cover-colors" aria-hidden="true"><AudioLines size={18} /></span>
			{/if}
			{#if busy === 'saving'}
				<span class="saving" data-tip="Saving tags…" transition:fade={{ duration: 180 }}>
					<LoaderCircle size={22} />
				</span>
			{/if}
			{#if selecting}
				<span class="check" aria-hidden="true" transition:scale={{ start: 0.5, duration: 180 }}>
					{#if checked}<Check size={14} strokeWidth={3} />{/if}
				</span>
			{/if}
		</button>
		<button
			class={['play', { visible: playing }]}
			onclick={() => onplay(album)}
			aria-label="Play {album.title}"
		>
			<Play size={18} fill="currentColor" strokeWidth={0} />
		</button>
	</div>
	<div class="meta">
		<button class="title" onclick={click} tabindex="-1">{album.title}</button>
		<div class="artist">
			{album.artist}{#if album.year}<span class="year">{` · ${album.year}`}</span>{/if}
		</div>
	</div>
</article>

<style>
	.card {
		position: relative;
	}

	.art {
		position: relative;
		transition: transform 380ms var(--ease-out);
	}
	.card:hover .art,
	.card:focus-within .art {
		transform: translateY(-4px);
	}
	.cover {
		position: relative;
		display: block;
		width: 100%;
		aspect-ratio: 1;
		border-radius: var(--radius);
		overflow: hidden;
		background: var(--tint);
		box-shadow: 0 1px 2px rgb(0 0 0 / calc(0.3 * var(--depth)));
		transition:
			box-shadow 380ms var(--ease-out),
			scale 220ms var(--ease-out);
	}
	.cover::after {
		content: '';
		position: absolute;
		inset: 0;
		border-radius: inherit;
		box-shadow: inset 0 0 0 1px rgb(255 255 255 / 0.07);
		pointer-events: none;
	}
	.card:hover .cover,
	.card:focus-within .cover {
		box-shadow:
			0 18px 40px -14px color-mix(in oklab, var(--glow) calc(55% * var(--depth)), transparent),
			0 6px 16px -6px rgb(0 0 0 / calc(0.5 * var(--depth)));
	}
	img {
		width: 100%;
		height: 100%;
		object-fit: cover;
		display: block;
		/* The tint .cover already shows, under an opaque cover: no visible change.
		   In WebKitGTK (the Linux desktop app then), a background keeps a cover that's
		   fading in from becoming a layer holding just the image, which WebKit
		   decodes on the page's main thread and uploads on the thread that
		   composites each frame. With it, covers decode on WebKit's decoding
		   thread and are painted with the rest of the page. A border radius
		   would do the same there, but antialiases the corners twice. */
		background: var(--tint);
		/* Covers fade in by opacity alone, and not while the grid scrolls (see
		   AlbumGrid). They used to sharpen from a blur and settle from a slight zoom
		   as well, and the zoom cost frames when a fast scroll brought in rows of
		   them: in the desktop app, four fast two-finger scrolls had 27-32 late frames in
		   about 800-1040 with the zoom (blurred or not), 4-9 with the blur alone,
		   some of them several refreshes long, and 3-6 with opacity alone, as many
		   as with no fade at all. */
		opacity: 0;
		transition: opacity 520ms var(--ease-out);
	}
	.loaded img {
		opacity: 1;
	}
	.cached img {
		transition: none;
	}
	.placeholder {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		color: color-mix(in oklab, var(--glow) 50%, transparent);
	}

	.play {
		position: absolute;
		right: 10px;
		bottom: 10px;
		width: 44px;
		height: 44px;
		display: grid;
		place-items: center;
		padding-left: 2px;
		border-radius: var(--max-radius);
		/* Dark ink on the dark theme's pale glow, white on the light theme's deep glow. */
		color: var(--accent-ink);
		background: var(--glow);
		box-shadow: 0 8px 20px -6px rgb(0 0 0 / calc(0.6 * var(--depth)));
		opacity: 0;
		transform: translateY(8px) scale(0.6);
		transition:
			opacity 200ms,
			transform 360ms var(--ease-spring);
	}
	.card:hover .play,
	.card:focus-within .play,
	.play.visible {
		opacity: 1;
		transform: none;
	}
	.card .play:hover {
		transform: scale(1.08);
	}
	/* While selecting, a click selects: no play button, and a tick box over the cover. */
	.selecting .play {
		display: none;
	}
	.check {
		position: absolute;
		top: 8px;
		left: 8px;
		display: grid;
		place-items: center;
		width: 24px;
		height: 24px;
		border-radius: var(--max-radius);
		border: 2px solid rgb(255 255 255 / 0.92);
		background: rgb(0 0 0 / 0.3);
		color: var(--accent-ink);
		box-shadow: 0 2px 8px rgb(0 0 0 / calc(0.4 * var(--depth)));
		transition:
			background 160ms,
			border-color 160ms;
	}
	.checked .check {
		background: var(--accent);
		border-color: var(--accent);
	}
	.checked .cover {
		scale: 0.92;
		outline: 3px solid var(--accent);
		outline-offset: 3px;
	}
	/* Saving tags (see TagSaves): dimmed while waiting its turn, a spinner while saved. */
	.waiting .cover {
		opacity: 0.55;
	}
	.saving {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		color: #fff;
		background: rgb(0 0 0 / 0.45);
	}
	.saving :global(svg) {
		animation: spin 900ms linear infinite;
	}
	.selecting .flag {
		left: 40px;
		max-width: calc(100% - 48px);
	}

	.flag {
		position: absolute;
		top: 8px;
		left: 8px;
		max-width: calc(100% - 16px);
		display: inline-flex;
		align-items: center;
		gap: 5px;
		padding: 3px 8px 3px 6px;
		border-radius: var(--max-radius);
		font-size: 11.5px;
		font-weight: 600;
		color: hsl(40 95% 72%);
		background: rgb(20 16 6 / 0.72);
		backdrop-filter: blur(calc(8px * var(--depth)));
		box-shadow: inset 0 0 0 1px hsl(40 90% 60% / 0.35);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.now {
		position: absolute;
		left: 10px;
		bottom: 10px;
		display: flex;
		padding: 5px 6px;
		border-radius: min(8px, var(--max-radius));
		/* It is dark in both themes, so it takes the dark one's accent. */
		color-scheme: dark;
		color: var(--glow);
		background: rgb(0 0 0 / 0.75);
		backdrop-filter: blur(calc(8px * var(--depth)));
	}

	.meta {
		padding: 10px 2px 0;
		min-width: 0;
	}
	.title {
		display: block;
		max-width: 100%;
		font-weight: 600;
		font-size: 14px;
		text-align: left;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.artist {
		color: var(--text-2);
		font-size: 13px;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.year {
		color: var(--text-3);
	}
</style>
