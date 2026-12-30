<script module lang="ts">
	/** Attached to the control that takes the focus: the first one, or a new step's. */
	export const focus = (el: HTMLElement) => el.focus({ preventScroll: true });
</script>

<script lang="ts">
	// The frame of the dialogs over the page. The part of one that scrolls has the class `body`.
	// It isn't the browser's <dialog>, which would cover messages and the sign-in view.
	import { onDestroy } from 'svelte';
	import { cubicOut } from 'svelte/easing';
	import type { HTMLAttributes } from 'svelte/elements';
	import { innerWidth } from 'svelte/reactivity/window';
	import { fade, fly } from 'svelte/transition';

	interface Props extends HTMLAttributes<HTMLDivElement> {
		/** How wide it gets, in pixels. */
		width: number;
		/** It fills windows up to this wide. */
		phone?: number;
		onclose: () => void;
		/** Kept, out of sight. */
		hidden?: boolean;
		/** 0: opens and closes at once. */
		motion?: number;
	}
	let {
		width,
		phone = 760,
		onclose,
		hidden = false,
		motion = 1,
		children,
		...rest
	}: Props = $props();
	let full = $derived(innerWidth.current! <= phone);

	let dialog: HTMLElement;
	const opener = document.activeElement as HTMLElement | null;
	$effect(() => {
		if (!dialog.contains(document.activeElement)) focus(dialog);
	});
	// Back to what opened it, unless something else has the focus by now.
	onDestroy(() => {
		if (opener && document.activeElement === document.body) focus(opener);
	});

	function onkeydown(e: KeyboardEvent) {
		if (e.key !== 'Escape') return;
		// Neither the page nor a question this opens should close with it.
		e.preventDefault();
		e.stopPropagation();
		onclose();
	}
</script>

<div
	class={['scrim', { full }]}
	role="presentation"
	onclick={(e) => e.target === e.currentTarget && onclose()}
	{onkeydown}
	style:display={hidden ? 'none' : undefined}
	transition:fade={{ duration: 200 * motion }}
>
	<div
		{...rest}
		class={['dialog', rest.class]}
		role="dialog"
		aria-modal="true"
		tabindex="-1"
		bind:this={dialog}
		style:max-width={full ? undefined : `${width}px`}
		transition:fly={{ y: 24, duration: 360 * motion, easing: cubicOut }}
	>
		{@render children?.()}
	</div>
</div>

<style>
	.scrim {
		position: fixed;
		inset: 0;
		z-index: 45;
		display: grid;
		/* Keep long album titles from widening the dialog beyond the scrim. */
		grid-template-columns: minmax(0, 1fr);
		place-items: center;
		padding: 24px;
		background: rgb(0 0 0 / 0.5);
		backdrop-filter: blur(calc(10px * var(--depth)));
	}
	.dialog {
		display: flex;
		flex-direction: column;
		width: 100%;
		max-height: calc(100dvh - 48px);
		border-radius: min(24px, var(--max-radius));
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / calc(0.75 * var(--depth)));
		overflow: hidden auto;
		outline: none;
	}
	.dialog > :global(*) {
		flex: none;
	}
	/* On a screen too short for it all (a phone held sideways), this keeps some
	   room and the whole dialog scrolls. */
	.dialog > :global(.body) {
		flex: 1 1 auto;
		min-height: 6rem;
		overflow-y: auto;
	}
	.full {
		padding: 0;
	}
	.full .dialog {
		height: 100dvh;
		max-height: none;
		border-radius: 0;
	}
</style>
