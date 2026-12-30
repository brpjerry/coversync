<script lang="ts" module>
	import type { Component } from 'svelte';

	export interface MenuItem {
		label: string;
		icon?: Component<{ size?: number }>;
		run: () => void;
		/** Emphasized action, e.g. Import. */
		primary?: boolean;
		/** Set on every item of a menu that picks one of them, e.g. a sort; true on the one picked. */
		checked?: boolean;
	}
	export type MenuEntry = MenuItem | 'separator';
</script>

<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { fade, scale } from 'svelte/transition';
	import { measure } from '#lib/anchored.ts';
	import { cubicOut } from 'svelte/easing';
	import Check from '@lucide/svelte/icons/check';

	interface Props {
		/** Where to open, without an `anchor`. */
		x?: number;
		y?: number;
		title: string;
		items: MenuEntry[];
		/** The button that opened the menu, which it opens beside: clicking it again isn't clicking away, and picking an item or dismissing with the keyboard returns to it. */
		anchor?: HTMLElement;
		onclose: () => void;
	}
	let { x, y, title, items, anchor, onclose }: Props = $props();

	const uid = $props.id();
	let menu = $state<HTMLElement>();
	/** Taller than the room it has, so it scrolls. */
	let long = $state(false);
	/** Where it opens. It closes on what would move this. */
	const spot = untrack(() => anchor?.getBoundingClientRect() ?? new DOMRect(x, y));

	const buttons = () => [...(menu?.querySelectorAll<HTMLButtonElement>('[role^=menuitem]') ?? [])];

	onMount(() => {
		const list = buttons();
		const start = list.find((b) => b.getAttribute('aria-checked') === 'true') ?? list[0];
		start?.focus({ preventScroll: true });
		measure(menu!);
		long = menu!.scrollHeight > menu!.clientHeight;
		if (start) menu!.scrollTop = start.offsetTop - (menu!.clientHeight - start.offsetHeight) / 2;
	});

	function away(e: Event) {
		const target = e.target as Node;
		if (!menu?.contains(target) && !anchor?.contains(target)) onclose();
	}
	/** A long menu scrolls; scrolling it isn't scrolling away. */
	function scrolled(e: Event) {
		if (!menu?.contains(e.target as Node)) onclose();
	}

	function onkeydown(e: KeyboardEvent) {
		const list = buttons();
		const i = list.indexOf(document.activeElement as HTMLButtonElement);
		const go = (n: number) => list[(n + list.length) % list.length]?.focus();
		if (e.key === 'ArrowDown') go(i + 1);
		else if (e.key === 'ArrowUp') go(i - 1);
		else if (e.key === 'Home') go(0);
		else if (e.key === 'End') go(list.length - 1);
		else if (e.key === 'Escape' || e.key === 'Tab') {
			onclose();
			anchor?.focus();
		} else return;
		e.preventDefault();
		e.stopPropagation();
	}
</script>

<svelte:window
	onpointerdowncapture={away}
	oncontextmenucapture={away}
	onscrollcapture={scrolled}
	onresize={onclose}
	onblur={onclose}
/>

<div
	{@attach (node) => {
		// From the body, so no ancestor's stacking context (the top bar's) puts the player over it.
		document.body.append(node);
		return () => node.remove();
	}}
>
	<div
		class="spot"
		style:anchor-name="--{uid}"
		style:left="{spot.left}px"
		style:top="{spot.top}px"
		style:width="{spot.width}px"
		style:height="{spot.height}px"
	></div>
	<div
		class={['menu anchored', { long, point: !anchor }]}
		style:position-anchor="--{uid}"
		role="menu"
		tabindex="-1"
		aria-label={title}
		bind:this={menu}
		{onkeydown}
		in:scale={{ start: 0.92, duration: 160, easing: cubicOut }}
		out:fade={{ duration: 100 }}
	>
		<div class="title">{title}</div>
		{#each items as item, i (i)}
			{#if item === 'separator'}
				<div class="sep" role="separator"></div>
			{:else}
				<button
					role={item.checked === undefined ? 'menuitem' : 'menuitemradio'}
					class={{ primary: item.primary, checked: item.checked }}
					aria-checked={item.checked}
					onclick={() => {
						onclose();
						anchor?.focus({ preventScroll: true });
						item.run();
					}}
				>
					{#if item.icon}<item.icon size={16} />{/if}
					<span class="truncate">{item.label}</span>
					{#if item.checked !== undefined}
						<span class="check">
							{#if item.checked}<Check size={15} strokeWidth={2.4} />{/if}
						</span>
					{/if}
				</button>
			{/if}
		{/each}
	</div>
</div>

<style>
	/* Not `visibility: hidden`: what is anchored to a hidden box is hidden too. */
	.spot {
		position: fixed;
		pointer-events: none;
	}
	.menu {
		z-index: 60;
		min-width: 210px;
		max-width: 300px;
		padding: 6px;
		border-radius: min(14px, var(--max-radius));
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow:
			0 18px 50px -12px rgb(0 0 0 / calc(0.6 * var(--depth))),
			0 2px 6px rgb(0 0 0 / calc(0.3 * var(--depth)));
		outline: none;
	}
	/* Touches the pointer. `.anchored` counts on 12 px of margin in all. */
	.menu.point {
		margin: 0 0 12px;
	}
	/* Room for the scrollbar in the width, so it doesn't cut labels short. */
	.menu.long {
		scrollbar-gutter: stable;
	}
	.title {
		padding: 6px 10px 6px;
		font-size: 12px;
		font-weight: 600;
		color: var(--text-3);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	button {
		display: flex;
		align-items: center;
		gap: 10px;
		width: 100%;
		height: 36px;
		padding: 0 10px;
		border-radius: min(9px, var(--max-radius));
		font-size: 14px;
		color: var(--text);
		text-align: left;
		outline: none;
		transition: background 120ms;
	}
	button :global(svg) {
		color: var(--text-2);
		flex: none;
	}
	button:hover,
	button:focus-visible {
		background: var(--surface-hover);
	}
	button.primary :global(svg),
	button.checked :global(svg) {
		color: var(--accent);
	}
	button.checked {
		font-weight: 600;
	}
	/* Radio items keep the tick at the far end. */
	.check {
		display: grid;
		width: 15px;
		margin-left: auto;
	}
	button.primary:hover,
	button.primary:focus-visible {
		background: color-mix(in oklab, var(--accent) 16%, transparent);
	}
	.sep {
		height: 1px;
		margin: 5px 6px;
		background: var(--border);
	}
</style>
