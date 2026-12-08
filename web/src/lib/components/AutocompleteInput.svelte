<script lang="ts">
	import { tick } from 'svelte';
	import { filterSuggestions } from '#lib/autocomplete.ts';

	interface Props {
		value: string;
		options?: readonly string[];
		id?: string;
		placeholder?: string;
		disabled?: boolean;
		readonly?: boolean;
		title?: string;
		ariaLabel?: string;
		inputmode?: 'text' | 'numeric' | 'decimal' | 'search' | 'email' | 'tel' | 'url' | 'none';
		class?: string;
		onchangeValue?: (value: string) => void;
	}
	let {
		value = $bindable(''),
		options = [],
		id,
		placeholder = '',
		disabled = false,
		readonly = false,
		title,
		ariaLabel,
		inputmode,
		class: className = '',
		onchangeValue
	}: Props = $props();

	const uid = $props.id();
	const listboxId = `ac-list-${uid}`;

	let inputEl = $state<HTMLInputElement>();
	let menuEl = $state<HTMLUListElement>();
	let open = $state(false);
	let active = $state(-1);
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
	let shown = $derived(open && !disabled && !readonly && filtered.length > 0);

	// Keep active index in bounds when filtering narrows the list.
	$effect(() => {
		if (open && active >= filtered.length) active = filtered.length - 1;
	});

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
		return {
			destroy() {
				node.remove();
			}
		};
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

	function setValue(next: string) {
		value = next;
		onchangeValue?.(next);
	}

	function pick(option: string) {
		setValue(option);
		open = false;
		active = -1;
	}

	function onfocus() {
		if (disabled || readonly) return;
		open = true;
		active = -1;
		updatePos();
	}

	function onblur() {
		open = false;
		active = -1;
	}

	function oninput(e: Event) {
		const next = (e.currentTarget as HTMLInputElement).value;
		setValue(next);
		open = true;
		active = -1;
		updatePos();
	}

	async function scrollActiveIntoView() {
		await tick();
		if (active < 0 || !menuEl) return;
		const el = menuEl.children[active] as HTMLElement | undefined;
		el?.scrollIntoView({ block: 'nearest' });
	}

	function onkeydown(e: KeyboardEvent) {
		if (disabled || readonly || e.isComposing || e.keyCode === 229) return;
		if (e.key === 'ArrowDown') {
			if (!filtered.length) return;
			e.preventDefault();
			if (!open) {
				open = true;
				active = 0;
				updatePos();
			} else {
				active = (active + 1) % filtered.length;
			}
			void scrollActiveIntoView();
		} else if (e.key === 'ArrowUp') {
			if (!filtered.length) return;
			e.preventDefault();
			if (!open) {
				open = true;
				active = filtered.length - 1;
				updatePos();
			} else {
				active = active <= 0 ? filtered.length - 1 : active - 1;
			}
			void scrollActiveIntoView();
		} else if (
			e.key === 'Enter' &&
			!e.ctrlKey &&
			!e.metaKey &&
			shown &&
			active >= 0 &&
			filtered[active] !== undefined
		) {
			e.preventDefault();
			e.stopPropagation();
			pick(filtered[active]);
		} else if (e.key === 'Escape' && shown) {
			e.preventDefault();
			e.stopPropagation();
			open = false;
			active = -1;
		} else if (e.key === 'Tab') {
			open = false;
			active = -1;
		}
	}
</script>

<div class="ac">
	<input
		bind:this={inputEl}
		{id}
		class={className}
		{value}
		{placeholder}
		{disabled}
		{readonly}
		{title}
		aria-label={ariaLabel}
		{inputmode}
		role="combobox"
		aria-autocomplete="list"
		aria-expanded={shown}
		aria-controls={shown ? listboxId : undefined}
		aria-activedescendant={shown && active >= 0 ? `${listboxId}-opt-${active}` : undefined}
		autocomplete="off"
		spellcheck="false"
		{onfocus}
		{onblur}
		{oninput}
		{onkeydown}
	/>
</div>

{#if shown}
	<ul
		use:portal
		bind:this={menuEl}
		id={listboxId}
		class="ac-menu"
		class:above={pos.above}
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
				class="ac-option"
				class:active={idx === active}
				role="option"
				aria-selected={idx === active}
				onmousedown={(e) => {
					e.preventDefault();
					pick(opt);
				}}
				onmouseenter={() => (active = idx)}
			>
				{opt}
			</li>
		{/each}
	</ul>
{/if}

<style>
	.ac {
		width: 100%;
		min-width: 0;
	}
	input {
		width: 100%;
		height: var(--ac-height, 38px);
		padding: 0 12px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-size: var(--ac-font-size, inherit);
		outline: none;
		transition:
			border-color 180ms,
			background 180ms,
			box-shadow 200ms;
	}
	input::placeholder {
		color: var(--text-3);
	}
	input.italic-placeholder::placeholder {
		font-style: italic;
	}
	input:hover:not(:disabled):not(:read-only) {
		border-color: var(--border-strong);
	}
	input:focus {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		background: var(--bg-raised);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	input.missing {
		border-color: color-mix(in oklab, var(--danger) 70%, transparent);
		background: color-mix(in oklab, var(--danger) 7%, var(--surface));
		animation: flag 1.2s var(--ease-out) 250ms 1;
	}
	input.missing::placeholder {
		color: color-mix(in oklab, var(--danger) 70%, var(--text-3));
	}
	@keyframes flag {
		30% {
			box-shadow: 0 0 0 5px color-mix(in oklab, var(--danger) 25%, transparent);
		}
	}
	input.elsewhere {
		border-color: var(--warn-border);
		background: color-mix(in oklab, var(--warn-surface) 70%, var(--surface));
	}
	input.changed {
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 8%, var(--surface));
	}
	input.changed.elsewhere {
		background: color-mix(in oklab, var(--warn-surface) 70%, var(--surface));
	}
	input.invalid {
		border-color: var(--danger);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--danger) 18%, transparent);
	}
	input:disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}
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
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		transition: background 100ms;
	}
	.ac-option.active,
	.ac-option:hover {
		background: color-mix(in oklab, var(--accent) 16%, var(--surface-hover));
	}
</style>
