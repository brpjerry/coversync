// @vitest-environment jsdom
import { createRawSnippet, flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Dialog from './Dialog.svelte';

const onclose = vi.fn();
let opener: HTMLButtonElement;
let elsewhere: HTMLInputElement;
let component: Record<string, unknown>;
beforeEach(() => {
	// Not in jsdom.
	Element.prototype.animate = () => ({ cancel() {} }) as unknown as Animation;
	opener = document.body.appendChild(document.createElement('button'));
	elsewhere = document.body.appendChild(document.createElement('input'));
	opener.focus();
	component = mount(Dialog, {
		target: document.body,
		props: {
			width: 500,
			onclose,
			children: createRawSnippet(() => ({ render: () => '<p class="body">Text</p>' }))
		}
	});
	flushSync();
});
afterEach(() => {
	document.body.replaceChildren();
	onclose.mockClear();
});
const dialog = () => document.querySelector<HTMLElement>('[role=dialog]')!;

// Bugs caught: 0, False positives: 0
it('closes on Escape, which goes nowhere else, and on a click beside it', async () => {
	const page = vi.fn();
	window.addEventListener('keydown', page);
	expect(document.activeElement).toBe(dialog());
	const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
	dialog().dispatchEvent(escape);
	expect(onclose).toHaveBeenCalledTimes(1);
	expect(page).not.toHaveBeenCalled();
	// The browser would close a question that onclose() asks with the same key.
	expect(escape.defaultPrevented).toBe(true);
	window.removeEventListener('keydown', page);
	document.querySelector<HTMLElement>('.body')!.click();
	expect(onclose).toHaveBeenCalledTimes(1);
	dialog().parentElement!.click();
	expect(onclose).toHaveBeenCalledTimes(2);
	await unmount(component);
});

// Bugs caught: 0, False positives: 0
it('gives the focus back, but not once something else has it', async () => {
	await unmount(component);
	expect(document.activeElement).toBe(opener);
	component = mount(Dialog, { target: document.body, props: { width: 500, onclose } });
	flushSync();
	// Another dialog of an import of several, say.
	elsewhere.focus();
	await unmount(component);
	expect(document.activeElement).toBe(elsewhere);
});
