<script lang="ts">
	import Undo2 from '@lucide/svelte/icons/undo-2';
	import Check from '@lucide/svelte/icons/check';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import { fly } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import type { OldSetupStore } from '#lib/old-setup-store.svelte.ts';
	import type { SetupStore } from '#lib/setup-store.svelte.ts';

	let { store }: { store: SetupStore<unknown, object> | OldSetupStore<unknown> } = $props();
	let { changes, saving } = $derived(store);
</script>

<!-- Only there while something is unsaved; a toast confirms the save. -->
{#if changes > 0 || saving}
	<div class="float-bar savebar" transition:fly={{ y: 24, duration: 320, easing: cubicOut }}>
		<span class="summary tabular">
			<b>{changes}</b>
			unsaved {changes === 1 ? 'change' : 'changes'}
		</span>
		<div class="buttons">
			<button class="btn" onclick={() => store.revert()} disabled={changes === 0}>
				<Undo2 size={15} /> Revert
			</button>
			<button class="btn primary" onclick={() => store.save()} disabled={changes === 0 || saving}>
				{#if saving}<span class="spin"><LoaderCircle size={15} /></span>{:else}<Check
						size={15}
					/>{/if}
				Save
			</button>
		</div>
	</div>
	<!-- Phones: the bar docks to the window's bottom edge; this keeps the form's end clear of it. -->
	<div class="dock-space" aria-hidden="true"></div>
{/if}

<style>
	.savebar {
		position: sticky;
		/* Just above the player while it's showing (--dock), else near the bottom. */
		bottom: calc(var(--dock, 0px) + 24px);
		justify-content: space-between;
		gap: 16px;
		padding: 10px 10px 10px 18px;
	}
	.summary {
		font-size: 13.5px;
		color: var(--text-2);
	}
	.summary b {
		display: inline-block;
		color: var(--accent);
	}
	.buttons {
		display: flex;
		gap: 8px;
	}
	.dock-space {
		display: none;
	}
	/* Phones: a sheet along the bottom edge, above the player, rather than a pill over the form. */
	@media (max-width: 600px) {
		.savebar {
			position: fixed;
			bottom: var(--dock, 0px);
			z-index: 24;
			padding: 10px 16px;
		}
		.dock-space {
			display: block;
			height: 72px;
		}
	}
</style>
