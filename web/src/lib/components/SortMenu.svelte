<script lang="ts">
	import ArrowDownWideNarrow from '@lucide/svelte/icons/arrow-down-wide-narrow';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import type { Sort } from '#lib/browse.ts';
	import { sortIcon } from '#lib/sort-icons.ts';
	import ContextMenu, { type MenuEntry } from './ContextMenu.svelte';

	interface Props {
		/** Sorts to offer, in order (configured in Appearance). */
		sorts: Sort[];
		/** The sort in use. */
		active: Sort;
		label: (id: Sort) => string;
		onsort: (id: Sort) => void;
		/** Sorting doesn't apply here (setup screens). */
		disabled: boolean;
	}
	let { sorts, active, label, onsort, disabled }: Props = $props();

	let button = $state<HTMLButtonElement>();
	let open = $state(false);
	let items = $derived(
		sorts.map((id): MenuEntry => ({
			label: label(id),
			icon: sortIcon(id),
			run: () => onsort(id),
			checked: active === id
		}))
	);

	let Icon = $derived(sortIcon(active));
</script>

<!-- Names the sort in use; phones get the sort glyph alone, the menu says the rest. -->
<button
	bind:this={button}
	class="sort-btn"
	onclick={() => (open = !open)}
	aria-label="Sort by {label(active)}"
	aria-haspopup="menu"
	aria-expanded={open}
	{disabled}
>
	<span class="glyph" aria-hidden="true"><ArrowDownWideNarrow size={17} /></span>
	<span class="active" aria-hidden="true"><Icon size={15} strokeWidth={2} /></span>
	<span class="label">{label(active)}</span>
	<span class="chev" aria-hidden="true"><ChevronDown size={14} /></span>
</button>

{#if open}
	<ContextMenu title="Sort by" {items} anchor={button} onclose={() => (open = false)} />
{/if}

<style>
	.sort-btn {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		height: 36px;
		padding: 0 9px 0 11px;
		border-radius: var(--max-radius);
		background: var(--surface);
		border: 1px solid var(--border);
		font-size: 13.5px;
		font-weight: 560;
		color: var(--text-2);
		white-space: nowrap;
		transition:
			background 160ms,
			border-color 160ms,
			color 160ms,
			opacity 160ms;
	}
	.sort-btn:hover:not(:disabled),
	.sort-btn[aria-expanded='true'] {
		background: var(--surface-hover);
		border-color: var(--border-strong);
		color: var(--text);
	}
	.sort-btn:disabled {
		opacity: 0.45;
		cursor: default;
	}
	.active {
		display: grid;
		color: var(--accent);
	}
	/* Long tag names ("MusicBrainz release group ID") end in an ellipsis rather than widening the bar. */
	.label {
		max-width: 150px;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.chev {
		display: grid;
		color: var(--text-3);
	}
	/* The sort glyph stands in for the label on phones, and where the single-row
	   top bar is tight: with the album count or scan progress beside it, a long
	   label needs about 1200px (the two-row layout below 900px has room again). */
	.glyph {
		display: none;
	}
	@media (max-width: 600px), (min-width: 901px) and (max-width: 1200px) {
		.sort-btn {
			width: 36px;
			padding: 0;
			justify-content: center;
		}
		.glyph {
			display: grid;
		}
		.active,
		.label,
		.chev {
			display: none;
		}
	}
</style>
