<script lang="ts">
	// The page's one tooltip, for elements with `data-tip`. Not `title`: the
	// browser and the desktop app each show that in a tooltip of their own.
	// An empty `data-tip` shows the element's own text, if that is cut off.

	const DELAY_MS = 500;

	let bubble: HTMLElement;
	let text = $state('');
	/** Where what it's about is. Hidden before that can move. */
	let spot = $state.raw(new DOMRect());
	let target: HTMLElement | null = null;
	let timer: ReturnType<typeof setTimeout>;
	/** The last key or press was Tab: focus that moves otherwise, as when a dialog closes, shows nothing. */
	let tabbed = false;

	/** The pointer or the focus is here now: a tooltip shows after a while. */
	function rest(on: EventTarget | null) {
		const next = (on as Element | null)?.closest<HTMLElement>('[data-tip]') ?? null;
		if (next === target) return;
		hide();
		target = next;
		if (next) timer = setTimeout(show, DELAY_MS, next);
	}

	function show(on: HTMLElement) {
		const cut = on.scrollWidth > on.clientWidth;
		text = on.dataset.tip || (cut && ((on as HTMLInputElement).value ?? on.innerText)) || '';
		if (!text) return;
		spot = on.getBoundingClientRect();
		on.setAttribute('aria-describedby', 'tooltip');
		bubble.showPopover();
	}

	/** Until the pointer or the focus goes elsewhere. */
	function hide() {
		clearTimeout(timer);
		target?.removeAttribute('aria-describedby');
		bubble.hidePopover();
	}
</script>

<svelte:window
	onpointerover={(e) => e.pointerType === 'mouse' && rest(e.target)}
	onpointerout={(e) => !e.relatedTarget && rest(null)}
	onpointerdowncapture={() => {
		tabbed = false;
		hide();
	}}
	onkeydowncapture={(e) => {
		tabbed = e.key === 'Tab';
		hide();
	}}
	onfocusin={(e) => tabbed && rest(e.target)}
	onscrollcapture={hide}
/>

<div
	class="spot"
	style:left="{spot.left}px"
	style:top="{spot.top}px"
	style:width="{spot.width}px"
	style:height="{spot.height}px"
></div>
<!-- A popover, to show over open dialogs too. -->
<div bind:this={bubble} class="bubble" id="tooltip" role="tooltip" popover="manual">
	{text.trim()}
</div>

<style>
	/* Not `visibility: hidden`: what is anchored to a hidden box is hidden too. */
	.spot {
		position: fixed;
		pointer-events: none;
		anchor-name: --tip;
	}
	.bubble {
		position-anchor: --tip;
		position-area: bottom;
		/* Before Chromium 144 (the desktop app) a centered one isn't moved in from
		   the window's edge, so it lines up with a side of the element there. */
		position-try-fallbacks:
			flip-block,
			bottom span-right,
			bottom span-left,
			top span-right,
			top span-left;
		margin: 6px 8px;
		max-width: 360px;
		max-height: 50vh;
		overflow: hidden;
		padding: 6px 10px;
		border: 1px solid var(--border-strong);
		border-radius: min(9px, var(--max-radius));
		background: var(--bg-raised);
		box-shadow: var(--shadow);
		color: var(--text);
		font-size: 13px;
		white-space: pre-line;
		overflow-wrap: anywhere;
		pointer-events: none;
	}
	.bubble:popover-open {
		animation: appear 120ms;
	}
	@keyframes appear {
		from {
			opacity: 0;
		}
	}
</style>
