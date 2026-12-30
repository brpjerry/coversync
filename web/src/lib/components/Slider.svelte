<script lang="ts">
	// The app's slider. Like the browser's own it doesn't keep the value itself:
	// `oninput` hears each step of a drag, `onchange` where it ended, and both a key.

	interface Props {
		label: string;
		value: number;
		min?: number;
		max: number;
		/** How far an arrow key moves it. */
		step: number;
		/** The value in words, for screen readers. */
		text: string;
		/** A bigger knob that always shows, not only under the pointer. */
		large?: boolean;
		oninput: (value: number) => void;
		onchange?: (value: number) => void;
	}
	let {
		label,
		value,
		min = 0,
		max,
		step,
		text,
		large = false,
		oninput,
		onchange
	}: Props = $props();

	let dragging = $state(false);
	let share = $derived(max > min ? Math.min(1, Math.max(0, (value - min) / (max - min))) : 0);

	/** How far from the knob's middle it was grabbed: it doesn't jump there. */
	let off = 0;

	function move(to: number) {
		const next = Math.min(max, Math.max(min, to));
		if (next !== value) oninput(next);
		return next;
	}
	function drag(e: PointerEvent & { currentTarget: HTMLElement }) {
		const { left, width } = e.currentTarget.getBoundingClientRect();
		move(min + ((e.clientX - off - left) / width) * (max - min));
	}
	function onpointerdown(e: PointerEvent & { currentTarget: HTMLElement }) {
		if (e.button) return;
		e.currentTarget.setPointerCapture(e.pointerId);
		const target = e.target as Element;
		const { left, width } = target.getBoundingClientRect();
		off = target.matches('.knob') ? e.clientX - left - width / 2 : 0;
		dragging = true;
		drag(e);
	}
	function drop() {
		if (dragging) onchange?.(value);
		dragging = false;
	}
	function onkeydown(e: KeyboardEvent) {
		// The browser's own, such as Alt+Left to go back.
		if (e.ctrlKey || e.metaKey || e.altKey) return;
		const page = (max - min) / 10;
		const to = {
			ArrowRight: value + step,
			ArrowUp: value + step,
			ArrowLeft: value - step,
			ArrowDown: value - step,
			PageUp: value + page,
			PageDown: value - page,
			Home: min,
			End: max
		}[e.key];
		if (to === undefined) return;
		e.preventDefault();
		const next = move(to);
		onchange?.(next);
	}
</script>

<div
	class={['slider', { dragging, large }]}
	style:--share={share}
	role="slider"
	tabindex="0"
	aria-label={label}
	aria-valuemin={min}
	aria-valuemax={max}
	aria-valuenow={value}
	aria-valuetext={text}
	{onpointerdown}
	onpointermove={(e) => dragging && drag(e)}
	onpointerup={drop}
	onpointercancel={drop}
	{onkeydown}
>
	<span class="track"><span class="fill"></span></span>
	<span class="knob"></span>
</div>

<style>
	.slider {
		--knob: 12px;
		position: relative;
		display: flex;
		align-items: center;
		height: 16px;
		cursor: pointer;
		touch-action: none;
	}
	.large {
		--knob: 18px;
		height: 24px;
	}
	.track {
		width: 100%;
		height: 4px;
		border-radius: var(--max-radius);
		background: var(--border-strong);
		overflow: hidden;
		transition: height 180ms var(--ease-out);
	}
	.slider:hover .track,
	.dragging .track,
	.large .track {
		height: 6px;
	}
	.fill {
		display: block;
		height: 100%;
		background: var(--accent);
		transform-origin: left;
		transform: scaleX(var(--share));
	}
	.knob {
		position: absolute;
		left: calc(var(--share) * 100%);
		width: var(--knob);
		height: var(--knob);
		margin-left: calc(var(--knob) / -2);
		border-radius: var(--max-radius);
		background: var(--text);
		box-shadow: 0 2px 6px rgb(0 0 0 / calc(0.5 * var(--depth)));
		transform: scale(0);
		transition: transform 200ms var(--ease-spring);
	}
	.slider:hover .knob,
	.dragging .knob,
	.slider:focus-visible .knob,
	.large .knob {
		transform: scale(1);
	}
	.large.dragging .knob {
		transform: scale(1.15);
	}
</style>
