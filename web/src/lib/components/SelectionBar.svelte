<script lang="ts">
	import type { Snippet } from 'svelte';
	import X from '@lucide/svelte/icons/x';
	import { fly } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import { count } from '#lib/format.ts';

	interface Props {
		/** Albums selected, those the search and filters hide included. */
		selected: number;
		/** Selected albums the search and filters hide. */
		hidden: number;
		/** Albums shown; Select all selects these. */
		shown: number;
		/** Every album shown is selected. */
		allShown: boolean;
		onclose: () => void;
		onall: () => void;
		onclear: () => void;
		/** What can be done with the albums selected: Import in the Inbox, Collection and Edit tags in the Library. */
		children: Snippet;
	}
	let { selected, hidden, shown, allShown, onclose, onall, onclear, children }: Props = $props();
</script>

<div
	class="float-bar selection"
	role="toolbar"
	aria-label="Selected albums"
	transition:fly={{ y: 24, duration: 320, easing: cubicOut }}
>
	<button
		class="icon-btn"
		onclick={onclose}
		aria-label="Stop selecting"
		title="Stop selecting (Esc)"
	>
		<X size={18} />
	</button>
	<span class="summary tabular" aria-live="polite">
		<b>{count(selected)}</b> selected
		{#if hidden}<span class="hidden"> · {count(hidden)} hidden by search or filters</span>{/if}
	</span>
	<div class="buttons">
		{#if !allShown && shown}
			<button class="link" onclick={onall}>Select all {count(shown)}</button>
		{/if}
		{#if selected}
			<button class="link" onclick={onclear}>Clear</button>
		{/if}
		{@render children()}
	</div>
</div>

<style>
	.selection {
		position: fixed;
		/* Over the grid and the player (40), under the album sheet and dialogs. */
		z-index: 41;
	}
	@media (width > 600px) {
		.selection {
			left: 50%;
			/* Just above the player while it's showing (--dock). */
			bottom: calc(var(--dock, 0px) + 20px);
			translate: -50% 0;
			width: max-content;
			max-width: calc(100vw - 32px);
			gap: 12px;
			padding: 8px;
		}
	}
	.summary {
		font-size: 13.5px;
		color: var(--text-2);
		white-space: nowrap;
	}
	.summary b {
		display: inline-block;
		color: var(--accent);
	}
	.hidden {
		color: var(--text-3);
	}
	.buttons {
		display: flex;
		align-items: center;
		gap: 12px;
		margin-left: 8px;
	}
	.link {
		font-size: 13.5px;
		font-weight: 600;
		color: var(--accent);
		white-space: nowrap;
	}
	.link:hover {
		text-decoration: underline;
	}
	/* Phones: along the bottom edge, above the player. */
	@media (max-width: 600px) {
		.selection {
			bottom: var(--dock, 0px);
			flex-wrap: wrap;
			gap: 4px 10px;
			padding: 8px 12px;
		}
		.summary {
			flex: 1;
			white-space: normal;
		}
		.buttons {
			margin-left: auto;
		}
		/* The first to go when there's no room: what Edit tags… also does. */
		.buttons :global(.wide-only) {
			display: none;
		}
	}
</style>
