// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import UploadButton from './UploadButton.svelte';

let component: Record<string, unknown> | undefined;
beforeEach(() => {
	// Not in jsdom: transitions are over at once.
	Element.prototype.animate = function () {
		const animation = { cancel() {}, onfinish: null as (() => void) | null };
		queueMicrotask(() => animation.onfinish?.());
		return animation as unknown as Animation;
	};
});
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
	vi.restoreAllMocks();
});

/** Clicks the button in a browser that calls itself `agent`: the file inputs that opened. */
function opened(agent: string) {
	vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue(agent);
	const inputs: HTMLInputElement[] = [];
	vi.spyOn(HTMLInputElement.prototype, 'click').mockImplementation(function (
		this: HTMLInputElement
	) {
		inputs.push(this);
	});
	component = mount(UploadButton, { target: document.body, props: { onpick() {} } });
	flushSync();
	document.querySelector<HTMLButtonElement>('[aria-label="Upload to Inbox"]')!.click();
	flushSync();
	return inputs;
}

// Bugs caught: 0, False positives: 0
it('goes straight to files in the Android app, which has no folder picker', () => {
	const inputs = opened('Mozilla/5.0 (Linux; Android 16; SM-S928U; wv) Chrome/140 Mobile');
	expect(inputs).toHaveLength(1);
	expect(inputs[0].multiple).toBe(true);
	expect(inputs[0].hasAttribute('webkitdirectory')).toBe(false);
});

// Bugs caught: 0, False positives: 0
it('offers a folder or files in a browser', () => {
	expect(opened('Mozilla/5.0 (Linux; Android 16; SM-S928U) Chrome/140 Mobile')).toHaveLength(0);
	expect(document.body.textContent).toMatch(/Folder…[^]*Files…/);
});
