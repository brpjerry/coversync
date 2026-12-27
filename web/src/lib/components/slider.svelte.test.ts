// @vitest-environment jsdom
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import Slider from './Slider.svelte';

let component: Record<string, unknown> | undefined;
afterEach(async () => {
	if (component) await unmount(component);
	component = undefined;
	vi.restoreAllMocks();
});

/** A slider from 100 to 200, 100 px wide on screen: its element, and what it reported. */
function slider(start: number) {
	const props = $state({
		label: 'Size',
		value: start,
		min: 100,
		max: 200,
		step: 5,
		text: '',
		oninput: (to: number) => {
			heard.push(['input', to]);
			props.value = to;
		},
		onchange: ((to) => heard.push(['change', to])) as ((to: number) => void) | undefined
	});
	const heard: [string, number][] = [];
	component = mount(Slider, { target: document.body, props });
	const el = document.querySelector<HTMLElement>('[role=slider]')!;
	el.setPointerCapture = () => {}; // Not in jsdom.
	vi.spyOn(el, 'getBoundingClientRect').mockReturnValue(new DOMRect(50, 0, 100, 16));
	const at = (type: string, clientX: number, target: Element = el) => {
		target.dispatchEvent(new PointerEvent(type, { clientX, bubbles: true }));
		flushSync();
	};
	const press = (key: string) => {
		el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
		flushSync();
	};
	return { props, el, heard, at, press };
}

// Bugs caught: 0, False positives: 0
it('reports each step of a drag, and its end once let go', () => {
	const { el, heard, at } = slider(120);
	at('pointermove', 70);
	expect(heard).toEqual([]);
	at('pointerdown', 80);
	at('pointermove', 90);
	expect(el.getAttribute('aria-valuenow')).toBe('140');
	at('pointermove', 900);
	expect(heard).toEqual([
		['input', 130],
		['input', 140],
		['input', 200]
	]);
	at('pointerup', 900);
	at('pointermove', 60);
	expect(heard.slice(3)).toEqual([['change', 200]]);
});

// Bugs caught: 0, False positives: 0
it('stays where it is when the knob is grabbed beside its middle', () => {
	const { el, heard, at } = slider(120);
	const knob = el.querySelector('.knob')!;
	vi.spyOn(knob, 'getBoundingClientRect').mockReturnValue(new DOMRect(64, 0, 12, 12));
	at('pointerdown', 74, knob);
	expect(heard).toEqual([]);
	at('pointermove', 84);
	expect(heard).toEqual([['input', 130]]);
});

// Bugs caught: 0, False positives: 0
it('moves with the keys of a slider, never past its ends', () => {
	const { props, heard, press } = slider(150);
	for (const key of ['ArrowRight', 'ArrowDown', 'PageUp', 'PageDown', 'End', 'ArrowUp', 'Home'])
		press(key);
	press('ArrowLeft');
	press('a');
	const heardAs = (kind: string) => heard.filter(([type]) => type === kind).map(([, to]) => to);
	expect(heardAs('change')).toEqual([155, 150, 160, 150, 200, 200, 100, 100]);
	// Only what changed: at an end, a key doesn't set the value again.
	expect(heardAs('input')).toEqual([155, 150, 160, 150, 200, 100]);
	// With no one to hear where a change ends, too.
	props.onchange = undefined;
	press('End');
	expect(heard.at(-1)).toEqual(['input', 200]);
});
