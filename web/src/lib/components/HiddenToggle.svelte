<script lang="ts">
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import type { Track } from '#lib/api.ts';

	interface Props {
		tracks: Track[];
		/** Whether the hidden ones are listed too. */
		shown: boolean;
	}
	let { tracks, shown = $bindable() }: Props = $props();
	let count = $derived(tracks.filter((t) => t.hidden).length);
</script>

<!-- Lists an album's tracks hidden by Library setup's hide-tracks rules, or hides them again. -->
{#if count}
	<button type="button" class="hidden-toggle" aria-pressed={shown} onclick={() => (shown = !shown)}>
		{#if shown}<EyeOff size={14} /> Hide{:else}<Eye size={14} /> Show{/if}
		{count} hidden {count === 1 ? 'track' : 'tracks'}
	</button>
{/if}

<style>
	.hidden-toggle {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 5px 11px;
		border-radius: var(--max-radius);
		border: 1px solid var(--border);
		background: var(--surface);
		font-size: 12.5px;
		font-weight: 540;
		color: var(--text-2);
		transition:
			background 140ms,
			border-color 140ms,
			color 140ms;
	}
	.hidden-toggle:hover {
		background: var(--surface-hover);
		border-color: var(--border-strong);
		color: var(--text);
	}
</style>
