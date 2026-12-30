<script lang="ts">
	// The question ask() puts to the user. The browser's own modal dialog keeps the page
	// under it still and gives the focus back; the rest looks like the app's other dialogs.
	import { cubicOut } from 'svelte/easing';
	import { fade, fly } from 'svelte/transition';
	import { page } from '$app/state';
	import { asking } from '#lib/ask.svelte.ts';
	import { session } from '#lib/session.svelte.ts';

	let dialog = $state<HTMLDialogElement>();
	/** Close it, for no unless it says yes. The answer follows from its close event, when
	    what the answer opens can have the focus. */
	const close = (answer?: 'yes') => dialog?.close(answer);

	$effect(() => {
		const q = asking.question;
		if (q && (session.state === 'out' || q.still?.() === false)) close();
	});
	// Leaving what it was asked on, with the browser's Back, say.
	$effect(() => {
		void [page.url, page.state];
		return () => close();
	});
</script>

<!-- One dialog per question: one asked while the last still fades is new, not that one reused. -->
{#each asking.question ? [asking.question] : [] as q (q)}
	<dialog
		class="ask"
		role="alertdialog"
		aria-labelledby="ask-title"
		aria-describedby="ask-text"
		bind:this={dialog}
		{@attach (el) => el.showModal()}
		onclick={(e) => e.target === e.currentTarget && close()}
		onclose={(e) => q.answer(e.currentTarget.returnValue === 'yes')}
		transition:fade={{ duration: 200 }}
	>
		<div class="box" transition:fly={{ y: 24, duration: 360, easing: cubicOut }}>
			<h2 id="ask-title">{q.title}</h2>
			<p id="ask-text">{q.text}</p>
			<div class="buttons">
				<button class="btn" onclick={() => close()}>Cancel</button>
				<button class={['btn', q.danger ? 'danger' : 'primary']} onclick={() => close('yes')}>
					{q.action}
				</button>
			</div>
		</div>
	</dialog>
{/each}

<style>
	/* Closed and no longer modal while it fades: it stays in place then. */
	.ask {
		position: fixed;
		inset: 0;
		z-index: 1000;
		display: grid;
		place-items: center;
		width: 100%;
		max-width: none;
		height: 100%;
		max-height: none;
		padding: 24px;
		border: 0;
		background: rgb(0 0 0 / 0.5);
		backdrop-filter: blur(calc(10px * var(--depth)));
		color: inherit;
	}
	.ask::backdrop {
		background: none;
	}
	.box {
		width: min(420px, 100%);
		padding: 24px;
		border-radius: min(24px, var(--max-radius));
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / calc(0.75 * var(--depth)));
		overflow-wrap: anywhere;
	}
	h2 {
		margin: 0 0 8px;
		font-size: 19px;
		letter-spacing: -0.02em;
	}
	p {
		margin: 0;
		color: var(--text-2);
	}
	.buttons {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		margin-top: 22px;
	}
</style>
