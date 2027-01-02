<script lang="ts">
	import { onMount } from 'svelte';
	import '@fontsource-variable/inter';
	import '../themes.css';
	import '../app.css';
	import favicon from '#lib/assets/favicon.svg';
	import Login from '#lib/components/Login.svelte';
	import Tooltip from '#lib/components/Tooltip.svelte';
	import { desktopApp } from '#lib/desktop.svelte.ts';
	import { session } from '#lib/session.svelte.ts';
	import { theme } from '#lib/theme.svelte.ts';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	onMount(() => {
		session.check();
		// The sign-in page has the app's theme, too.
		desktopApp.detect().then(() => theme.meetApp());
	});
</script>

<svelte:head>
	<title>coversync</title>
	<link rel="icon" href={favicon} />
</svelte:head>

<!-- The app starts once signed in, and stays (inert) if its session ends. -->
{#if session.shown}
	<div class="app" inert={session.state === 'out'}>
		{@render children()}
	</div>
{/if}
{#if session.state === 'out'}
	<Login />
{/if}
<Tooltip />

<style>
	.app {
		display: contents;
	}
</style>
