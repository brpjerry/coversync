// @vitest-environment jsdom
import { flushSync, mount, tick, unmount } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import AutocompleteInput from './AutocompleteInput.svelte';

Element.prototype.scrollIntoView = () => {}; // Not in jsdom.

let component: Record<string, unknown> | undefined;
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
});

function field(options?: string[]) {
	const props = $state({ value: '', options, inputmode: 'numeric' as const });
	component = mount(AutocompleteInput, { target: document.body, props });
	const input = document.querySelector('input')!;
	input.focus();
	flushSync();
	return { props, input };
}

// Bugs caught: 0, False positives: 0
it('is a plain text field without values to suggest', () => {
	const { input } = field();
	expect(input.role).toBeNull();
	expect(input.ariaExpanded).toBeNull();
	expect(input.inputMode).toBe('numeric');
});

// Bugs caught: 0, False positives: 0
it('highlights one suggestion, by keys or by pointer, and Enter takes it', async () => {
	const { props, input } = field(['Anime', 'Classical', 'Rock']);
	const press = async (key: string) => {
		input.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
		await tick();
	};
	const options = () => [...document.querySelectorAll('[role=option]')];
	const highlighted = () =>
		options().flatMap((o) => (o.classList.contains('active') ? [o.textContent!.trim()] : []));

	expect(input.role).toBe('combobox');
	expect(options()).toHaveLength(3);
	expect(highlighted()).toEqual([]);
	await press('ArrowDown');
	expect(highlighted()).toEqual(['Anime']);
	options()[2].dispatchEvent(new PointerEvent('pointermove', { bubbles: true }));
	await tick();
	expect(highlighted()).toEqual(['Rock']);
	await press('ArrowUp');
	expect(highlighted()).toEqual(['Classical']);
	await press('Enter');
	expect(props.value).toBe('Classical');
	expect(options()).toHaveLength(0);
});

// Bugs caught: 0, False positives: 0
it('Escape closes the suggestions first, and only then what is around the field', async () => {
	const { input } = field(['Anime']);
	const outside = vi.fn();
	window.addEventListener('keydown', outside);
	const escape = () => {
		input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
		flushSync();
	};
	escape();
	expect(document.querySelector('[role=option]')).toBeNull();
	expect(outside).not.toHaveBeenCalled();
	escape();
	expect(outside).toHaveBeenCalledOnce();
	window.removeEventListener('keydown', outside);
});
