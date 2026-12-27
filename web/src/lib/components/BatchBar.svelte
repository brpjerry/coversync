<script lang="ts">
	import { fly } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import type { ImportBatch } from '#lib/batch.svelte.ts';
	import BatchStrip from './BatchStrip.svelte';

	// The batch's strip, Skip and Stop while the album's dialog waits for its plan.

	interface Props {
		batch: ImportBatch;
		onjump: (index: number) => void;
		onskip: () => void;
		onstop: () => void;
		label: (kind: string) => string;
	}
	let { batch, onjump, onskip, onstop, label }: Props = $props();
</script>

<div
	class="float-bar batch-bar"
	role="toolbar"
	aria-label="Batch import"
	transition:fly={{ y: -16, duration: 280, easing: cubicOut }}
>
	<BatchStrip {batch} {onjump} {label} />
	<div class="buttons">
		<button class="btn sm" onclick={onstop}>Stop</button>
		<button class="btn sm" onclick={onskip}>Skip</button>
	</div>
</div>

<style>
	.batch-bar {
		position: fixed;
		/* Over the grid, under the import dialog (45). */
		z-index: 35;
		gap: 12px;
		box-shadow: var(--shadow);
	}
	@media (width > 600px) {
		.batch-bar {
			top: 8px;
			left: 50%;
			translate: -50% 0;
			width: max-content;
			max-width: min(1080px, calc(100vw - 32px));
			padding: 6px 6px 6px 8px;
		}
	}
	.buttons {
		flex: none;
		display: flex;
		gap: 6px;
		margin-left: auto;
	}
	@media (max-width: 600px) {
		.batch-bar {
			top: 0;
			border-width: 0 0 1px;
			padding: 8px 12px;
		}
	}
</style>
