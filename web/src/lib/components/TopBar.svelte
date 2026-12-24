<script lang="ts">
	import type { Snippet } from 'svelte';
	import Search from '@lucide/svelte/icons/search';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import X from '@lucide/svelte/icons/x';
	import Inbox from '@lucide/svelte/icons/inbox';
	import LibraryBig from '@lucide/svelte/icons/library-big';
	import PanelLeftClose from '@lucide/svelte/icons/panel-left-close';
	import PanelLeftOpen from '@lucide/svelte/icons/panel-left-open';
	import { fade, fly } from 'svelte/transition';
	import { MediaQuery } from 'svelte/reactivity';
	import type { ScanProgress } from '#lib/api.ts';
	import { collection, isSetup, type View } from '#lib/browse.ts';
	import { count } from '#lib/format.ts';

	interface Props {
		query: string;
		view: View;
		/** Album counts per collection; null while still loading. */
		counts: Record<'inbox' | 'library', number | null>;
		scan: ScanProgress | null;
		shown: number;
		total: number;
		sidebarOpen: boolean;
		/** How many tag values filter the grid, flagged on the sidebar toggle while it's closed. */
		filtered: number;
		onview: (view: View) => void;
		ontogglesidebar: () => void;
		onrescan: () => void;
		search?: HTMLInputElement;
		/** The sort menu, at the bar's right end. */
		sorts: Snippet;
		/** Buttons before Rescan, such as Upload in the Inbox. */
		actions?: Snippet;
	}
	let {
		query = $bindable(),
		view,
		counts,
		scan,
		shown,
		total,
		sidebarOpen,
		filtered,
		onview,
		ontogglesidebar,
		onrescan,
		search = $bindable(),
		sorts,
		actions
	}: Props = $props();

	const views = [
		{ id: 'inbox', label: 'Inbox', icon: Inbox },
		{ id: 'library', label: 'Library', icon: LibraryBig }
	] as const;

	// Each setup screen sits under its collection's tab.
	let tab = $derived(collection(view));
	/** Filters only apply to album grids, not setup screens. */
	let setup = $derived(isSetup(view));
	/** Library setup and Appearance reuse the search field to filter tags. */
	let filtering = $derived(view === 'library-setup' || view === 'appearance');
	/** Inbox setup, custom tags and sync setup have nothing to search. */
	let searchable = $derived(
		view !== 'inbox-setup' && view !== 'custom-tags-setup' && view !== 'sync-setup'
	);
	/** Phones: the field is too short for the long placeholder. */
	const phone = new MediaQuery('max-width: 600px');
	let placeholder = $derived(
		filtering ? 'Filter tags' : phone.current ? 'Search' : 'Search albums, artists, genres'
	);

	let pct = $derived.by(() => {
		if (!scan?.running) return 0;
		if (scan.phase === 'covers')
			return scan.covers_total ? scan.covers_done / scan.covers_total : 1;
		return scan.files_seen ? scan.files_read / scan.files_seen : 0;
	});
	let label = $derived.by(() => {
		if (!scan?.running) return '';
		if (scan.phase === 'walking') return `Finding files · ${count(scan.files_seen)}`;
		if (scan.phase === 'reading')
			return `Reading tags · ${count(scan.files_read)} / ${count(scan.files_seen)}`;
		return `Covers · ${count(scan.covers_done)} / ${count(scan.covers_total)}`;
	});
</script>

<header class="bar">
	<div class="lead">
		<button
			class="icon-btn toggle"
			onclick={ontogglesidebar}
			aria-label={sidebarOpen
				? 'Hide sidebar'
				: filtered && !setup
					? `Show sidebar, ${filtered} ${filtered === 1 ? 'filter' : 'filters'} applied`
					: 'Show sidebar'}
			title={sidebarOpen ? 'Hide sidebar' : 'Show sidebar'}
			aria-expanded={sidebarOpen}
			aria-controls="sidebar"
		>
			{#if sidebarOpen}<PanelLeftClose size={19} />{:else}<PanelLeftOpen size={19} />{/if}
			{#if filtered && !sidebarOpen && !setup}
				<span class="filtered tabular" aria-hidden="true" transition:fade={{ duration: 160 }}>
					{filtered}
				</span>
			{/if}
		</button>
		<div class="brand">
			<span class="logo" aria-hidden="true"></span>
			<span class="name">coversync</span>
		</div>
	</div>

	<label class={['search', { disabled: !searchable }]}>
		<Search size={16} />
		<span class="sr-only">{filtering ? 'Filter tags' : 'Search albums'}</span>
		<input
			bind:this={search}
			bind:value={query}
			type="search"
			{placeholder}
			disabled={!searchable}
			spellcheck="false"
			autocomplete="off"
		/>
		{#if query}
			<button
				class="clear"
				onclick={() => (query = '')}
				aria-label="Clear search"
				transition:fade={{ duration: 120 }}
			>
				<X size={14} />
			</button>
		{:else}
			<kbd>/</kbd>
		{/if}
	</label>

	<div
		class={['tabs', { none: tab === null }]}
		role="tablist"
		aria-label="Collection"
		style:--index={tab === 'library' ? 1 : 0}
	>
		<span class="thumb" aria-hidden="true"></span>
		{#each views as v (v.id)}
			<button
				role="tab"
				aria-selected={tab === v.id}
				class={{ on: tab === v.id }}
				onclick={() => onview(v.id)}
			>
				<v.icon size={15} strokeWidth={1.9} />
				{v.label}
				{#if counts[v.id] !== null}
					<span class="badge tabular" in:fade={{ duration: 200 }}>{count(counts[v.id]!)}</span>
				{/if}
			</button>
		{/each}
	</div>

	<div class="right">
		{#if scan?.running}
			<div class="scan" transition:fly={{ y: -6, duration: 240 }} title={label}>
				<span class="ring" style:--p={pct}></span>
				<span class="scan-label tabular">{label}</span>
			</div>
		{:else if !setup}
			<span class="stats tabular" in:fade>
				{shown !== total ? `${count(shown)} of ${count(total)}` : count(total)} albums
			</span>
		{/if}
		{@render actions?.()}
		<button
			class="icon-btn"
			onclick={onrescan}
			aria-label={label || 'Rescan Inbox and Library'}
			title={label || 'Rescan Inbox and Library'}
			disabled={scan?.running}
		>
			<!-- Phones have no room for the scan's own ring: Rescan shows its progress. -->
			{#if phone.current && scan?.running && scan.phase !== 'walking'}
				<span class="ring" style:--p={pct}></span>
			{:else}
				<span class={{ spin: scan?.running }}><RefreshCw size={17} /></span>
			{/if}
		</button>
		{@render sorts()}
	</div>
</header>

<style>
	.bar {
		position: sticky;
		top: 0;
		z-index: 20;
		display: grid;
		/* The search field gives way before the buttons on the right do. */
		grid-template-columns: auto minmax(140px, 440px) auto minmax(max-content, 1fr);
		align-items: center;
		column-gap: 20px;
		height: var(--topbar-h);
		padding: 0 28px 0 16px;
		background: var(--bg-overlay);
		backdrop-filter: saturate(1.6) blur(20px);
		border-bottom: 1px solid var(--border);
	}
	/* Firefox leaves backdrop-filter out of view-transition snapshots, so there,
	   while an album opens or closes, the bar is captured on its own, and its
	   snapshot, below, frosts what's under it as it fades. Not while the page is
	   blurred behind an album (.page.behind), which would lose the bar that blur.
	   Elsewhere the bar isn't captured: it stays live under the moving cover,
	   the only thing captured (see app.css). */
	/* Gecko only: no other engine knows -moz-appearance. */
	@supports (-moz-appearance: none) {
		.bar {
			view-transition-name: top-bar;
		}
		/* Firefox would paint this frost at full strength over the sheet the whole time. */
		:global(:root:active-view-transition) .bar {
			backdrop-filter: none;
		}
	}
	:global(::view-transition-old(top-bar)),
	:global(::view-transition-new(top-bar)) {
		backdrop-filter: saturate(1.6) blur(20px);
		animation-duration: 280ms;
		animation-timing-function: var(--ease-out);
		animation-fill-mode: both;
	}
	/* The frost fades with the bar, as Firefox doesn't apply the fading opacity to it. */
	:global(::view-transition-old(top-bar)) {
		animation-name: top-bar-out;
	}
	:global(::view-transition-new(top-bar)) {
		animation-name: top-bar-in;
	}
	@keyframes -global-top-bar-out {
		to {
			opacity: 0;
			backdrop-filter: saturate(1) blur(0);
		}
	}
	@keyframes -global-top-bar-in {
		from {
			opacity: 0;
			backdrop-filter: saturate(1) blur(0);
		}
	}
	.lead {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.toggle {
		position: relative;
		flex: none;
	}
	/* How many filters apply while the sidebar is closed. */
	.filtered {
		position: absolute;
		top: 1px;
		right: -2px;
		min-width: 16px;
		height: 16px;
		padding: 0 4px;
		border-radius: 999px;
		font-size: 10.5px;
		font-weight: 700;
		line-height: 16px;
		color: var(--accent-ink);
		background: var(--accent);
		box-shadow: 0 0 0 2px var(--bg);
	}
	.brand {
		display: flex;
		align-items: center;
		gap: 10px;
		font-weight: 680;
		letter-spacing: -0.02em;
		font-size: 17px;
	}
	.logo {
		width: 22px;
		height: 22px;
		border-radius: 7px;
		background:
			radial-gradient(circle at 50% 50%, var(--bg) 0 3px, transparent 3.5px),
			conic-gradient(
				from 200deg,
				hsl(252 85% 74%),
				hsl(320 80% 70%),
				hsl(30 90% 66%),
				hsl(252 85% 74%)
			);
		box-shadow: 0 4px 14px -4px hsl(280 80% 60% / 0.6);
	}

	.search {
		display: flex;
		align-items: center;
		gap: 10px;
		height: 40px;
		padding: 0 12px 0 14px;
		border-radius: 999px;
		background: var(--surface);
		border: 1px solid var(--border);
		color: var(--text-3);
		transition:
			border-color 160ms,
			background 160ms,
			box-shadow 200ms;
	}
	.search.disabled {
		opacity: 0.45;
	}
	.search:focus-within {
		border-color: color-mix(in oklab, var(--accent) 60%, transparent);
		background: var(--bg-raised);
		box-shadow: 0 0 0 4px color-mix(in oklab, var(--accent) 16%, transparent);
	}
	.search input {
		flex: 1;
		min-width: 0;
		border: 0;
		outline: 0;
		background: none;
		color: var(--text);
	}
	.search input::-webkit-search-cancel-button {
		display: none;
	}
	kbd {
		font: inherit;
		font-size: 12px;
		padding: 1px 7px;
		border-radius: 6px;
		border: 1px solid var(--border-strong);
		color: var(--text-3);
	}
	.clear {
		display: grid;
		place-items: center;
		width: 22px;
		height: 22px;
		border-radius: 999px;
		background: var(--surface-hover);
		color: var(--text-2);
	}

	.tabs {
		position: relative;
		display: grid;
		grid-template-columns: 1fr 1fr;
		padding: 3px;
		border-radius: 999px;
		background: var(--surface);
		border: 1px solid var(--border);
	}
	.tabs button {
		position: relative;
		z-index: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 7px;
		height: 32px;
		padding: 0 14px;
		border-radius: 999px;
		font-size: 13.5px;
		font-weight: 560;
		color: var(--text-2);
		white-space: nowrap;
		transition: color 200ms;
	}
	.tabs button:hover:not(.on) {
		color: var(--text);
	}
	.tabs button.on {
		color: var(--text);
	}
	.badge {
		min-width: 20px;
		padding: 1px 7px;
		border-radius: 999px;
		font-size: 11.5px;
		font-weight: 600;
		background: var(--surface-hover);
		color: var(--text-3);
		transition:
			background 240ms,
			color 240ms;
	}
	.on .badge {
		background: color-mix(in oklab, var(--accent) 22%, transparent);
		color: var(--accent);
	}
	.none .thumb {
		opacity: 0;
	}
	.thumb {
		position: absolute;
		top: 3px;
		bottom: 3px;
		left: 3px;
		width: calc(50% - 3px);
		border-radius: 999px;
		background: var(--surface-hover);
		box-shadow: inset 0 0 0 1px var(--border-strong);
		transform: translateX(calc(var(--index) * 100%));
		transition: transform 420ms var(--ease-spring);
	}

	.right {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 12px;
		min-width: 0;
	}
	.stats {
		/* Bounded, so a long "1,234 of 5,678 albums" can't widen the bar. */
		max-width: 170px;
		overflow: hidden;
		text-overflow: ellipsis;
		color: var(--text-3);
		font-size: 13px;
		white-space: nowrap;
	}
	.scan {
		display: flex;
		align-items: center;
		gap: 10px;
		height: 32px;
		padding: 0 12px 0 8px;
		border-radius: 999px;
		background: var(--surface);
		border: 1px solid var(--border);
		font-size: 12.5px;
		color: var(--text-2);
		min-width: 0;
		max-width: 220px;
	}
	.scan-label {
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.ring {
		flex: none;
		width: 16px;
		height: 16px;
		border-radius: 999px;
		background:
			radial-gradient(closest-side, var(--bg-raised) 64%, transparent 66%),
			conic-gradient(var(--accent) calc(var(--p) * 360deg), var(--border-strong) 0);
	}
	.spin {
		display: inline-grid;
		animation: spin 1.1s linear infinite;
	}
	@keyframes spin {
		to {
			rotate: 360deg;
		}
	}

	@media (max-width: 1040px) {
		.stats,
		.scan-label {
			display: none;
		}
	}
	@media (max-width: 900px) {
		.bar {
			/* The search field gives way first on phones. */
			grid-template-columns: auto minmax(0, 1fr) auto;
			height: auto;
			padding: 12px 16px;
			row-gap: 12px;
		}
		.tabs {
			grid-row: 2;
			grid-column: 1 / -1;
		}
		.brand .name {
			display: none;
		}
	}
	/* Phones have no keyboard shortcut to show, and the search field needs the room:
	   tighter gaps leave it enough for its placeholder on a 360 px screen. */
	@media (max-width: 600px) {
		kbd {
			display: none;
		}
		.bar {
			column-gap: 10px;
		}
		.search {
			gap: 7px;
			padding: 0 10px 0 12px;
		}
		.right {
			gap: 4px;
		}
		/* Rescan shows the scan's progress instead. */
		.scan {
			display: none;
		}
	}
	/* Small phones: the logo too, so the search field keeps its placeholder
	   while uploads and a scan add their buttons. */
	@media (max-width: 420px) {
		.brand {
			display: none;
		}
	}
	/* The smallest: tighter still, for a query beside the clear button. */
	@media (max-width: 360px) {
		.bar {
			padding-inline: 10px;
			column-gap: 6px;
		}
		.search {
			gap: 5px;
			padding: 0 8px;
		}
	}
</style>
