<script lang="ts">
	import { fly, slide } from 'svelte/transition';
	import Folders from '@lucide/svelte/icons/folders';
	import Plus from '@lucide/svelte/icons/plus';
	import Tags from '@lucide/svelte/icons/tags';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import X from '@lucide/svelte/icons/x';
	import type { CustomTag } from '#lib/api.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import SetupPane, { type Back } from './SetupPane.svelte';
	import SaveBar from './SaveBar.svelte';

	let { back }: { back?: Back } = $props();

	setup.load();

	const RESERVED = new Set([
		'year',
		'multi_disc',
		'single',
		'if',
		'elif',
		'else',
		'endif',
		'and',
		'or',
		'not',
		'in',
		'added',
		'attention',
		'album_art',
		'custom',
		'collection'
	]);

	function deriveId(label: string): string {
		// Filter to ASCII before lowercasing so non-ASCII letters (like İ) match Rust's derive_custom_id.
		return label
			.replace(/[^A-Za-z0-9]+/g, '_')
			.toLowerCase()
			.replace(/^_+|_+$/g, '');
	}

	let builtInIds = $derived(
		new Set(setup.kinds.filter((k) => k.group !== 'custom').map((k) => k.id))
	);
	let builtInLabels = $derived(
		new Set(setup.kinds.filter((k) => k.group !== 'custom').map((k) => k.label.toLowerCase()))
	);

	function effectiveId(tag: CustomTag): string {
		return tag.id.trim() || deriveId(tag.label);
	}

	function tagError(tag: CustomTag, index: number): string | null {
		const label = tag.label.trim();
		const id = effectiveId(tag);
		if (!label && !tag.id.trim()) return null;
		if (!label) return 'Needs a name.';
		if (!id) return 'Use ASCII letters or digits so it can become a {variable} and file tag.';
		if (!/^[a-z][a-z0-9_]*$/.test(id)) return 'Variable name must start with a letter.';
		if (RESERVED.has(id) || builtInIds.has(id)) return `Conflicts with built-in tag "${id}".`;
		if (builtInLabels.has(label.toLowerCase())) return `Conflicts with built-in tag "${label}".`;
		const dupId = setup.customTags.some(
			(other, i) => i !== index && effectiveId(other) === id && (other.label.trim() || other.id)
		);
		if (dupId) return `Duplicate variable {${id}}.`;
		const dupLabel = setup.customTags.some(
			(other, i) => i !== index && other.label.trim().toLowerCase() === label.toLowerCase()
		);
		if (dupLabel) return `Duplicate name "${label}".`;
		return null;
	}
</script>

<SetupPane
	{back}
	title="Custom tags"
	description="Collections and extra free-text tags coversync reads from your files, requires on import, and uses in folder structures."
>
	{#if setup.failed}
		<div class="notice" role="alert">
			<TriangleAlert size={18} /> Couldn't load the library setup from coversyncd.
			<button class="btn sm" onclick={() => setup.load()}>Retry</button>
		</div>
	{:else if !setup.loaded}
		<div class="card skeleton" aria-busy="true"><span></span><span></span><span></span></div>
	{:else}
		<section class="card" aria-labelledby="collections-title" in:fly={{ y: 12, duration: 420 }}>
			<header class="card-head">
				<span class="card-icon"><Folders size={20} /></span>
				<div>
					<h2 id="collections-title">Collections</h2>
					<p>
						Groups of albums, all of a franchise say, that the import dialog offers for each album
						alongside None. The one picked goes in the files' Collection tag.
					</p>
				</div>
			</header>
			<div class="card-body list">
				{#each setup.collections as _, i}
					<div class="row" transition:slide={{ duration: 160 }}>
						<input
							bind:value={setup.collections[i]}
							placeholder="Name"
							spellcheck="false"
							autocomplete="off"
							aria-label={`Collection ${i + 1}`}
						/>
						<button
							class="remove"
							aria-label={`Remove collection ${i + 1}`}
							onclick={() => setup.collections.splice(i, 1)}><X size={15} /></button
						>
					</div>
				{/each}
				<div>
					<button class="btn sm" onclick={() => setup.collections.push('')}
						><Plus size={14} /> Add collection</button
					>
				</div>
				<p class="hint">
					In the folder structure, <code>{'{collection}'}</code> is the album's collection, and is
					left out for albums in none: <code>{'{collection}/{album}'}</code> is just
					<code>{'{album}'}</code> for them. Renaming or removing a collection here leaves the albums
					already in it as they are; change those in the tag editor.
				</p>
			</div>
		</section>

		<section
			class="card"
			aria-labelledby="custom-tags-title"
			in:fly={{ y: 12, duration: 420, delay: 60 }}
		>
			<header class="card-head">
				<span class="card-icon"><Tags size={20} /></span>
				<div>
					<h2 id="custom-tags-title">Custom tags</h2>
					<p>
						Extra free-text tags stored in your audio files. Once saved, they appear under
						<b>Custom</b> in Library setup's Rules, the tag editor, filters, substitutions, and folder
						structures.
					</p>
				</div>
			</header>
			<div class="card-body list">
				{#each setup.customTags as tag, i (tag.id || i)}
					{@const id = effectiveId(tag)}
					{@const err = tagError(tag, i)}
					<div class="custom-row" transition:slide={{ duration: 160 }}>
						<div class="custom-main">
							<input
								class:bad={!!err}
								bind:value={tag.label}
								placeholder="Tag name (e.g. Series)"
								spellcheck="false"
								autocomplete="off"
								aria-label={`Custom tag ${i + 1} name`}
							/>
							<div class="scope" role="group" aria-label={`Custom tag ${i + 1} scope`}>
								<button
									type="button"
									class="scope-btn"
									aria-pressed={tag.scope === 'album'}
									onclick={() => (tag.scope = 'album')}>Album</button
								>
								<button
									type="button"
									class="scope-btn"
									aria-pressed={tag.scope === 'track'}
									onclick={() => (tag.scope = 'track')}>Track</button
								>
							</div>
							<button
								class="remove"
								aria-label={`Remove custom tag ${tag.label.trim() || i + 1}`}
								onclick={() => setup.removeCustomTag(i)}><X size={15} /></button
							>
						</div>
						{#if err}
							<p class="row-err" role="alert">{err}</p>
						{:else if id}
							<p class="row-meta">
								Variable <code>{`{${id}}`}</code> · File tag <code>{id.toUpperCase()}</code> ·
								{tag.scope === 'album' ? 'one value per album' : 'value per track'}
							</p>
						{/if}
					</div>
				{/each}
				<div>
					<button
						class="btn sm"
						onclick={() => setup.customTags.push({ id: '', label: '', scope: 'album' })}
						><Plus size={14} /> Add custom tag</button
					>
				</div>
				<p class="hint">
					Stored as Vorbis comments (<code>SERIES</code>) in FLAC/Ogg, <code>TXXX:SERIES</code> in ID3v2,
					and freeform iTunes atoms in MP4/M4A. Adding or removing a custom tag rescans your files so
					existing values show up right away.
				</p>
			</div>
		</section>

		<SaveBar
			changes={setup.changes}
			saving={setup.saving}
			saveLabel="Save"
			onrevert={() => setup.revert()}
			onsave={() => setup.save()}
		/>
	{/if}
</SetupPane>

<style>
	.list {
		display: grid;
		gap: 10px;
	}
	.row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		gap: 8px;
		align-items: center;
	}
	.custom-row {
		display: grid;
		gap: 5px;
	}
	.custom-main {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto auto;
		gap: 8px;
		align-items: center;
	}
	input {
		height: 40px;
		padding: 0 12px;
		border-radius: 10px;
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		outline: 0;
		transition:
			border-color 160ms,
			box-shadow 200ms;
	}
	input:focus {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	input.bad {
		border-color: color-mix(in oklab, var(--danger, #e05252) 70%, transparent);
	}
	.scope {
		display: inline-grid;
		grid-auto-flow: column;
		padding: 3px;
		border-radius: 10px;
		border: 1px solid var(--border);
		background: var(--surface);
		gap: 2px;
	}
	.scope-btn {
		height: 32px;
		padding: 0 11px;
		border-radius: 7px;
		font-size: 13px;
		font-weight: 520;
		color: var(--text-2);
		transition:
			background 140ms,
			color 140ms;
	}
	.scope-btn:hover:not([aria-pressed='true']) {
		color: var(--text);
	}
	.scope-btn[aria-pressed='true'] {
		background: var(--accent);
		color: var(--accent-ink);
	}
	.row-meta,
	.row-err {
		margin: 0;
		padding-left: 2px;
		font-size: 12.5px;
		color: var(--text-3);
	}
	.row-meta code {
		font-size: 12px;
		color: var(--text-2);
	}
	.row-err {
		color: var(--danger, #e05252);
	}
	.remove {
		display: grid;
		place-items: center;
		width: 30px;
		height: 30px;
		border-radius: 8px;
		color: var(--text-3);
	}
	.remove:hover {
		color: var(--text);
		background: color-mix(in oklab, var(--text) 8%, transparent);
	}
	.hint {
		margin: 0;
		font-size: 13px;
		color: var(--text-3);
	}
	.hint code {
		font-size: 12.5px;
		color: var(--text-2);
	}
	@media (max-width: 560px) {
		.custom-main {
			grid-template-columns: minmax(0, 1fr) auto;
		}
		.scope {
			grid-column: 1 / -1;
			justify-self: start;
		}
	}
</style>
