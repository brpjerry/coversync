// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Tooltip from './Tooltip.svelte';

let component: Record<string, unknown>;
/** Not in jsdom: whether the popover is open. */
let open = false;
beforeEach(() => {
	vi.useFakeTimers();
	HTMLElement.prototype.showPopover = () => (open = true);
	HTMLElement.prototype.hidePopover = () => (open = false);
	document.body.innerHTML =
		'<button data-tip="Choose a folder first"><b>Move</b></button><p data-tip>Long name</p>';
	component = mount(Tooltip, { target: document.body });
	flushSync();
});
afterEach(() => {
	unmount(component);
	vi.useRealTimers();
});

const button = () => document.querySelector('button')!;
const shown = () => {
	flushSync();
	return open ? document.querySelector('[role="tooltip"]')!.textContent : null;
};
/** Rest the mouse, or a finger, on an element for a while. */
function rest(on: Element, pointerType = 'mouse') {
	on.dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType }));
	vi.advanceTimersByTime(2000);
}

// Bugs caught: 0, False positives: 0
it('shows for what the mouse rests on, until it is pressed or left', () => {
	button().dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType: 'mouse' }));
	expect(shown()).toBeNull();
	vi.advanceTimersByTime(2000);
	expect(shown()).toBe('Choose a folder first');
	button().dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
	expect(shown()).toBeNull();
	rest(button().firstElementChild!);
	expect(shown()).toBeNull();

	rest(document.body);
	rest(button());
	expect(shown()).toBe('Choose a folder first');
	rest(document.body);
	expect(shown()).toBeNull();
	rest(button(), 'touch');
	expect(shown()).toBeNull();
});

// Bugs caught: 0, False positives: 0
it('shows for what the Tab key goes to, not for focus that moves otherwise', () => {
	button().focus();
	vi.advanceTimersByTime(2000);
	expect(shown()).toBeNull();
	button().blur();

	window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab' }));
	button().focus();
	vi.advanceTimersByTime(2000);
	expect(shown()).toBe('Choose a folder first');
});

// Bugs caught: 0, False positives: 0
it("shows an element's own text only if that is cut off", () => {
	const name = document.querySelector('p')!;
	name.innerText = 'Long name';
	rest(name);
	expect(shown()).toBeNull();
	rest(document.body);

	Object.defineProperty(name, 'scrollWidth', { value: 200 });
	rest(name);
	expect(shown()).toBe('Long name');
});
