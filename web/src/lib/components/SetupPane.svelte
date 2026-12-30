<script lang="ts" module>
	/** Where the back button beside the title leads. */
	export interface Back {
		label: string;
		run: () => void;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import type { SetupStore } from '#lib/setup-store.svelte.ts';
	import SaveBar from './SaveBar.svelte';

	interface Props {
		title: string;
		description?: string;
		back: Back;
		/** What the page edits. */
		store: SetupStore<unknown, object>;
		/** What couldn't be loaded, for the notice. */
		name?: string;
		/** The cards, once the setup has loaded. */
		children: Snippet;
	}
	let { title, description, back, store, name = title, children }: Props = $props();
</script>

<div class="setup">
	<header class="head">
		<button class="back" onclick={back.run} aria-label={back.label}>
			<ArrowLeft size={20} />
		</button>
		<h1>{title}</h1>
		{#if description}<p>{description}</p>{/if}
	</header>
	{#if store.failed}
		<div class="notice" role="alert">
			<TriangleAlert size={18} /> Couldn't load {name} from coversyncd.
			<button class="btn sm" onclick={() => store.load()}>Retry</button>
		</div>
	{:else if !store.loaded}
		<div class="skeleton" aria-busy="true"><span></span><span></span><span></span></div>
	{:else}
		{@render children()}
		<SaveBar {store} />
	{/if}
</div>

<style>
	.setup {
		display: grid;
		gap: 24px;
		max-width: 920px;
		margin: 0 auto;
	}
	.head {
		display: grid;
		grid-template-columns: auto 1fr;
		column-gap: 14px;
		align-items: center;
	}
	.head h1,
	.head p {
		grid-column: 2;
	}
	.back {
		grid-row: 1;
		display: grid;
		place-items: center;
		width: 40px;
		height: 40px;
		border-radius: var(--max-radius);
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text-2);
		transition:
			background 160ms,
			color 160ms,
			border-color 160ms,
			transform 160ms var(--ease-out);
	}
	.back :global(svg) {
		transition: transform 220ms var(--ease-out);
	}
	.back:hover {
		background: var(--surface-hover);
		border-color: var(--border-strong);
		color: var(--text);
	}
	.back:hover :global(svg) {
		transform: translateX(-2px);
	}
	.back:active {
		transform: scale(0.94);
	}
	.head h1 {
		margin: 0;
		font-size: 30px;
		letter-spacing: -0.03em;
		font-weight: 740;
	}
	.head p {
		margin: 6px 0 0;
		color: var(--text-2);
	}

	/* Shared by the setup screens. */
	.setup :global(.suggestion) {
		max-width: 100%;
		padding: 5px 10px;
		border-radius: min(8px, var(--max-radius));
		border: 1px solid var(--border);
		background: var(--surface);
		font-family: var(--mono);
		font-size: 12px;
		text-align: left;
		/* A structure with no spaces would otherwise widen the whole screen on phones. */
		overflow-wrap: anywhere;
		color: var(--text-2);
		transition:
			border-color 160ms,
			color 160ms,
			background 160ms;
	}
	.setup :global(.suggestion:hover) {
		border-color: var(--border-strong);
		color: var(--text);
	}
	.setup :global(.suggestion.on) {
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 10%, var(--surface));
		color: var(--text);
	}
	.setup :global(.notice) {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 14px 16px;
		border-radius: min(14px, var(--max-radius));
		border: 1px solid color-mix(in oklab, var(--danger) 40%, transparent);
		color: var(--text-2);
	}
	.skeleton {
		display: grid;
		gap: 14px;
		padding: 24px;
		border-radius: min(22px, var(--max-radius));
		border: 1px solid var(--border);
		background: var(--bg-raised);
		box-shadow: 0 1px 2px rgb(0 0 0 / calc(0.2 * var(--depth)));
	}
	.skeleton span {
		height: 22px;
		border-radius: min(8px, var(--max-radius));
	}
	.skeleton span:first-child {
		width: 40%;
	}
</style>
