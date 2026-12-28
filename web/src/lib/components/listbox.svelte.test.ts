// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { Option, OptionGroup } from '#lib/listbox.ts';
import Listbox from './Listbox.svelte';

type Value = string | null;
let props: {
	label: string;
	value: Value;
	options: (Option<Value> | OptionGroup<Value>)[];
	onchoose: (v: Value) => void;
};
let chosen: Value[];
let outer: string[];
/** Say whether the button is in view. */
let see: (inView: boolean) => void;
let component: Record<string, unknown> | undefined;

beforeEach(() => {
	// Not in jsdom: transitions are over at once.
	Element.prototype.animate = function () {
		const animation = { cancel() {}, onfinish: null as (() => void) | null };
		queueMicrotask(() => animation.onfinish?.());
		return animation as unknown as Animation;
	};
	// Nor layout: the button is in the window until the test says otherwise.
	vi.stubGlobal(
		'IntersectionObserver',
		class {
			constructor(private tell: (seen: { isIntersecting: boolean }[]) => void) {}
			observe(target: Element) {
				see = (isIntersecting) => target === button() && this.tell([{ isIntersecting }]);
				see(true);
			}
			disconnect() {}
		}
	);
	chosen = [];
	outer = [];
	// Keys that the dialog or page around it gets.
	window.onkeydown = (e) => void outer.push(e.key);
});
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
	document.body.innerHTML = '';
	vi.unstubAllGlobals();
});

const collections: Option<Value>[] = [
	{ value: null, label: 'Differs per track' },
	{ value: '', label: 'None' },
	{ value: 'Albums', label: 'Albums' },
	{ value: 'Live recordings', label: 'Live recordings' },
	{ value: 'Live sets', label: 'Live sets' }
];

function show(value: Value, options: (typeof props)['options'] = collections) {
	const state = $state({
		label: 'Collection',
		value,
		options,
		onchoose(v: Value) {
			chosen.push(v);
			props.value = v;
		}
	});
	props = state;
	component = mount(Listbox<Value>, { target: document.body, props });
	flushSync();
	button().focus();
}
const button = () => document.querySelector<HTMLButtonElement>('[role=combobox]')!;
const list = () => document.querySelector('[role=listbox]:not([inert] *)');
const isOpen = () => button().getAttribute('aria-expanded') === 'true';
const current = () => {
	const id = button().getAttribute('aria-activedescendant');
	return id && document.getElementById(id)?.textContent?.trim();
};
/** Press keys one after another; true for each the browser would still act on. */
function press(...keys: (string | KeyboardEventInit)[]) {
	return keys.map((k) => {
		const init = typeof k === 'string' ? { key: k } : k;
		const left = button().dispatchEvent(
			new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })
		);
		flushSync();
		return left;
	});
}
function click(el: Element) {
	el.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
	flushSync();
}

// Bugs caught: 0, False positives: 0
it('tells screen readers its label, its value and the option chosen', () => {
	show('Albums');
	expect(button().getAttribute('aria-label')).toBe('Collection');
	expect(button().textContent?.trim()).toBe('Albums');
	expect(button().getAttribute('aria-haspopup')).toBe('listbox');
	expect(isOpen()).toBe(false);

	press('Enter');
	expect(isOpen()).toBe(true);
	expect(list()?.id).toBe(button().getAttribute('aria-controls'));
	expect(list()?.getAttribute('aria-label')).toBe('Collection');
	const options = [...list()!.querySelectorAll('[role=option]')];
	expect(options.map((o) => o.textContent?.trim())).toEqual(collections.map((o) => o.label));
	expect(options.map((o) => o.getAttribute('aria-selected') === 'true')).toEqual(
		collections.map((o) => o.value === 'Albums')
	);
	// Moving through the list reads each option out, and chooses none.
	expect(current()).toBe('Albums');
	press('ArrowDown');
	expect(current()).toBe('Live recordings');
	expect(options[2].getAttribute('aria-selected')).toBe('true');
	expect(chosen).toEqual([]);
});

// Bugs caught: 0, False positives: 0
it('opens with Enter, Space and the arrows, on the value it has', () => {
	show('Albums');
	for (const key of ['Enter', ' ', 'ArrowDown', 'ArrowUp']) {
		press(key);
		expect(isOpen(), key).toBe(true);
		expect(current(), key).toBe('Albums');
		press('Escape');
		expect(isOpen(), key).toBe(false);
	}
	expect(chosen).toEqual([]);
	// None of those keys were the dialog's too.
	expect(outer).toEqual([]);
});

// Bugs caught: 0, False positives: 0
it('moves with the arrows, Home and End, and chooses with Enter and Space', () => {
	show('Albums');
	press('Enter', 'ArrowUp', 'Enter');
	expect(chosen).toEqual(['']);
	expect(button().textContent?.trim()).toBe('None');
	press('Enter', 'End');
	expect(current()).toBe('Live sets');
	press('ArrowDown');
	expect(current()).toBe('Live sets');
	press(' ');
	press('Enter', 'Home', 'Enter');
	expect(chosen).toEqual(['', 'Live sets', null]);
	expect(isOpen()).toBe(false);
	expect(document.activeElement).toBe(button());
});

// Bugs caught: 0, False positives: 0
it('chooses with Tab and lets it move on', () => {
	show('');
	expect(press('Enter', 'ArrowDown', 'Tab').at(-1)).toBe(true);
	expect(chosen).toEqual(['Albums']);
	expect(isOpen()).toBe(false);
	// The dialog keeps focus inside itself with it.
	expect(outer).toEqual(['Tab']);
});

// Bugs caught: 0, False positives: 0
it('jumps to what is typed, open or not', () => {
	show('');
	press('l');
	expect(isOpen()).toBe(true);
	expect(current()).toBe('Live recordings');
	press('i', 'v', 'e', ' ', 's');
	expect(current()).toBe('Live sets');
	expect(chosen).toEqual([]);
	press('Enter');
	expect(chosen).toEqual(['Live sets']);
});

// Bugs caught: 0, False positives: 0
it('leaves its keys to the dialog around it when they are not its own', () => {
	show('');
	press({ key: 'Enter', ctrlKey: true }, { key: 'ArrowRight', altKey: true }, 'Escape', 'Tab');
	expect(outer).toEqual(['Enter', 'ArrowRight', 'Escape', 'Tab']);
	expect(isOpen()).toBe(false);
	// Open, Ctrl+Enter chooses: nothing is saved with a value not seen yet.
	outer = [];
	press('Enter', 'ArrowDown', { key: 'Enter', ctrlKey: true });
	expect(chosen).toEqual(['Albums']);
	expect(outer).toEqual([]);
});

// Bugs caught: 0, False positives: 0
it('acts once on a key held down', () => {
	show('');
	const held = { key: 'Enter', ctrlKey: true };
	// The dialog around it would save what was only just chosen.
	press('Enter', 'ArrowDown', held, { ...held, repeat: true });
	expect(chosen).toEqual(['Albums']);
	expect(outer).toEqual([]);
	press('Enter', { key: 'Enter', repeat: true });
	expect(isOpen()).toBe(true);
	press('Escape', { key: 'Escape', repeat: true });
	expect(isOpen()).toBe(false);
	expect(outer).toEqual([]);
	// Pressed anew it's the dialog's, and never a click on the button as well.
	expect(press(held)).toEqual([false]);
	expect(outer).toEqual(['Enter']);
	expect(isOpen()).toBe(false);
	// Moving is what holding a key is for.
	press('Enter', 'Home', { key: 'ArrowDown', repeat: true }, { key: 'ArrowDown', repeat: true });
	expect(current()).toBe('Albums');
});

// Bugs caught: 0, False positives: 0
it('starts typing over once moved, and chooses with a Space no option has there', () => {
	show('');
	press('l', 'ArrowDown');
	expect(current()).toBe('Live sets');
	press('a');
	expect(current()).toBe('Albums');
	press(' ');
	expect(chosen).toEqual(['Albums']);
	expect(isOpen()).toBe(false);
	press('l', 'ArrowDown', ' ');
	expect(chosen).toEqual(['Albums', 'Live sets']);
});

// Bugs caught: 0, False positives: 0
it('stays on its option when the options change under it', () => {
	show('');
	press('Enter', 'ArrowDown', 'ArrowDown');
	expect(current()).toBe('Live recordings');
	props.options = collections.filter((o) => o.value !== 'Albums');
	flushSync();
	expect(current()).toBe('Live recordings');
	// Gone itself, it leaves none to choose.
	props.options = collections.filter((o) => o.value !== 'Live recordings');
	flushSync();
	expect(current()).toBeNull();
	press('Tab');
	expect(chosen).toEqual([]);
});

// Bugs caught: 0, False positives: 0
it('never chooses a prompt, nor an option not looked at yet', () => {
	show('', [
		{ value: '', label: 'Choose a device', disabled: true },
		{ value: '1', label: 'Phone' },
		{ value: '2', label: 'Tablet' }
	]);
	expect(button().textContent?.trim()).toBe('Choose a device');
	press('Enter', 'Tab');
	press('Enter', 'Enter');
	expect(chosen).toEqual([]);

	press('Enter');
	const prompt = list()!.querySelector('[role=option]')!;
	expect(prompt.getAttribute('aria-disabled')).toBe('true');
	click(prompt);
	expect(isOpen()).toBe(true);
	press('ArrowDown', 'ArrowUp', 'Home', 'c');
	expect(current()).toBe('Phone');
	press('Enter');
	expect(chosen).toEqual(['1']);
});

// Bugs caught: 0, False positives: 0
it('names its groups and leaves out empty ones', () => {
	show('', [
		{ value: '', label: 'Choose a tag…' },
		{ label: 'People', options: [{ value: 'composer', label: 'Composer' }] },
		{ label: 'Dates', options: [] },
		{ label: 'Other', options: [{ value: 'isrc', label: 'ISRC' }] }
	]);
	press('Enter');
	const groups = [...list()!.querySelectorAll('[role=group]')];
	expect(
		groups.map((g) => document.getElementById(g.getAttribute('aria-labelledby')!)?.textContent)
	).toEqual(['People', 'Other']);
	press('End', 'Enter');
	expect(chosen).toEqual(['isrc']);
});

// Bugs caught: 0, False positives: 0
it('opens, chooses and closes with the pointer', () => {
	show('');
	click(button());
	expect(isOpen()).toBe(true);
	click(list()!.querySelectorAll('[role=option]')[2]);
	expect(chosen).toEqual(['Albums']);
	expect(isOpen()).toBe(false);
	// Choosing the value it has changes nothing, and outside the list only closes it.
	click(button());
	click(list()!.querySelectorAll('[role=option]')[2]);
	click(button());
	click(list()!.parentElement!);
	expect(isOpen()).toBe(false);
	expect(chosen).toEqual(['Albums']);
});

// Bugs caught: 0, False positives: 0
it('works inside its label', () => {
	const label = document.createElement('label');
	document.body.append(label);
	show('');
	label.append(...document.body.querySelectorAll('.listbox'));
	click(label);
	expect(isOpen()).toBe(true);
	label.append(list()!.parentElement!);
	// A click in the list isn't one on the label, which would open it again.
	click(list()!.querySelectorAll('[role=option]')[2]);
	expect(chosen).toEqual(['Albums']);
	expect(isOpen()).toBe(false);
});

// Bugs caught: 0, False positives: 0
it('closes when its button goes out of view', () => {
	show('Albums');
	button().click();
	flushSync();
	expect(isOpen()).toBe(true);
	see(false);
	flushSync();
	expect(isOpen()).toBe(false);
	expect(chosen).toEqual([]);
});

// Bugs caught: 0, False positives: 0
it('closes without choosing when it loses the focus', () => {
	show('');
	press('Enter', 'ArrowDown');
	button().blur();
	flushSync();
	expect(isOpen()).toBe(false);
	expect(chosen).toEqual([]);
});
