<script lang="ts">
	import Play from '@lucide/svelte/icons/play';
	import Pause from '@lucide/svelte/icons/pause';
	import SkipBack from '@lucide/svelte/icons/skip-back';
	import SkipForward from '@lucide/svelte/icons/skip-forward';
	import Volume2 from '@lucide/svelte/icons/volume-2';
	import VolumeX from '@lucide/svelte/icons/volume-x';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import { fly, scale } from 'svelte/transition';
	import { coverUrl } from '#lib/api.ts';
	import { duration, quality } from '#lib/format.ts';
	import { player } from '#lib/player.svelte.ts';
	import Slider from './Slider.svelte';

	interface Props {
		/** Absent while the album can't be opened (a batch import is up): the button is off. */
		onopen?: (albumId: string) => void;
	}
	let { onopen }: Props = $props();

	let track = $derived(player.current);
	/** Where a drag on the seek bar is, in seconds: the music moves there once it ends. */
	let scrubbing = $state<number | null>(null);
	let time = $derived(scrubbing ?? player.time);
	let volume = $derived(player.muted ? 0 : player.volume);
</script>

{#if track}
	<div
		class="player cover-colors"
		style:--cover={player.album?.color}
		transition:fly={{ y: 100, duration: 520, opacity: 1 }}
		role="region"
		aria-label="Player"
	>
		<button
			class="np"
			onclick={() => onopen?.(track.album_id)}
			disabled={!onopen}
			aria-label="Open album"
		>
			{#key track.album_id}
				<span class="art" in:scale={{ start: 0.85, duration: 380 }}>
					{#if player.album?.has_cover}
						<img src={coverUrl(player.album, 256)} alt="" />
					{/if}
				</span>
			{/key}
			<span class="np-text">
				{#key track.id}
					<span class="np-title" in:fly={{ y: 8, duration: 320 }}>{track.title}</span>
				{/key}
				<span class="np-artist">{track.artist}</span>
			</span>
		</button>

		<div class="center">
			<div class="controls">
				<button class="icon-btn" onclick={() => player.prev()} aria-label="Previous">
					<SkipBack size={18} fill="currentColor" />
				</button>
				<button
					class="main"
					onclick={() => player.toggle()}
					aria-label={player.playing ? 'Pause' : 'Play'}
				>
					{#if player.buffering}
						<span class="spin"><LoaderCircle size={20} /></span>
					{:else if player.playing}
						<span in:scale={{ duration: 220, start: 0.5 }}>
							<Pause size={20} fill="currentColor" strokeWidth={0} />
						</span>
					{:else}
						<span class="nudge" in:scale={{ duration: 220, start: 0.5 }}>
							<Play size={20} fill="currentColor" strokeWidth={0} />
						</span>
					{/if}
				</button>
				<button class="icon-btn" onclick={() => player.next()} aria-label="Next">
					<SkipForward size={18} fill="currentColor" />
				</button>
			</div>
			<div class="timeline">
				<span class="t tabular">{duration(time * 1000)}</span>
				<Slider
					label="Seek"
					value={time}
					max={player.duration}
					step={5}
					text={duration(time * 1000)}
					oninput={(to) => (scrubbing = to)}
					onchange={(to) => {
						player.seek(to);
						scrubbing = null;
					}}
				/>
				<span class="t tabular">{duration(player.duration * 1000)}</span>
			</div>
		</div>

		<div class="side">
			<span class="quality">{quality(track)}</span>
			<button
				class="icon-btn"
				onclick={() => player.toggleMute()}
				aria-label={player.muted ? 'Unmute' : 'Mute'}
			>
				{#if player.muted || player.volume === 0}<VolumeX size={18} />{:else}<Volume2
						size={18}
					/>{/if}
			</button>
			<div class="volume">
				<Slider
					label="Volume"
					value={volume}
					max={1}
					step={0.01}
					text="{Math.round(volume * 100)}%"
					oninput={(to) => player.setVolume(Math.round(to * 100) / 100)}
				/>
			</div>
		</div>
	</div>
{/if}

<style>
	.player {
		--accent: var(--glow);
		position: fixed;
		inset: auto 12px 12px;
		z-index: 40;
		height: var(--player-h);
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(320px, 2fr) minmax(0, 1fr);
		align-items: center;
		gap: 20px;
		padding: 0 18px 0 12px;
		border-radius: min(20px, var(--max-radius));
		background: color-mix(in oklab, var(--bg-raised) calc(100% - 18% * var(--depth)), transparent);
		backdrop-filter: saturate(1.8) blur(calc(28px * var(--depth)));
		border: 1px solid var(--border);
		box-shadow: var(--shadow);
	}
	/* Firefox leaves backdrop-filter out of view-transition snapshots, so there,
	   while an album opens or closes, the bar is captured on its own, and its
	   snapshot, below, frosts the page changing underneath. Elsewhere the bar
	   isn't captured: it stays live, as the page does (see app.css). */
	/* Gecko only: no other engine knows -moz-appearance. */
	@supports (-moz-appearance: none) {
		.player {
			view-transition-name: player;
		}
		/* Firefox would paint this frost too, at full strength, even as the bar comes or goes. */
		:global(:root:active-view-transition) .player {
			backdrop-filter: none;
		}
	}
	/* Above the moving album cover (z-index 10), as the bar is above the sheet.
	   Outside Firefox the live bar is under the cover, as the page is. */
	:global(::view-transition-group(player)) {
		z-index: 11;
	}
	/* The bar doesn't change, so it shows as it is now, without a cross-fade. */
	:global(::view-transition-old(player):not(:only-child)) {
		display: none;
	}
	:global(::view-transition-new(player)) {
		animation: none;
		mix-blend-mode: normal;
		border-radius: min(20px, var(--max-radius));
		backdrop-filter: saturate(1.8) blur(calc(28px * var(--depth)));
	}
	.np {
		display: flex;
		align-items: center;
		gap: 12px;
		min-width: 0;
		text-align: left;
		border-radius: min(12px, var(--max-radius));
		padding: 6px;
		transition: background 160ms;
	}
	.np:hover:not(:disabled) {
		background: var(--surface);
	}
	.np:disabled {
		cursor: default;
	}
	.art {
		flex: none;
		width: 56px;
		height: 56px;
		border-radius: min(10px, var(--max-radius));
		overflow: hidden;
		background: var(--surface-hover);
		box-shadow: 0 6px 16px -6px rgb(0 0 0 / calc(0.6 * var(--depth)));
	}
	.art img {
		width: 100%;
		height: 100%;
		object-fit: cover;
		display: block;
	}
	.np-text {
		display: grid;
		min-width: 0;
	}
	.np-title {
		font-weight: 600;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.np-artist {
		font-size: 13px;
		color: var(--text-2);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.center {
		display: grid;
		gap: 4px;
	}
	.controls {
		display: flex;
		justify-content: center;
		align-items: center;
		gap: 14px;
	}
	.main {
		display: grid;
		place-items: center;
		width: 40px;
		height: 40px;
		border-radius: var(--max-radius);
		background: var(--text);
		color: var(--bg);
		transition: transform 220ms var(--ease-spring);
	}
	.main:hover {
		transform: scale(1.07);
	}
	.main:active {
		transform: scale(0.94);
	}
	.main > span {
		display: grid;
	}
	.nudge {
		padding-left: 2px;
	}

	.timeline {
		display: grid;
		grid-template-columns: 44px 1fr 44px;
		align-items: center;
		gap: 10px;
	}
	.t {
		font-size: 11.5px;
		color: var(--text-3);
		text-align: center;
	}

	.side {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 6px;
	}
	.quality {
		font-size: 11.5px;
		color: var(--text-3);
		margin-right: 8px;
		white-space: nowrap;
	}
	.volume {
		width: 96px;
	}

	@media (max-width: 800px) {
		.player {
			grid-template-columns: minmax(0, 1fr) auto;
			padding: 8px 12px;
			gap: 8px;
		}
		.center {
			grid-row: 2;
			grid-column: 1 / -1;
		}
		.side {
			display: none;
		}
	}
</style>
