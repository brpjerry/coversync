<!-- A card on a setup screen. Its content brings its own `.card-body`, one or several. -->
<script lang="ts">
	import type { Component, Snippet } from 'svelte';
	import { fly } from 'svelte/transition';

	interface Props {
		/** The title's id. */
		id: string;
		icon: Component<{ size?: number }>;
		title: string;
		description?: string | Snippet;
		/** A button beside the title. */
		action?: Snippet;
		/** How long after the first card it comes in, in ms. */
		delay?: number;
		children: Snippet;
	}
	let { id, icon: Icon, title, description, action, delay = 0, children }: Props = $props();
</script>

<section class="card" aria-labelledby={id} in:fly={{ y: 12, duration: 420, delay }}>
	<header class={['card-head', { 'with-action': action }]}>
		<span class="card-icon"><Icon size={20} /></span>
		<div>
			<h2 {id}>{title}</h2>
			{#if description}
				<p>
					{#if typeof description === 'string'}{description}{:else}{@render description()}{/if}
				</p>
			{/if}
		</div>
		{@render action?.()}
	</header>
	{@render children()}
</section>

<style>
	.card {
		border-radius: min(22px, var(--max-radius));
		background: var(--bg-raised);
		border: 1px solid var(--border);
		box-shadow: 0 1px 2px rgb(0 0 0 / calc(0.2 * var(--depth)));
		overflow: clip;
	}
	.card-head {
		display: flex;
		gap: 14px;
		align-items: flex-start;
		padding: 22px 24px 18px;
		border-bottom: 1px solid var(--border);
	}
	.card-head:not(:has(p)) {
		align-items: center;
	}
	/* The button wraps under the text when there's no room beside it. */
	.with-action {
		flex-wrap: wrap;
	}
	.with-action > div {
		flex: 1 1 260px;
	}
	h2 {
		margin: 0;
		font-size: 18px;
		letter-spacing: -0.01em;
	}
	p {
		margin: 2px 0 0;
		color: var(--text-2);
		font-size: 13.5px;
	}
	.card :global(.card-body) {
		padding: 20px 24px 24px;
	}

	@media (max-width: 760px) {
		.card-head,
		.card :global(.card-body) {
			padding-inline: 16px;
		}
	}
</style>
