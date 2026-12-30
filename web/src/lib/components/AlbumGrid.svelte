<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { Album } from '#lib/api.ts';
	import { GRID_MAX_WIDTH, gridLayout } from '#lib/grid.ts';
	import AlbumCard from './AlbumCard.svelte';

	interface Props {
		albums: Album[];
		/** The narrowest a cover may be, in px (Appearance's cover size). */
		size: number;
		onopen: (album: Album, cover: HTMLElement) => void;
		onplay: (album: Album) => void;
		onmenu: (album: Album, x: number, y: number) => void;
		/** A warning badge for a card, if any: short text plus a tooltip. */
		flag?: (album: Album) => { text: string; title: string } | null;
		/** Albums are being selected (see AlbumCard). */
		selecting: boolean;
		/** The ids of those selected. */
		selected: ReadonlySet<string>;
		onselect: (album: Album, e: MouseEvent) => void;
		/** Whether an album's tags are being saved, or it's waiting its turn. */
		busy?: (album: Album) => 'waiting' | 'saving' | null;
	}
	let { albums, size, onopen, onplay, onmenu, flag, selecting, selected, onselect, busy }: Props =
		$props();

	// Only the rows near the viewport are in the DOM, each card placed by
	// transform. Reordering then touches a few dozen elements instead of every
	// album, and the cards that stay on screen glide to their new spots.
	const OVERSCAN = 2;

	let grid = $state<HTMLElement>();
	let width = $state(0);
	/** The grid's distance from the top of the document. */
	let top = $state(0);
	let scrollY = $state(0);
	let viewport = $state(900);
	let meta = $state(50);

	let { colGap, rowGap, cols, cellWidth } = $derived(gridLayout(width, size));
	let rowHeight = $derived(cellWidth + meta + rowGap);
	let rows = $derived(Math.ceil(albums.length / cols));

	let first = $derived(Math.max(0, Math.floor((scrollY - top) / rowHeight) - OVERSCAN));
	let last = $derived(
		Math.min(rows - 1, Math.ceil((scrollY + viewport - top) / rowHeight) + OVERSCAN)
	);
	let shown = $derived(
		albums
			.slice(first * cols, (last + 1) * cols)
			.map((album, i) => ({ album, index: first * cols + i }))
	);

	/**
	 * Staggered entrance on first render; afterwards new cards just fade in, or
	 * are there at once while the page scrolls: a card still see-through leaves
	 * a hole where its placeholder should be.
	 */
	let intro = true;
	/**
	 * Choose a card's entrance once, when it mounts. Switching it later would
	 * restart the animation, or make one still playing jump, on cards already
	 * on screen.
	 */
	function entrance(cell: HTMLElement) {
		if (untrack(() => scrolling)) cell.classList.add('still');
		else if (intro) cell.classList.add('rise');
	}
	/** No gliding while the width changes (window resize, sidebar collapse). */
	let settling = $state(true);
	/**
	 * While the page scrolls, and for a moment after: the cards ignore the pointer then (see
	 * `.scrolling`).
	 */
	let scrolling = $state(false);

	onMount(() => {
		const el = grid!;
		let frame = 0;
		let settle: ReturnType<typeof setTimeout>;
		let still: ReturnType<typeof setTimeout>;
		const measure = () => {
			width = el.clientWidth;
			top = el.getBoundingClientRect().top + window.scrollY;
			viewport = innerHeight;
			const m = el.querySelector<HTMLElement>('.meta');
			if (m) meta = m.offsetHeight;
		};
		const onscroll = () => {
			scrolling = true;
			clearTimeout(still);
			still = setTimeout(() => (scrolling = false), 150);
			frame ||= requestAnimationFrame(() => {
				frame = 0;
				scrollY = window.scrollY;
				top = el.getBoundingClientRect().top + scrollY;
			});
		};
		const ro = new ResizeObserver(() => {
			settling = true;
			measure();
			clearTimeout(settle);
			settle = setTimeout(() => (settling = false), 250);
		});
		scrollY = window.scrollY;
		measure();
		ro.observe(el);
		addEventListener('scroll', onscroll, { passive: true });
		addEventListener('resize', measure);
		const introTimer = setTimeout(() => (intro = false), 1400);
		requestAnimationFrame(measure);
		return () => {
			ro.disconnect();
			removeEventListener('scroll', onscroll);
			removeEventListener('resize', measure);
			cancelAnimationFrame(frame);
			clearTimeout(settle);
			clearTimeout(still);
			clearTimeout(introTimer);
		};
	});
</script>

<div
	class={['vgrid', { settling, scrolling }]}
	bind:this={grid}
	style:max-width="{GRID_MAX_WIDTH}px"
	style:height="{rows ? rows * rowHeight - rowGap : 0}px"
	role="list"
	aria-label="{albums.length} albums"
>
	{#each shown as { album, index } (album.id)}
		<div
			class="cell"
			{@attach entrance}
			role="listitem"
			style:width="{cellWidth}px"
			style:transform="translate({(index % cols) * (cellWidth + colGap)}px, {Math.floor(
				index / cols
			) * rowHeight}px)"
			style:--i={Math.min(index, 36)}
		>
			<AlbumCard
				{album}
				width={cellWidth}
				{onopen}
				{onplay}
				{onmenu}
				flag={flag?.(album)}
				{selecting}
				checked={selected.has(album.id)}
				{onselect}
				busy={busy?.(album)}
			/>
		</div>
	{/each}
</div>

<style>
	.vgrid {
		position: relative;
		margin: 0 auto;
	}
	.cell {
		position: absolute;
		top: 0;
		left: 0;
		transition: transform 480ms var(--ease-out);
		animation: appear 360ms var(--ease-out) both;
	}
	.settling .cell {
		transition: none;
	}
	/* A touchpad scroll leaves the pointer where it is, so every card passing under it would
	   start and end its hover effects: a lift, the play button, and a big blurred shadow that
	   WebKit (the Linux desktop app then) repaints every frame of its transition. In it, drags
	   over the grid went from 81-95 frames a second on a 120 Hz display to 104-113 without
	   them; Firefox held 120 either way. */
	.scrolling {
		pointer-events: none;
	}
	/* Cards that mount during the intro (see `entrance`). */
	.cell:global(.rise) {
		animation: rise 560ms var(--ease-out) both;
		animation-delay: calc(var(--i) * 16ms);
	}
	.cell:global(.still) {
		animation: none;
	}
	@keyframes appear {
		from {
			opacity: 0;
		}
	}
	@keyframes rise {
		from {
			opacity: 0;
			translate: 0 14px;
			scale: 0.98;
		}
	}
</style>
