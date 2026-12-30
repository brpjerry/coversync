<script lang="ts">
	import { tick } from 'svelte';
	import type { ClassValue, HTMLInputAttributes } from 'svelte/elements';
	import { measure } from '#lib/anchored.ts';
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

	let menuEl = $state<HTMLUListElement>();
	let open = $state(false);
	let highlighted = $state<string>();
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
		if (e.isComposing) return;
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
	class={['input', className]}
	style:anchor-name="--{uid}"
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
		{@attach (list) => list.showPopover?.()}
		{@attach (list) => {
			void filtered;
			measure(list, 240);
		}}
		bind:this={menuEl}
		id={listboxId}
		class="ac-menu anchored"
		style:position-anchor="--{uid}"
		role="listbox"
		popover="manual"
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
		width: max(anchor-size(width), 160px);
		padding: 4px;
		list-style: none;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border-strong);
		background: var(--bg-raised);
		color: var(--text);
		box-shadow: var(--shadow);
		font-size: 14px;
		font-weight: 400;
	}
	.ac-option {
		padding: 7px 10px;
		border-radius: min(6px, var(--max-radius));
		cursor: pointer;
		transition: background 100ms;
	}
	.ac-option.active {
		background: color-mix(in oklab, var(--accent) 16%, var(--surface-hover));
	}
</style>
