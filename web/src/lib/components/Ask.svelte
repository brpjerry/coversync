<script lang="ts">
	// The question ask() puts to the user. The browser's own modal dialog keeps the page
	// under it still and gives the focus back; the rest looks like the app's other dialogs.
	import { cubicOut } from 'svelte/easing';
	import { fade, fly } from 'svelte/transition';
	import { page } from '$app/state';
	import { asking } from '#lib/ask.svelte.ts';
	import { session } from '#lib/session.svelte.ts';

	$effect(() => {
		const q = asking.question;
		if (q && (session.state === 'out' || q.still?.() === false)) q.answer(false);
	});
	// Leaving what it was asked on, with the browser's Back, say.
	$effect(() => {
		void [page.url, page.state];
		return () => asking.question?.answer(false);
	});
</script>

<!-- One dialog per question: one asked while the last still fades is new, not that one reused. -->
{#each asking.question ? [asking.question] : [] as q (q)}
	<dialog
		class="ask"
		role="alertdialog"
		aria-labelledby="ask-title"
		aria-describedby="ask-text"
		{@attach (el) => el.showModal()}
		onclick={(e) => e.target === e.currentTarget && q.answer(false)}
		oncancel={(e) => {
			// It closes once it has faded.
			e.preventDefault();
			q.answer(false);
		}}
		onclose={() => q.answer(false)}
		onoutroend={(e) => e.currentTarget.close()}
		transition:fade={{ duration: 200 }}
	>
		<div class="box" transition:fly={{ y: 24, duration: 360, easing: cubicOut }}>
			<h2 id="ask-title">{q.title}</h2>
			<p id="ask-text">{q.text}</p>
			<div class="buttons">
				<button class="btn" onclick={() => q.answer(false)}>Cancel</button>
				<button class={['btn', q.danger ? 'danger' : 'primary']} onclick={() => q.answer(true)}>
					{q.action}
				</button>
			</div>
		</div>
	</dialog>
{/each}

<style>
	.ask {
		display: grid;
		place-items: center;
		width: 100%;
		max-width: none;
		height: 100%;
		max-height: none;
		padding: 24px;
		border: 0;
		background: rgb(0 0 0 / 0.5);
		backdrop-filter: blur(10px);
		color: inherit;
	}
	.ask::backdrop {
		background: none;
	}
	.box {
		width: min(420px, 100%);
		padding: 24px;
		border-radius: 24px;
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / 0.75);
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
