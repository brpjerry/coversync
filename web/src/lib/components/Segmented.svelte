<script lang="ts" generics="T">
	import type { Component } from 'svelte';

	// A small switch between a few options, one of them lit. Real radio buttons:
	// the arrow keys move the choice.

	interface Props {
		value: T;
		options: { value: T; label: string; tip?: string; icon?: Component; disabled?: boolean }[];
		/** For screen readers: what is chosen. */
		label: string;
	}
	let { value = $bindable(), options, label }: Props = $props();
	const name = $props.id();
</script>

<div class="segmented" role="radiogroup" aria-label={label}>
	{#each options as o (o.value)}
		<label class={{ on: value === o.value, off: o.disabled }} data-tip={o.tip}>
			<input type="radio" {name} value={o.value} bind:group={value} disabled={o.disabled} />
			{#if o.icon}<o.icon size={13} />{/if}
			{o.label}
		</label>
	{/each}
</div>

<style>
	.segmented {
		flex: none;
		justify-self: start;
		display: inline-flex;
		padding: 3px;
		border-radius: var(--max-radius);
		background: var(--surface);
		border: 1px solid var(--border);
	}
	label {
		display: flex;
		align-items: center;
		gap: 5px;
		padding: 5px 12px;
		border-radius: var(--max-radius);
		font-size: 13px;
		font-weight: 560;
		color: var(--text-2);
		cursor: pointer;
		transition:
			background 160ms,
			color 160ms;
	}
	label:hover:not(.on, .off) {
		color: var(--text);
	}
	.on {
		color: var(--accent-ink);
		background: var(--accent);
	}
	label:has(:focus-visible) {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}
	.off {
		color: var(--text-3);
		cursor: not-allowed;
	}
	input {
		position: absolute;
		opacity: 0;
		pointer-events: none;
	}
</style>
