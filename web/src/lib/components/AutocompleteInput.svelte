<script lang="ts">
	import { tick } from 'svelte';
	import type { ClassValue, HTMLInputAttributes } from 'svelte/elements';
	import { filterSuggestions } from '#lib/autocomplete.ts';

	interface Props extends HTMLInputAttributes {
		value: string;
		/** Values to suggest. Without any it's a plain text field. */
		options?: readonly string[];
		class?: ClassValue;
	}
	let {
		value = $bindable(''),
		options = [],
		readonly = false,
		class: className,
		...rest
	}: Props = $props();

	const uid = $props.id();
	const listboxId = `ac-list-${uid}`;

	let inputEl = $state<HTMLInputElement>();
	let menuEl = $state<HTMLUListElement>();
	let open = $state(false);
	let highlighted = $state<string>();
	let pos = $state<{ top: number; left: number; width: number; maxHeight: number; above: boolean }>(
		{
			top: 0,
			left: 0,
			width: 200,
			maxHeight: 220,
			above: false
		}
	);

	let menuAccent = $state('');

	const MAX_SHOWN = 100;
	let filtered = $derived(filterSuggestions(options, value).slice(0, MAX_SHOWN));
	let active = $derived(highlighted === undefined ? -1 : filtered.indexOf(highlighted));
	let shown = $derived(open && !readonly && filtered.length > 0);

	/** What makes it a combo box to a screen reader. */
	let combobox = $derived(
		options.length
			? ({
					role: 'combobox',
					'aria-autocomplete': 'list',
					'aria-expanded': shown,
					'aria-controls': shown ? listboxId : undefined,
					'aria-activedescendant': shown && active >= 0 ? `${listboxId}-opt-${active}` : undefined
				} as const)
			: {}
	);

	function updatePos() {
		if (!inputEl) return;
		const r = inputEl.getBoundingClientRect();
		const gap = 4;
		const spaceBelow = window.innerHeight - r.bottom - gap - 12;
		const spaceAbove = r.top - gap - 12;
		const above = spaceBelow < 160 && spaceAbove > spaceBelow;
		const maxHeight = Math.max(96, Math.min(240, above ? spaceAbove : spaceBelow));
		const width = Math.max(r.width, 160);
		const top = above ? r.top - gap : r.bottom + gap;
		const left = Math.max(8, Math.min(r.left, window.innerWidth - width - 8));
		if (
			top !== pos.top ||
			left !== pos.left ||
			width !== pos.width ||
			maxHeight !== pos.maxHeight ||
			above !== pos.above
		) {
			pos = { top, left, width, maxHeight, above };
		}
		const accent = getComputedStyle(inputEl).getPropertyValue('--accent').trim();
		if (accent !== menuAccent) menuAccent = accent;
	}

	function portal(node: HTMLElement) {
		document.body.appendChild(node);
		return () => node.remove();
	}

	// Follow the input while open: scrolls, transitions, and reflows all move it.
	$effect(() => {
		if (!shown) return;
		updatePos();
		let frame = requestAnimationFrame(function follow() {
			updatePos();
			frame = requestAnimationFrame(follow);
		});
		return () => cancelAnimationFrame(frame);
	});

	function close() {
		open = false;
		highlighted = undefined;
	}

	function pick(option: string) {
		value = option;
		close();
	}

	function oninput(e: Event & { currentTarget: HTMLInputElement }) {
		value = e.currentTarget.value;
		open = true;
		highlighted = undefined;
	}

	async function onkeydown(e: KeyboardEvent) {
		if (e.isComposing || e.keyCode === 229) return;
		const choice = shown ? filtered[active] : undefined;
		if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && !readonly && filtered.length) {
			e.preventDefault();
			open = true;
			const last = filtered.length - 1;
			if (e.key === 'ArrowDown') highlighted = filtered[active < last ? active + 1 : 0];
			else highlighted = filtered[active > 0 ? active - 1 : last];
			await tick();
			menuEl?.children[active]?.scrollIntoView({ block: 'nearest' });
		} else if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && choice !== undefined) {
			e.preventDefault();
			e.stopPropagation();
			pick(choice);
		} else if (e.key === 'Escape' && shown) {
			e.preventDefault();
			e.stopPropagation();
			close();
		}
	}
</script>

<input
	{...rest}
	{...combobox}
	bind:this={inputEl}
	class={['input', className]}
	{value}
	{readonly}
	autocomplete="off"
	spellcheck="false"
	onfocus={() => (open = true)}
	onblur={close}
	{oninput}
	{onkeydown}
/>

{#if shown}
	<ul
		{@attach portal}
		bind:this={menuEl}
		id={listboxId}
		class={['ac-menu', { above: pos.above }]}
		role="listbox"
		style:top="{pos.top}px"
		style:left="{pos.left}px"
		style:width="{pos.width}px"
		style:max-height="{pos.maxHeight}px"
		style:--accent={menuAccent || undefined}
		onmousedown={(e) => e.preventDefault()}
	>
		{#each filtered as opt, idx (opt)}
			<li
				id="{listboxId}-opt-{idx}"
				class={['ac-option truncate', { active: idx === active }]}
				role="option"
				aria-selected={idx === active}
				onmousedown={() => pick(opt)}
				onpointermove={() => (highlighted = opt)}
			>
				{opt}
			</li>
		{/each}
	</ul>
{/if}

<style>
	.ac-menu {
		position: fixed;
		z-index: 1000;
		margin: 0;
		padding: 4px;
		list-style: none;
		overflow-y: auto;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border-strong);
		background: var(--bg-raised);
		color: var(--text);
		box-shadow: var(--shadow);
		font-size: 14px;
	}
	.ac-menu.above {
		transform: translateY(-100%);
	}
	.ac-option {
		padding: 7px 10px;
		border-radius: 6px;
		cursor: pointer;
		transition: background 100ms;
	}
	.ac-option.active {
		background: color-mix(in oklab, var(--accent) 16%, var(--surface-hover));
	}
</style>
