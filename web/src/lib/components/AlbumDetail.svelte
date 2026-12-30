<script lang="ts">
	import AudioLines from '@lucide/svelte/icons/audio-lines';
	import Play from '@lucide/svelte/icons/play';
	import Pause from '@lucide/svelte/icons/pause';
	import Pencil from '@lucide/svelte/icons/pencil';
	import FolderInput from '@lucide/svelte/icons/folder-input';
	import Undo2 from '@lucide/svelte/icons/undo-2';
	import ListMusic from '@lucide/svelte/icons/list-music';
	import X from '@lucide/svelte/icons/x';
	import Disc3 from '@lucide/svelte/icons/disc-3';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import { untrack } from 'svelte';
	import { expoOut } from 'svelte/easing';
	import { fade, slide } from 'svelte/transition';
	import {
		coverUrl,
		type Album,
		type AlbumDetail,
		type ImportEdits,
		type TagWriteResult,
		type Track
	} from '#lib/api.ts';
	import { discardTagEdits } from '#lib/ask.svelte.ts';
	import { duration, longDuration, quality } from '#lib/format.ts';
	import { describeIncomplete, span, withGaps } from '#lib/incomplete.ts';
	import { player } from '#lib/player.svelte.ts';
	import { session } from '#lib/session.svelte.ts';
	import HiddenToggle from './HiddenToggle.svelte';
	import TagEditor from './TagEditor.svelte';

	interface Props {
		album: Album;
		detail: AlbumDetail | null;
		onclose: () => void;
		/** A save of the album's tags, answered; `id` is the album's id as it was. */
		onsaved: (result: TagWriteResult, id: string) => void;
		/**
		 * Present for Inbox albums: bring this album into the Library, with
		 * any tag edits. Their tags are edited only on the way (see `edit`).
		 */
		onimport?: (edits?: ImportEdits) => void;
		/** Present for a Library album whose import can be undone: undo it. */
		onundoimport?: () => void;
		/** Present for a Library album whose last save can be undone: undo it. */
		onundosave?: () => void;
		/** The album changed elsewhere while its tags had unsaved edits here; the sheet shows it as it was. */
		changed: boolean;
		/** Read the album again, and show it unless there are unsaved edits. */
		onreload: () => void;
		/** Hears whether the tag editor has edits that weren't sent, and whether it's saving. */
		ondraft: (unsaved: boolean, saving: boolean) => void;
		/** A tag save was refused (see TagEditor). */
		onrefused: (now: AlbumDetail | null, id: string) => void;
		/** Distinct values currently used in the Library for each custom tag. */
		customTagValues: Record<string, string[]>;
	}
	let {
		album,
		detail,
		onclose,
		onsaved,
		onimport,
		onundoimport,
		onundosave,
		changed,
		onreload,
		ondraft,
		onrefused,
		customTagValues
	}: Props = $props();

	let mode = $state<'tracks' | 'edit'>('tracks');
	/** Reveal tracks hidden by Library setup's hide-tracks rules for this album only. */
	let showHidden = $state(false);
	/** Open the tag editor: where an Inbox album's import can start. */
	export function edit() {
		mode = 'edit';
	}
	// Another album's editor doesn't stay open for an Inbox album. By id:
	// the grids' refreshes hand over a new object for the same album.
	let albumId = $derived(album.id);
	$effect(() => {
		void albumId;
		untrack(() => {
			if (onimport) mode = 'tracks';
			showHidden = false;
		});
	});
	/** The tag editor has edits that weren't sent. */
	let unsaved = false;
	async function showTracks() {
		if (!unsaved || (await discardTagEdits())) mode = 'tracks';
	}
	let editor = $state<ReturnType<typeof TagEditor>>();
	function reload() {
		editor?.revert();
		onreload();
	}
	let closeButton: HTMLButtonElement;
	let heroLoaded = $state(false);

	let allTracks = $derived(detail?.tracks ?? []);
	let visibleTracks = $derived(allTracks.filter((t) => !t.hidden));
	let displayedTracks = $derived(showHidden ? allTracks : visibleTracks);

	// Disc 0 is no disc, as the server sorts it.
	let discs = $derived([...Map.groupBy(displayedTracks, (t) => t.disc_no || 1)]);
	let { incomplete, track_count, duration_ms } = $derived(detail ?? album);
	/** The discs' tracks with rows for the numbers missing between them, and missing discs. */
	let rows = $derived(withGaps(discs, incomplete));
	let isThisAlbum = $derived(player.album?.id === album.id);
	let first = $derived(visibleTracks[0] ?? allTracks[0]);

	function playHero() {
		if (isThisAlbum) player.toggle();
		else player.playAlbum(album, visibleTracks.length ? visibleTracks : allTracks);
	}

	function playTrack(t: Track) {
		if (player.isCurrent(t)) {
			player.toggle();
			return;
		}
		const queue = t.hidden ? allTracks : visibleTracks;
		player.playAlbum(album, queue, queue.indexOf(t));
	}

	$effect(() => closeButton?.focus({ preventScroll: true }));

	/** Whether a view transition is moving the cover between the grid and the sheet. */
	function morphing() {
		try {
			return document.documentElement.matches(':active-view-transition');
		} catch {
			return false; // Not known before Chromium 125.
		}
	}
</script>

<!-- What the album's numbering says it lacks: a run of numbers, or a disc. -->
{#snippet missing(no: string, text: string, i: number)}
	<li class="missing" style:--i={Math.min(i, 24)}>
		<span class="row">
			<span class="no tabular">{no}</span>
			<span class="title"><span class="name">{text}</span></span>
		</span>
	</li>
{/snippet}

<!-- Fades in and out only while its cover moves (see app.css). Fading out to
     the grid, it hides its own cover (.closing, set by the page's close()),
     which the moving snapshot stands for; a fade that turns back (Forward, say)
     shows it again. -->
<div
	class="sheet-wrap cover-colors"
	transition:fade|global={{ duration: morphing() ? 280 : 0, easing: expoOut }}
	onintrostart={(e) => e.currentTarget.classList.remove('closing')}
	style:--cover={album.color}
	onclick={(e) => e.target === e.currentTarget && onclose()}
	role="presentation"
>
	<div class="sheet" role="dialog" aria-modal="true" aria-labelledby="album-title">
		<!-- Covers asked for while signed out failed: signing back in asks again. -->
		<div class="backdrop" aria-hidden="true">
			{#key session.generation}
				{#if album.has_cover}<img src={coverUrl(album, 256)} alt="" />{/if}
			{/key}
		</div>
		<button class="icon-btn close" bind:this={closeButton} onclick={onclose} aria-label="Close">
			<X size={20} />
		</button>

		<header class="hero">
			<div
				class="hero-cover"
				style:view-transition-name="album-cover"
				style:background-image={album.has_cover ? `url(${coverUrl(album, 256)})` : 'none'}
			>
				{#if album.has_cover}
					{#key session.generation}
						<img
							src={coverUrl(album, 1024)}
							alt="Cover of {album.title}"
							class={{ loaded: heroLoaded }}
							onload={() => (heroLoaded = true)}
						/>
					{/key}
				{:else}
					<span class="placeholder"><Disc3 size={72} strokeWidth={1} /></span>
				{/if}
			</div>
			<div class="hero-text">
				<span class="eyebrow kicker">{first ? quality(first) : album.format}</span>
				<h2 id="album-title">{album.title}</h2>
				<p class="artist">{album.artist}</p>
				<p class="facts tabular">
					{#if album.year}<span>{album.year}</span>{/if}
					{#if album.genre}<span>{album.genre}</span>{/if}
					<span>{track_count} {track_count === 1 ? 'track' : 'tracks'}</span>
					<span>{longDuration(duration_ms)}</span>
					{#if incomplete}
						<span class="incomplete" data-tip={describeIncomplete(incomplete)}>
							<CircleAlert size={13} strokeWidth={2.2} /> Incomplete
						</span>
					{/if}
				</p>
				<div class="actions">
					<button class="btn primary" onclick={playHero} disabled={!detail}>
						{#if isThisAlbum && player.playing}
							<Pause size={16} fill="currentColor" strokeWidth={0} /> Pause
						{:else}
							<Play size={16} fill="currentColor" strokeWidth={0} />
							{isThisAlbum ? 'Resume' : 'Play'}
						{/if}
					</button>
					<!-- The tag editor has its own Import, which carries the edits. -->
					{#if onimport && mode !== 'edit'}
						<button class="btn import" onclick={() => onimport()} disabled={!detail}>
							<FolderInput size={16} /> Import
						</button>
					{/if}
					{#if !onimport}<div class="mode" role="group" aria-label="View">
							<span class={['thumb', { right: mode === 'edit' }]}></span>
							<button
								aria-pressed={mode === 'tracks'}
								class={{ on: mode === 'tracks' }}
								onclick={showTracks}
							>
								<ListMusic size={15} /> Tracks
							</button>
							<button
								aria-pressed={mode === 'edit'}
								class={{ on: mode === 'edit' }}
								onclick={() => (mode = 'edit')}
								disabled={!detail}
							>
								<Pencil size={15} /> Edit tags
							</button>
						</div>{/if}
					{#if onundosave && mode !== 'edit'}
						<button class="btn undo" onclick={onundosave}>
							<Undo2 size={16} />
							{detail?.undo_save?.wrote === false ? 'Undo last move' : 'Undo last save'}
						</button>
					{/if}
					{#if onundoimport && mode !== 'edit'}
						<button class="btn undo" onclick={onundoimport}>
							<Undo2 size={16} /> Undo import
						</button>
					{/if}
				</div>
			</div>
		</header>

		<div class="body">
			{#if changed}
				<p class="elsewhere" role="status" transition:slide={{ duration: 200 }}>
					<CircleAlert size={15} strokeWidth={2.2} />
					<span>
						This album was modified elsewhere, so your edits can't be saved. Reload discards them.
					</span>
					<button class="link" onclick={reload}>Reload</button>
				</p>
			{/if}
			{#if !detail}
				<div class="skeleton" aria-busy="true">
					{#each { length: Math.min(album.track_count, 10) } as _, i (i)}
						<span style:--i={i}></span>
					{/each}
				</div>
			{:else if mode === 'tracks'}
				<div in:fade={{ duration: 200 }}>
					{#each rows as { key, label, rows: items } (key)}
						{#if rows.length > 1}<h3 class="eyebrow disc">{label}</h3>{/if}
						<ol class="tracks">
							{#if !items}
								{@render missing('–', 'Missing disc', 0)}
							{:else}
								{#each items as item, j ('track' in item ? item.track.id : `gap ${item.from}`)}
									{#if 'track' in item}
										{const t = $derived(item.track)}
										{const index = $derived(displayedTracks.indexOf(t))}
										{const current = $derived(player.isCurrent(t))}
										<li style:--i={Math.min(index, 24)}>
											<button
												class={['row', { current, 'hidden-track': t.hidden }]}
												onclick={() => playTrack(t)}
											>
												<span class="no tabular">
													{#if current && player.playing}
														<span class="eq" aria-label="Playing">
															<AudioLines size={16} />
														</span>
													{:else}
														<span class="num">{t.track_no ?? index + 1}</span>
														<span class="hover-play">
															<Play size={14} fill="currentColor" strokeWidth={0} />
														</span>
													{/if}
												</span>
												<span class="title">
													<span class="name-line">
														<span class="name">{t.title}</span>
														{#if t.hidden}<span class="pill">Hidden</span>{/if}
													</span>
													{#if t.artist !== album.artist}<span class="sub">{t.artist}</span>{/if}
												</span>
												<span class="dur tabular">{duration(t.duration_ms)}</span>
											</button>
										</li>
									{:else}
										{@render missing(
											span(item.from, item.to),
											item.from === item.to
												? 'Missing'
												: `${item.to - item.from + 1} tracks missing`,
											j
										)}
									{/if}
								{/each}
							{/if}
						</ol>
					{/each}
					<div class="hidden-bar">
						<HiddenToggle tracks={allTracks} bind:shown={showHidden} />
					</div>
					<p class="path" data-tip>{`\u200e${detail.dir}\u200e`}</p>
				</div>
			{:else}
				<div in:fade={{ duration: 200 }}>
					<TagEditor
						bind:this={editor}
						{detail}
						{onsaved}
						{onimport}
						{customTagValues}
						ondraft={(edited, saving) => {
							unsaved = edited;
							ondraft(edited, saving);
						}}
						outdated={changed}
						{onrefused}
						{onreload}
						oncancel={showTracks}
						bind:showHidden
					/>
				</div>
			{/if}
		</div>
	</div>
</div>

<style>
	.sheet-wrap {
		--accent: var(--glow);
		position: fixed;
		inset: 0;
		z-index: 30;
		overflow-y: auto;
		overscroll-behavior: contain;
		/* Room for the player while it's showing (--dock). */
		padding: 48px 24px calc(var(--dock, 0px) + 40px);
		/* Over the page, which blurs itself while the sheet is open (.page.behind). */
		background: color-mix(in oklab, var(--bg) 55%, transparent);
	}
	.sheet {
		/* For what lies on it, too, such as the bar with Save. */
		--bg-raised: var(--bg-panel);
		position: relative;
		max-width: 1080px;
		margin: 0 auto;
		border-radius: min(28px, var(--max-radius));
		background: var(--bg-raised);
		border: 1px solid var(--border);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / calc(0.7 * var(--depth)));
		overflow: clip;
		isolation: isolate;
	}
	.backdrop {
		position: absolute;
		inset: 0 0 auto;
		height: 420px;
		z-index: -1;
		background: var(--tint);
		overflow: hidden;
		opacity: var(--depth);
	}
	/* Blurred at an eighth of its size, then scaled up: the picture of a full-size image
	   scaled by 1.3 about its centre with a 60px blur, but a blurred cover has no detail to
	   lose, and the blur is about a fiftieth of the work. Full size, WebKit (the Linux
	   desktop app) stalled 150-700 ms drawing it as the sheet opened. */
	.backdrop img {
		width: 12.5%;
		height: 12.5%;
		object-fit: cover;
		filter: blur(calc(7.5px * var(--depth))) saturate(1.4);
		opacity: 0.55;
		transform-origin: 0 0;
		transform: translate(-120%, -120%) scale(10.4);
	}
	.backdrop::after {
		content: '';
		position: absolute;
		inset: 0;
		background: linear-gradient(to bottom, transparent 20%, var(--bg-raised));
	}
	.close {
		position: absolute;
		top: 16px;
		right: 16px;
		z-index: 2;
		background: rgb(0 0 0 / 0.25);
		color: #fff;
		backdrop-filter: blur(calc(10px * var(--depth)));
	}

	.hero {
		display: grid;
		grid-template-columns: 280px 1fr;
		gap: 36px;
		align-items: end;
		padding: 48px 48px 28px;
	}
	/* The cover's name goes too: only one element may have it as the transition ends. */
	.sheet-wrap:global(.closing) .hero-cover {
		view-transition-name: none !important;
		visibility: hidden;
	}
	.hero-cover {
		position: relative;
		aspect-ratio: 1;
		border-radius: var(--radius);
		overflow: hidden;
		background: var(--tint) center / cover;
		box-shadow: 0 30px 60px -20px rgb(0 0 0 / calc(0.75 * var(--depth)));
	}
	.hero-cover img {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		object-fit: cover;
		opacity: 0;
		transition: opacity 400ms;
	}
	.hero-cover img.loaded {
		opacity: 1;
	}
	.placeholder {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		color: color-mix(in oklab, var(--accent) 45%, transparent);
	}
	.hero-text {
		min-width: 0;
		animation: slide-in 600ms var(--ease-out) 80ms both;
	}
	@keyframes slide-in {
		from {
			opacity: 0;
			transform: translateY(12px);
		}
	}
	.kicker {
		font-weight: 600;
		color: var(--accent);
	}
	h2 {
		margin: 6px 0 4px;
		font-size: clamp(28px, 4vw, 46px);
		line-height: 1.05;
		letter-spacing: -0.03em;
		font-weight: 760;
		text-wrap: balance;
	}
	.artist {
		margin: 0;
		font-size: 18px;
		font-weight: 550;
		color: var(--text);
		opacity: 0.85;
	}
	/* Each fact's dot sits in the gap before it; one that starts a line is
	   cut off at the edge rather than left hanging there. */
	.facts {
		display: flex;
		flex-wrap: wrap;
		gap: 0 32px;
		margin: 10px 0 0;
		overflow: clip;
		color: var(--text-2);
		font-size: 13.5px;
	}
	.facts span {
		position: relative;
		overflow-wrap: anywhere;
	}
	.facts span::before {
		content: '·';
		position: absolute;
		left: -18px;
		color: var(--text-3);
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 12px;
		margin-top: 22px;
		align-items: center;
	}
	.actions .btn.primary {
		height: 44px;
		padding: 0 22px;
		font-size: 15px;
	}
	.actions .btn.import,
	.actions .btn.undo {
		height: 44px;
		padding: 0 18px;
		font-size: 15px;
	}
	.mode {
		position: relative;
		display: grid;
		grid-template-columns: 1fr 1fr;
		padding: 3px;
		border-radius: var(--max-radius);
		background: var(--surface);
		border: 1px solid var(--border);
	}
	.mode button {
		position: relative;
		z-index: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 6px;
		height: 36px;
		padding: 0 16px;
		border-radius: var(--max-radius);
		font-size: 13.5px;
		font-weight: 560;
		color: var(--text-2);
		transition: color 200ms;
	}
	.mode button.on {
		color: var(--text);
	}
	.mode button:disabled {
		opacity: 0.5;
		cursor: default;
	}
	.mode .thumb {
		position: absolute;
		top: 3px;
		bottom: 3px;
		left: 3px;
		width: calc(50% - 3px);
		border-radius: var(--max-radius);
		background: var(--surface-hover);
		box-shadow: inset 0 0 0 1px var(--border-strong);
		transition: transform 380ms var(--ease-out);
	}
	.mode .thumb.right {
		transform: translateX(100%);
	}

	.body {
		padding: 8px 32px 36px;
		min-height: 200px;
	}
	/* Stays in sight: it says why Save is off. */
	.elsewhere {
		position: sticky;
		top: 12px;
		z-index: 1;
		display: flex;
		align-items: center;
		gap: 10px;
		margin: 8px 0 14px;
		padding: 8px 8px 8px 14px;
		border-radius: min(12px, var(--max-radius));
		font-size: 13.5px;
		color: var(--text-2);
		background: linear-gradient(var(--warn-surface) 0 0) var(--bg-raised);
		border: 1px solid var(--warn-border);
	}
	.elsewhere :global(svg) {
		flex: none;
		color: var(--warn);
	}
	.elsewhere .link {
		margin-left: auto;
		padding: 4px 10px;
		border-radius: var(--max-radius);
		font-size: 13px;
		font-weight: 600;
		color: var(--accent);
		white-space: nowrap;
		transition: background 140ms;
	}
	.elsewhere .link:hover {
		background: color-mix(in oklab, var(--accent) 14%, transparent);
	}
	.disc {
		margin: 18px 16px 6px;
	}
	.tracks {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.tracks li {
		animation: row-in 460ms var(--ease-out) both;
		animation-delay: calc(120ms + var(--i) * 22ms);
	}
	@keyframes row-in {
		from {
			opacity: 0;
			transform: translateY(8px);
		}
	}
	.row {
		width: 100%;
		display: grid;
		grid-template-columns: 40px 1fr auto;
		align-items: center;
		gap: 12px;
		padding: 9px 16px;
		border-radius: min(12px, var(--max-radius));
		text-align: left;
		transition: background 140ms;
	}
	.row:hover {
		background: var(--surface);
	}
	.row.current {
		background: color-mix(in oklab, var(--accent) 10%, transparent);
	}
	.row.current .name,
	.row.current .no {
		color: var(--accent);
	}
	.no {
		position: relative;
		display: grid;
		place-items: center;
		color: var(--text-3);
		font-size: 13.5px;
	}
	.hover-play {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		opacity: 0;
		color: var(--text);
	}
	.row:hover .num {
		opacity: 0;
	}
	.row:hover .hover-play {
		opacity: 1;
	}
	.title {
		display: grid;
		min-width: 0;
	}
	.name-line {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.name {
		font-weight: 520;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.row.hidden-track {
		opacity: 0.62;
	}
	.row.hidden-track:hover,
	.row.hidden-track.current {
		opacity: 1;
	}
	.hidden-bar {
		margin: 14px 16px 0;
	}
	.sub {
		font-size: 13px;
		color: var(--text-2);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.dur {
		color: var(--text-3);
		font-size: 13.5px;
	}
	/* Tracks (or a disc) the album's numbering says it lacks: a placeholder, not a row to play. */
	.missing .row:hover {
		background: none;
	}
	.missing .no {
		white-space: nowrap;
		font-size: 12.5px;
	}
	.missing .name {
		white-space: normal;
		font-weight: 450;
		font-style: italic;
		color: var(--text-3);
	}
	.facts .incomplete {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		color: var(--warn);
		cursor: help;
	}
	.eq {
		display: flex;
		color: var(--accent);
	}
	.path {
		margin: 24px 16px 0;
		font-size: 12px;
		color: var(--text-3);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		direction: rtl;
		text-align: left;
	}

	.skeleton {
		display: grid;
		gap: 8px;
		padding: 8px 16px;
	}
	.skeleton span {
		height: 36px;
		border-radius: min(10px, var(--max-radius));
		animation-delay: calc(var(--i) * 60ms);
	}

	@media (max-width: 760px) {
		.sheet-wrap {
			padding: 0 0 var(--dock, 0px);
		}
		.sheet {
			border-radius: 0;
			min-height: 100dvh;
		}
		.hero {
			grid-template-columns: 1fr;
			padding: 64px 20px 20px;
		}
		.hero-cover {
			width: min(280px, 70vw);
		}
		.body {
			padding: 8px 4px 24px;
		}
	}
</style>
