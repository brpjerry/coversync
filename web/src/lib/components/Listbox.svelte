<script lang="ts" generics="V extends string | number | null">
	import { untrack } from 'svelte';
	import type { ClassValue } from 'svelte/elements';
	import { fade, scale } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import Check from '@lucide/svelte/icons/check';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import { flat, move, place, typed, type Option, type OptionGroup } from '#lib/listbox.ts';

	interface Props {
		/** What it's for, read out with the value in use. */
		label: string;
		value: V;
		options: readonly (Option<V> | OptionGroup<V>)[];
		/** Another option was chosen. The value shown stays `value`. */
		onchoose: (value: V) => void;
		id?: string;
		tip?: string;
		/** `changed` and `elsewhere` mark it as they do inputs; `bare` leaves the box to what it's in. */
		class?: ClassValue;
		/** Its value has to change before saving. */
		invalid?: boolean;
	}
	let {
		label,
		value,
		options,
		onchoose,
		id,
		tip,
		class: className,
		invalid = false
	}: Props = $props();

	const uid = $props.id();
	let all = $derived(flat(options));
	let chosen = $derived(all.findIndex((o) => o.value === value));

	let button = $state<HTMLButtonElement>();
	let list = $state<HTMLElement>();
	let open = $state(false);
	/** The value of the option Enter chooses: the options can change while it's open. */
	let active = $state<V>();
	/** Where that option is, -1 for none. Never on a prompt: Tab would choose the option after it unseen. */
	let at = $derived(all.findIndex((o) => !o.disabled && o.value === active));
	/** Letters typed to jump to an option; a pause starts over. */
	let text = '';
	let textAt = 0;
	const PAUSE = 800;

	function show(start = chosen) {
		// Safari doesn't focus a button it clicks.
		button?.focus({ preventScroll: true });
		text = '';
		active = all[start]?.value;
		open = true;
	}
	function choose(i: number) {
		open = false;
		const option = all[i];
		if (option && !option.disabled && i !== chosen) onchoose(option.value);
	}
	/** Move to an option, by what was typed or (starting that over) by another key. */
	function go(to: number, by = '') {
		active = all[to]?.value;
		text = by;
		reveal(false);
	}
	/** Go to the option typed, with this key; false when there's none. */
	function jump(e: KeyboardEvent) {
		text = e.timeStamp - textAt < PAUSE ? text + e.key : e.key;
		textAt = e.timeStamp;
		const to = typed(all, text, at);
		if (to >= 0) go(to, text);
		return to >= 0;
	}

	/** Scroll the current option into the list's view, or to its middle. */
	function reveal(middle: boolean) {
		const option = list?.querySelectorAll<HTMLElement>('[role=option]')[at];
		if (!list || !option) return;
		const top = option.offsetTop;
		const bottom = top + option.offsetHeight;
		if (middle) list.scrollTop = (top + bottom - list.clientHeight) / 2;
		// With the first, whatever is over it: its group's name.
		else if (at === move(all, -1, 1)) list.scrollTop = 0;
		else if (top < list.scrollTop) list.scrollTop = top - 6;
		else if (bottom > list.scrollTop + list.clientHeight)
			list.scrollTop = bottom + 6 - list.clientHeight;
	}

	function onkeydown(e: KeyboardEvent) {
		if (e.isComposing) return;
		const chord = e.ctrlKey || e.metaKey;
		const letter = e.key.length === 1 && !chord && !e.altKey;
		if (e.repeat && ['Enter', ' ', 'Escape'].includes(e.key)) {
			// Held down, it has done its work: the dialog would save what was just chosen, or close.
		} else if (!open) {
			if (chord) {
				// Such as Ctrl+Enter, which saves, and would click the button too.
				if (e.key === 'Enter') e.preventDefault();
				return;
			}
			if (e.key === 'Enter' || e.key === ' ' || e.key === 'ArrowDown' || e.key === 'ArrowUp')
				show();
			else if (e.key === 'Home') show(move(all, -1, 1));
			else if (e.key === 'End') show(move(all, all.length, -1));
			else if (letter) {
				show();
				jump(e);
			} else return;
		} else if (e.key === 'Tab') {
			// Chooses, and moves on as it would.
			choose(at);
			return;
		} else if (e.key === 'Escape') open = false;
		else if (e.key === 'Enter' || e.key === ' ') {
			// A space can be typed as well, where an option has one there.
			const typing = e.key === ' ' && text && e.timeStamp - textAt < PAUSE;
			if (!typing || !jump(e)) choose(at);
		} else if (e.key === 'ArrowDown') go(move(all, at, 1));
		else if (e.key === 'ArrowUp') go(at < 0 ? move(all, all.length, -1) : move(all, at, -1));
		else if (e.key === 'PageDown') go(move(all, at, 10));
		else if (e.key === 'PageUp') go(move(all, at, -10));
		else if (e.key === 'Home') go(move(all, -1, 1));
		else if (e.key === 'End') go(move(all, all.length, -1));
		else if (letter) jump(e);
		else return;
		// Not the dialog's or page's key as well.
		e.preventDefault();
		e.stopPropagation();
	}
	function onkeyup(e: KeyboardEvent) {
		// A button is clicked as Space comes up.
		if (e.key === ' ') e.preventDefault();
	}

	/** Shows the list over everything else, and keeps it by the button while it's open. */
	function shown(layer: HTMLElement) {
		// The top layer: no dialog's scrolling or movement clips or shifts it, and
		// it's still in the dialog for screen readers, which ignore what's outside.
		layer.showPopover?.();
		const follow = () => {
			if (!button || !list) return;
			const r = button.getBoundingClientRect();
			// Gone, with a dialog hidden for another one, or out of the window.
			if ((!r.width && !r.height) || r.bottom < 0 || r.top > innerHeight) return (open = false);
			list.style.minWidth = `${Math.min(r.width, innerWidth - 16)}px`;
			const p = place(
				r,
				{
					width: list.offsetWidth,
					height: list.scrollHeight + list.offsetHeight - list.clientHeight
				},
				{ width: innerWidth, height: innerHeight }
			);
			list.style.left = `${p.left}px`;
			list.style.top = `${p.top}px`;
			list.style.maxHeight = `${p.height}px`;
			list.style.transformOrigin = p.above ? 'bottom' : 'top';
		};
		untrack(() => {
			follow();
			reveal(true);
		});
		let frame = requestAnimationFrame(function next() {
			follow();
			frame = requestAnimationFrame(next);
		});
		// Scrolling what the button is in is moving on from it.
		const scrolled = (e: Event) => {
			if (button && (e.target as Node).contains(button)) open = false;
		};
		addEventListener('scroll', scrolled, true);
		return () => {
			cancelAnimationFrame(frame);
			removeEventListener('scroll', scrolled, true);
		};
	}
</script>

<button
	bind:this={button}
	type="button"
	{id}
	data-tip={tip}
	class={['listbox', className, { invalid }]}
	role="combobox"
	aria-label={label}
	aria-haspopup="listbox"
	aria-expanded={open}
	aria-controls={open ? `${uid}-list` : undefined}
	aria-activedescendant={open && at >= 0 ? `${uid}-${at}` : undefined}
	aria-invalid={invalid || undefined}
	onclick={() => (open ? (open = false) : show())}
	onblur={() => (open = false)}
	{onkeydown}
	{onkeyup}
>
	<span class="text">{all[chosen]?.label ?? ''}</span>
	<span class="chev" aria-hidden="true"><ChevronDown size={15} /></span>
</button>

{#snippet row(option: Option<V>, i: number)}
	<!-- svelte-ignore a11y_click_events_have_key_events (the button has the focus, and the keys) -->
	<!-- svelte-ignore a11y_interactive_supports_focus -->
	<div
		id="{uid}-{i}"
		class={['option', { at: i === at }]}
		role="option"
		aria-selected={i === chosen}
		aria-disabled={option.disabled}
		onclick={() => !option.disabled && choose(i)}
		onpointermove={() => !option.disabled && at !== i && (active = option.value)}
	>
		<span>{option.label}</span>
		{#if i === chosen && !option.disabled}
			<span class="check"><Check size={15} strokeWidth={2.4} /></span>
		{/if}
	</div>
{/snippet}

{#if open}
	<!-- Fills the window, so a click outside the list closes it and does nothing else. -->
	<!-- svelte-ignore a11y_click_events_have_key_events -->
	<div
		class="layer"
		role="presentation"
		popover="manual"
		{@attach shown}
		onmousedown={(e) => e.preventDefault()}
		onclick={(e) => {
			// Not a click on the label it can be in, which would open it again.
			e.preventDefault();
			e.stopPropagation();
			if (e.target === e.currentTarget) open = false;
		}}
		out:fade={{ duration: 100 }}
	>
		<div
			bind:this={list}
			id="{uid}-list"
			class="list"
			role="listbox"
			aria-label={label}
			in:scale={{ start: 0.96, duration: 140, easing: cubicOut }}
		>
			{#each options as item, n (n)}
				{#if 'options' in item}
					{#if item.options.length}
						<div role="group" aria-labelledby="{uid}-group-{n}">
							<div class="group" id="{uid}-group-{n}">{item.label}</div>
							{#each item.options as option (option.value)}
								{@render row(option, all.indexOf(option))}
							{/each}
						</div>
					{/if}
				{:else}
					{@render row(item, all.indexOf(item))}
				{/if}
			{/each}
		</div>
	</div>
{/if}

<style>
	/* A box like the inputs'. What it's in sets its size (--listbox-*). */
	.listbox {
		display: flex;
		align-items: center;
		gap: 8px;
		width: var(--listbox-width, 100%);
		min-width: 0;
		height: var(--listbox-height, 40px);
		padding: var(--listbox-padding, 0 10px 0 12px);
		border-radius: var(--listbox-radius, var(--radius-sm));
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
		font-size: var(--listbox-font-size, inherit);
		font-weight: var(--listbox-font-weight, 400);
		text-align: left;
		outline: none;
		transition:
			border-color 160ms,
			background 160ms,
			box-shadow 200ms;
	}
	.listbox:hover {
		border-color: var(--border-strong);
	}
	.listbox.elsewhere {
		border-color: var(--warn-border);
		background: color-mix(in oklab, var(--warn-surface) 70%, var(--surface));
	}
	.listbox.changed {
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 8%, var(--surface));
	}
	/* Edited here and changed elsewhere too: the edit is on top. */
	.listbox.changed.elsewhere {
		background: color-mix(in oklab, var(--warn-surface) 70%, var(--surface));
	}
	.listbox:focus,
	.listbox[aria-expanded='true'] {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		background: var(--bg-raised);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	/* Focused too: the dialog opens on it. */
	.listbox.invalid {
		border-color: color-mix(in oklab, var(--danger) 70%, transparent);
		background: color-mix(in oklab, var(--danger) 7%, var(--surface));
	}
	.listbox.bare {
		height: 100%;
		border: 0;
		border-radius: inherit;
		background: none;
		box-shadow: none;
	}
	.text {
		flex: 1;
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.chev {
		display: grid;
		flex: none;
		color: var(--text-3);
	}

	/* As the sort menu looks (ContextMenu). */
	.layer {
		position: fixed;
		inset: 0;
		z-index: 1000;
		width: auto;
		height: auto;
		margin: 0;
		padding: 0;
		border: 0;
		overflow: hidden;
		background: none;
		color: var(--text);
		cursor: default;
	}
	.list {
		position: absolute;
		width: max-content;
		max-width: min(560px, 100vw - 16px);
		overflow-y: auto;
		overscroll-behavior: contain;
		padding: 6px;
		border-radius: 14px;
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow:
			0 18px 50px -12px rgb(0 0 0 / 0.6),
			0 2px 6px rgb(0 0 0 / 0.3);
		font-family: var(--font);
		font-size: 14px;
		font-weight: 400;
		text-align: left;
	}
	.option {
		display: flex;
		align-items: center;
		gap: 10px;
		min-height: 36px;
		padding: 7px 10px;
		border-radius: 9px;
		line-height: 1.4;
		overflow-wrap: anywhere;
		cursor: pointer;
	}
	@media (pointer: coarse) {
		/* Room for a finger. */
		.option {
			min-height: 44px;
		}
		/* Safari on phones only clicks what has a pointer. */
		.layer {
			cursor: pointer;
		}
	}
	.option.at {
		background: var(--surface-hover);
	}
	/* High contrast drops the backgrounds and shadows that show where the keys are. */
	@media (forced-colors: active) {
		.listbox:focus,
		.option.at {
			outline: 2px solid Highlight;
			outline-offset: -2px;
		}
	}
	.option[aria-selected='true'] {
		font-weight: 600;
	}
	.option[aria-disabled] {
		color: var(--text-3);
		font-weight: 400;
		cursor: default;
	}
	.check {
		display: grid;
		flex: none;
		margin-left: auto;
		color: var(--accent);
	}
	.group {
		padding: 10px 10px 4px;
		font-size: 12px;
		font-weight: 600;
		color: var(--text-3);
	}
	[role='group']:first-child .group {
		padding-top: 6px;
	}
</style>
