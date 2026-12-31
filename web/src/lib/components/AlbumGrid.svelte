<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { Album } from '#lib/api.ts';
	import {
		GRID_MAX_WIDTH,
		gridLayout,
		nextRows,
		sameRows,
		withSeen,
		type Rows
	} from '#lib/grid.ts';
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
	/** How far beyond the screen whole cards are built, in screen heights. */
	const CARDS = 1.5;
	/**
	 * The same for cards with only their cover. The browser scrolls without
	 * waiting for the page, so a fast scroll gets past the whole cards before
	 * the next ones are built.
	 */
	const COVERS = 8;
	/** How far the placeholders reach beyond those, in screen heights. */
	const TILES = 8;
	/**
	 * More rows of them wait while this many covers are still loading, so those
	 * on screen come first on a slow connection.
	 */
	const LOADING = 24;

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

	const row = (y: number) => Math.max(0, Math.min(rows - 1, Math.floor((y - top) / rowHeight)));
	/** The rows on screen. */
	let seen = $derived<Rows>({ first: row(scrollY), last: row(scrollY + viewport) });
	/** The rows built so far: more come frame by frame (see `extend`), those on screen at once. */
	let builtCards = $state.raw<Rows>({ first: 0, last: -1 });
	let builtCovers = $state.raw<Rows>({ first: 0, last: -1 });
	let whole = $derived(withSeen(builtCards, seen));
	let { first, last } = $derived(withSeen(builtCovers, seen));
	let tileRows = $derived(Math.ceil((TILES * viewport) / rowHeight));
	const uid = $props.id();
	/** The same objects as rows come and go: the cards already there have nothing to update. */
	let cells = $derived(
		albums.map((album, index) => ({ album, index, row: Math.floor(index / cols) }))
	);
	let shown = $derived(cells.slice(first * cols, (last + 1) * cols));

	/**
	 * Staggered entrance on first render; afterwards new cards just fade in, or
	 * are there at once while the page scrolls and off screen.
	 */
	let intro = true;
	/**
	 * Choose a card's entrance once, when it mounts. Switching it later would
	 * restart the animation, or make one still playing jump, on cards already
	 * on screen.
	 */
	function entrance(cell: HTMLElement, row: number) {
		if (scrolling || row < seen.first || row > seen.last) cell.classList.add('still');
		else if (intro) cell.classList.add('rise');
	}
	/** No gliding while the width changes (window resize, sidebar collapse). */
	let settling = $state(true);
	/**
	 * While the page scrolls, and for a moment after: the cards ignore the pointer then (see
	 * `.scrolling`).
	 */
	let scrolling = $state(false);

	let frame = 0;
	function extend() {
		const next = (built: Rows, screens: number) =>
			nextRows(built, seen, Math.ceil((screens * viewport) / rowHeight), rows);
		const [cards, covers] = [builtCards, builtCovers];
		builtCards = next(cards, CARDS);
		// Each of them that comes asks for the next frame (`more`).
		const loading = grid!.querySelectorAll('.cover:not(.loaded) img').length;
		builtCovers = loading < LOADING ? next(covers, COVERS) : withSeen(covers, seen);
		const same = sameRows(cards, builtCards) && sameRows(covers, builtCovers);
		frame = same ? 0 : requestAnimationFrame(extend);
	}
	/** Build more rows from the next frame on, once the first cards have made their entrance. */
	function more() {
		if (!intro) frame ||= requestAnimationFrame(extend);
	}

	let order = $derived(albums.map((a) => a.id).join());
	// After another sort, search or number of columns, the covers far away come row by row again. All
	// at once, they would hold up the page.
	$effect.pre(() => {
		void order;
		void cols;
		builtCovers = untrack(() => builtCards);
		more();
	});

	onMount(() => {
		const el = grid!;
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
			scrollY = window.scrollY;
			top = el.getBoundingClientRect().top + scrollY;
			scrolling = true;
			clearTimeout(still);
			still = setTimeout(() => (scrolling = false), 150);
			frame ||= requestAnimationFrame(extend);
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
		// Neither bubbles.
		el.addEventListener('load', more, true);
		el.addEventListener('error', more, true);
		const introTimer = setTimeout(() => {
			intro = false;
			more();
		}, 1400);
		requestAnimationFrame(measure);
		return () => {
			ro.disconnect();
			removeEventListener('scroll', onscroll);
			removeEventListener('resize', measure);
			el.removeEventListener('load', more, true);
			el.removeEventListener('error', more, true);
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
	{#each shown as { album, index, row } (album.id)}
		<div
			class="cell"
			{@attach (cell) => untrack(() => entrance(cell, row))}
			role="listitem"
			style:width="{cellWidth}px"
			style:transform="translate({(index % cols) * (cellWidth + colGap)}px, {row * rowHeight}px)"
			style:--i={Math.min(index, 36)}
		>
			<AlbumCard
				{album}
				bare={row < whole.first || row > whole.last}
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
	<!-- Placeholders above and below the cards. The browser scrolls without waiting for the page, so
	     a fast scroll gets past the cards before the next ones are built. -->
	<div class="tiles cover-colors" aria-hidden="true">
		{#each [first - tileRows, last + 1] as at, i (i)}
			<svg height={tileRows * rowHeight} style:transform="translateY({at * rowHeight}px)">
				<pattern
					id="{uid}-{i}"
					width={cellWidth + colGap}
					height={rowHeight}
					patternUnits="userSpaceOnUse"
				>
					<rect class="tile" width={cellWidth} height={cellWidth} />
				</pattern>
				<rect width="100%" height="100%" fill="url(#{uid}-{i})" />
			</svg>
		{/each}
	</div>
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
	   them; Firefox held 120 either way.
	   It takes one element over the cards: `pointer-events: none`, or any rule for what is in
	   them, has the browser work out every card's style again whenever a scroll starts or stops.
	   That held a slow laptop up for 150 ms, long enough to take the scroll for over, and again. */
	.scrolling::after {
		content: '';
		position: absolute;
		inset: 0;
	}
	.tiles {
		position: absolute;
		inset: 0;
		overflow: clip;
		pointer-events: none;
	}
	/* Layers of their own, which move along with the cards without being drawn again. */
	.tiles svg {
		position: absolute;
		top: 0;
		left: 0;
		width: 100%;
		will-change: transform;
	}
	.tile {
		rx: var(--radius);
		fill: var(--tint);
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
