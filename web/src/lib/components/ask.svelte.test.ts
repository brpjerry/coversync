// @vitest-environment jsdom
import { flushSync, mount, tick, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ask, type Question } from '#lib/ask.svelte.ts';
import Ask from './Ask.svelte';

let component: Record<string, unknown>;
beforeEach(() => {
	// Not in jsdom: transitions are over at once.
	Element.prototype.animate = function () {
		const animation = { cancel() {}, onfinish: null as (() => void) | null };
		queueMicrotask(() => animation.onfinish?.());
		return animation as unknown as Animation;
	};
	HTMLDialogElement.prototype.showModal = function () {
		this.open = true;
	};
	HTMLDialogElement.prototype.close = function (value = '') {
		if (!this.open) return;
		this.open = false;
		this.returnValue = value;
		queueMicrotask(() => this.dispatchEvent(new Event('close')));
	};
	component = mount(Ask, { target: document.body });
});
afterEach(() => unmount(component));

const question = (more: Partial<Question> = {}): Question => ({
	title: 'Undo import?',
	text: 'It deletes the files.',
	action: 'Undo import',
	...more
});
const dialog = () => document.querySelector('dialog');
/** Ask, and do `then` once the question shows. */
function answered(then: () => void, more?: Partial<Question>) {
	const answer = ask(question(more));
	flushSync();
	expect(dialog()?.open).toBe(true);
	then();
	return answer;
}
const click = (name: string) =>
	[...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name)!.click();

// Bugs caught: 0, False positives: 0
it('answers yes only to its own button', async () => {
	expect(await answered(() => click('Undo import'))).toBe(true);
	await vi.waitFor(() => expect(dialog()).toBeNull());
	expect(await answered(() => click('Cancel'))).toBe(false);
	await vi.waitFor(() => expect(dialog()).toBeNull());
	// As the browser does on Escape and Android on Back.
	expect(await answered(() => dialog()!.close())).toBe(false);
});

// Bugs caught: 0, False positives: 0
it('refuses a second question, and leaves the first up', async () => {
	const first = answered(() => {});
	expect(await ask(question({ title: 'Sign out?' }))).toBe(false);
	flushSync();
	expect(document.querySelectorAll('dialog')).toHaveLength(1);
	expect(dialog()!.textContent).toContain('Undo import?');
	click('Undo import');
	expect(await first).toBe(true);
});

// Bugs caught: 0, False positives: 0
it('answers no once what it asks about is gone', async () => {
	let there = $state(true);
	const answer = answered(() => (there = false), { still: () => there });
	await tick();
	expect(await answer).toBe(false);
});
