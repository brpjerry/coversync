<script lang="ts">
	import CornerDownRight from '@lucide/svelte/icons/corner-down-right';
	import CircleX from '@lucide/svelte/icons/circle-x';
	import Eye from '@lucide/svelte/icons/eye';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import ShowAll from './ShowAll.svelte';
	import { api, type TagKind } from '#lib/api.ts';
	import { fold } from '#lib/format.ts';
	import { LiveAnswer } from '#lib/live-answer.svelte.ts';
	import {
		editEnter,
		editTab,
		insertSnippet,
		offsetAtLineCol,
		tokenizeStructure,
		type Edit
	} from '#lib/structure-editor.ts';

	interface Props {
		value: string;
		/** Library setup's separator: names take the first of a tag's values. A device's go by the saved one. */
		separator?: string;
		/** The library folder, shown in front of the previewed paths. */
		folder: string;
		suggestions: string[];
		variables: TagKind[];
		label: (id: string) => string;
		/** Configured collections (offered in the scenario preview and condition helper). */
		collections?: string[];
		/** A device's folder structure: files with gaps still go, so nothing is required. */
		device?: boolean;
	}
	let {
		value = $bindable(),
		separator,
		folder,
		suggestions,
		variables,
		label,
		collections = [],
		device = false
	}: Props = $props();

	const keyHintId = $props.id();
	let textarea = $state<HTMLTextAreaElement>();
	let varFilter = $state('');
	/**
	 * Collection scenario for `/api/library/preview`:
	 * - `undefined`: use each sampled file's own tags
	 * - `''`: preview with no collection (tests the default / `else` branch)
	 * - non-empty string: preview as if files belong to that collection
	 */
	let previewCollection = $state<string | undefined>(undefined);
	/** After pressing Esc in the editor, the next Tab or Shift+Tab moves focus out instead of indenting. */
	let tabMovesFocus = $state(false);

	let lines = $derived(tokenizeStructure(value));

	let showScenarios = $derived(collections.length > 0 || /\bcollection\b/.test(value));
	let effectivePreviewCollection = $derived(
		previewCollection && !collections.includes(previewCollection) ? undefined : previewCollection
	);

	// The text goes as typed, not trimmed, so that an error's line and column match the editor's.
	const asked = new LiveAnswer(() => {
		void variables;
		const [structure, sep, collection] = [value, separator, effectivePreviewCollection];
		return () => api.preview(structure, sep, collection, device);
	});
	let preview = $derived(asked.error ? null : asked.value);
	let errorLine = $derived(preview?.error?.line);

	/** Change the text as typing would, so that it can be undone. */
	function applyEdit({ from, to, text, select }: Edit) {
		const el = textarea!;
		const direction = el.selectionDirection;
		el.focus();
		if (el.value.slice(from, to) !== text) {
			el.setSelectionRange(from, to);
			document.execCommand(text ? 'insertText' : 'delete', false, text);
		}
		el.setSelectionRange(...select, direction);
	}

	/** What the buttons for tags insert: before the placeholder, the placeholder, and after it. */
	let tags = $derived.by(() => {
		const name = collections[0] || 'Soundtracks';
		const quote = name.includes('"') ? "'" : '"';
		return [
			{
				label: '{% if collection == "…" %}',
				tip: 'Insert a multi-line collection condition',
				text: [
					`{% if collection == ${quote}`,
					name,
					`${quote} %}\n  {collection}/{album}\n{% else %}\n  {album_artist}/{album}\n{% endif %}`
				]
			},
			{
				label: '{% if multi_disc %}',
				tip: 'Insert a multi-disc prefix condition',
				text: ['{% if multi_disc %}{disc_number}-{% endif %}']
			},
			{
				label: '{% if not single %}',
				tip: 'Insert a track-number prefix unless the album is a single',
				text: ['{% if not single %}{track_number} - {% endif %}']
			},
			{
				label: '{% set name = … %}',
				tip: 'Declare a reusable path fragment at the top of the structure',
				text: [
					'{% set ',
					'album_slug',
					' = {album}/<{disc_number}-><{track_number} - >{title} %}\n'
				],
				top: true
			}
		];
	});

	/** Put a tag or variable at the cursor, or at the top. */
	function insert([before, placeholder, after]: string[], top = false) {
		const { value, selectionStart, selectionEnd } = textarea!;
		const [start, end] = top ? [0, 0] : [selectionStart, selectionEnd];
		applyEdit(insertSnippet(value, start, end, before, placeholder, after));
	}

	function onkeydown(e: KeyboardEvent) {
		if (e.isComposing) return;
		if (e.key === 'Escape') {
			if (!tabMovesFocus) {
				tabMovesFocus = true;
				e.stopPropagation();
			}
			return;
		}
		if (e.key === 'Tab') {
			if (tabMovesFocus) {
				tabMovesFocus = false;
				return;
			}
			e.preventDefault();
			const el = e.currentTarget as HTMLTextAreaElement;
			applyEdit(editTab(el.value, el.selectionStart, el.selectionEnd, e.shiftKey));
			return;
		}
		if (e.key === 'Shift') return;
		tabMovesFocus = false;
		if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && !e.altKey) {
			e.preventDefault();
			const el = e.currentTarget as HTMLTextAreaElement;
			applyEdit(editEnter(el.value, el.selectionStart, el.selectionEnd));
		}
	}

	function jumpToError() {
		const { line, column } = preview!.error!;
		const off = offsetAtLineCol(textarea!.value, line, column);
		textarea!.focus();
		textarea!.setSelectionRange(off, off);
	}

	/** Core and Custom variables are one click away; the rest sit under "Show all variables". */
	let coreVars = $derived(variables.filter((v) => v.group === 'core' || v.group === 'custom'));
	let otherVars = $derived(variables.filter((v) => v.group !== 'core' && v.group !== 'custom'));
	let shownVars = $derived(
		otherVars.filter((v) => fold(`${v.id} ${v.label}`).includes(fold(varFilter.trim())))
	);
	let prefix = $derived(folder.trim() ? `${folder.trim().replace(/\/$/, '')}/` : '');
</script>

<div class="structure">
	<div class={['editor', { bad: !!preview?.error }]}>
		<div class="editor-body">
			<div class="gutter tabular" aria-hidden="true">
				{#each lines as _, i (i)}
					<span class={{ 'error-line': errorLine === i + 1 }}>{i + 1}</span>
				{/each}
			</div>
			<div class="code-stack">
				<pre class="highlight" aria-hidden="true">{#each lines as line, i (i)}<span
							class={['hl-line', { 'error-line': errorLine === i + 1 }]}
							>{#each line as tok, j (j)}<span class="tok-{tok.kind}">{tok.text}</span
								>{/each}{#if line.length === 0}{'\u200b'}{/if}</span
						>{/each}</pre>
				<textarea
					bind:this={textarea}
					bind:value
					rows={Math.max(2, lines.length)}
					spellcheck="false"
					autocomplete="off"
					autocapitalize="off"
					wrap="off"
					aria-label="Folder structure"
					aria-describedby={keyHintId}
					{onkeydown}
					onmousedown={() => (tabMovesFocus = false)}
					onblur={() => (tabMovesFocus = false)}></textarea>
			</div>
		</div>
		<div class="editor-foot">
			<span id={keyHintId} class={['kbd-hint', { active: tabMovesFocus }]}>
				{tabMovesFocus
					? 'Tab or Shift+Tab leaves the editor'
					: 'Tab indents · Esc then Tab or Shift+Tab leaves'}
			</span>
			<span class="line-count tabular">
				{lines.length}
				{lines.length === 1 ? 'line' : 'lines'}
			</span>
		</div>
	</div>

	<div class="preview" aria-live="polite">
		{#if showScenarios}
			<div class="scenarios" role="group" aria-label="Preview collection scenario">
				<span class="scenarios-label"><Eye size={13} /> Preview as</span>
				<button
					type="button"
					class="scenario"
					aria-pressed={effectivePreviewCollection === undefined}
					onclick={() => (previewCollection = undefined)}
				>
					Current tags
				</button>
				<button
					type="button"
					class="scenario"
					aria-pressed={effectivePreviewCollection === ''}
					onclick={() => (previewCollection = '')}
				>
					No collection
				</button>
				{#each new Set(collections) as col (col)}
					<button
						type="button"
						class="scenario"
						aria-pressed={effectivePreviewCollection === col}
						onclick={() => (previewCollection = col)}
					>
						{col}
					</button>
				{/each}
			</div>
		{/if}

		{#if asked.error}
			<p class="muted">{asked.error}</p>
		{:else if preview?.error}
			<p class="error icon-line">
				<CircleX size={14} />
				<span class="error-body">
					<button type="button" class="error-loc tabular" onclick={jumpToError}>
						Line {preview.error.line}, col {preview.error.column}
					</button>
					<span>{preview.error.message}</span>
				</span>
			</p>
		{:else if preview}
			{#each preview.examples as e (e.from)}
				<div class="example">
					<span class="from">{e.from}</span>
					<span class="to">
						<CornerDownRight size={14} />
						{#if e.to}
							<span class="prefix">{prefix}</span><span class="path">{e.to}</span>
						{:else}
							<span class="missing">missing {e.missing.map(label).join(', ')}</span>
						{/if}
					</span>
				</div>
			{:else}
				<p class="muted">No Inbox or Library tracks available to preview.</p>
			{/each}
			{#if !device && preview.warning}
				<p class="preview-warn icon-line" role="status">
					<TriangleAlert size={14} />
					<span>{preview.warning}</span>
				</p>
			{/if}
			{#if !device && preview.requires.length}
				<p class="requires">
					Files require
					{#each preview.requires as id, i (id)}<b>{label(id)}</b>{i < preview.requires.length - 1
							? ', '
							: ''}{/each} (automatically treated as required tags).
				</p>
			{/if}
		{:else}
			<p class="muted">Updating preview…</p>
		{/if}
	</div>

	<div class="insert-groups">
		<div class="core-vars" role="group" aria-label="Insert a core variable">
			{#each coreVars as v (v.id)}
				<button type="button" class="var-chip" onclick={() => insert([`{${v.id}}`])}>
					{`{${v.id}}`}
				</button>
			{/each}
		</div>
		<div class="cond-chips" role="group" aria-label="Insert a conditional block">
			{#each tags as t (t.label)}
				<button
					type="button"
					class="cond-chip"
					onclick={() => insert(t.text, t.top)}
					data-tip={t.tip}
				>
					{t.label}
				</button>
			{/each}
		</div>
	</div>

	<ShowAll label="Show all variables" count={otherVars.length}>
		<input class="input" placeholder="Filter variables" bind:value={varFilter} />
		<div class="var-grid">
			{#each shownVars as v (v.id)}
				<button type="button" class="var" onclick={() => insert([`{${v.id}}`])}>
					<code>{`{${v.id}}`}</code><span>{v.label}</span>
				</button>
			{/each}
		</div>
	</ShowAll>

	<div class="suggestions" role="group" aria-label="Suggested structures">
		{#each suggestions as s (s)}
			<button
				type="button"
				class={['suggestion', { on: value.trim() === s }]}
				onclick={() => (value = s)}
			>
				{s}
			</button>
		{/each}
	</div>

	<p class="requires">
		Use <code>{'{% if ... %}'}</code><code>{'{% elif ... %}'}</code><code>
			{'{% else %}'}
		</code><code>{'{% endif %}'}</code>
		across one or more lines with <code>==</code>, <code>!=</code>, <code>in</code>,
		<code>and</code>, <code>or</code>, <code>not</code>, <code>multi_disc</code>, and
		<code>single</code>. Declare reusable parts at the top with
		<code>{'{% set name = ... %}'}</code>
		or <code>{'{% set name %}'}</code>…<code>{'{% endset %}'}</code>. <code>{'{album:40}'}</code>
		cuts a value to 40 characters. Indentation around line breaks is ignored. Legacy
		<code>&lt; &gt;</code> optional syntax is still supported.
	</p>
</div>

<style>
	.structure {
		display: grid;
		gap: 12px;
		min-width: 0;
	}

	.editor {
		--hl-kw: hsl(330 78% 74%);
		--hl-str: hsl(150 58% 60%);
		--hl-op: hsl(38 90% 68%);
		--hl-flag: hsl(198 82% 72%);
		--editor-bg: var(--surface);
		/* Solid opaque background so horizontally scrolled lines never bleed through the sticky gutter. */
		--gutter-bg: color-mix(in oklab, var(--bg-raised) 95%, var(--text) 5%);
		display: grid;
		min-width: 0;
		border-radius: min(12px, var(--max-radius));
		border: 1px solid var(--border);
		background: var(--editor-bg);
		overflow: hidden;
		transition:
			border-color 160ms,
			background 160ms,
			box-shadow 200ms;
	}
	@media (prefers-color-scheme: light) {
		.editor {
			--hl-kw: hsl(330 68% 42%);
			--hl-str: hsl(152 60% 30%);
			--hl-op: hsl(32 82% 36%);
			--hl-flag: hsl(198 78% 34%);
		}
	}
	.editor:focus-within {
		--editor-bg: var(--bg-raised);
		--gutter-bg: color-mix(in oklab, var(--bg-raised) 96%, var(--text) 4%);
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	.editor.bad {
		border-color: color-mix(in oklab, var(--danger) 65%, transparent);
	}

	.editor-body {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		min-height: 64px;
		max-height: 320px;
		overflow: auto;
	}
	.gutter {
		position: sticky;
		left: 0;
		z-index: 2;
		display: flex;
		flex-direction: column;
		padding: 10px 8px 10px 10px;
		min-width: 34px;
		border-right: 1px solid var(--border);
		background: var(--gutter-bg);
		color: var(--text-3);
		font-family: var(--mono);
		font-size: 12px;
		line-height: 21px;
		text-align: right;
		user-select: none;
	}
	.gutter span {
		height: 21px;
	}
	.gutter span.error-line {
		color: var(--danger);
		font-weight: 700;
	}

	.code-stack {
		display: grid;
		min-width: 100%;
		width: max-content;
		min-height: 100%;
	}
	.highlight,
	.code-stack textarea {
		grid-area: 1 / 1;
		margin: 0;
		padding: 10px 14px;
		border: 0;
		font-family: var(--mono);
		font-size: 13.5px;
		line-height: 21px;
		tab-size: 2;
		white-space: pre;
	}
	.highlight {
		pointer-events: none;
		color: var(--text);
		user-select: none;
	}
	.hl-line {
		display: block;
		min-height: 21px;
		margin: 0 -14px;
		padding: 0 14px;
	}
	.hl-line.error-line {
		background: color-mix(in oklab, var(--danger) 14%, transparent);
	}

	.code-stack textarea {
		width: 100%;
		height: 100%;
		min-height: 100%;
		resize: none;
		overflow: hidden;
		outline: 0;
		background: transparent;
		color: transparent;
		caret-color: var(--text);
	}
	.code-stack textarea::selection {
		background: color-mix(in oklab, var(--accent) 32%, transparent);
	}

	.tok-var {
		color: var(--accent);
	}
	.tok-limit {
		color: color-mix(in oklab, var(--accent) 55%, var(--hl-op));
	}
	.tok-delim {
		color: color-mix(in oklab, var(--hl-kw) 68%, var(--text-3));
	}
	.tok-keyword {
		color: var(--hl-kw);
	}
	.tok-op {
		color: var(--hl-op);
	}
	.tok-flag {
		color: var(--hl-flag);
	}
	.tok-string {
		color: var(--hl-str);
	}
	.tok-slash,
	.tok-legacy {
		color: var(--text-3);
	}

	.editor-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 5px 12px;
		border-top: 1px solid var(--border);
		background: color-mix(in oklab, var(--surface) 75%, transparent);
		font-size: 11.5px;
		color: var(--text-3);
	}
	.kbd-hint.active {
		color: var(--accent);
		font-weight: 560;
	}

	code,
	.from,
	.path,
	.prefix {
		font-family: var(--mono);
	}

	.suggestions {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}

	.preview {
		display: grid;
		gap: 8px;
		padding: 14px 16px;
		border-radius: min(14px, var(--max-radius));
		background: var(--surface);
		border: 1px solid var(--border);
		font-size: 13px;
		min-width: 0;
	}
	.scenarios {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 6px;
		padding-bottom: 8px;
		margin-bottom: 2px;
		border-bottom: 1px solid var(--border);
	}
	.scenarios-label {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		margin-right: 2px;
		font-size: 12px;
		font-weight: 600;
		color: var(--text-3);
	}
	.scenario {
		max-width: 100%;
		overflow-wrap: anywhere;
		padding: 3px 9px;
		border-radius: var(--max-radius);
		border: 1px solid var(--border);
		background: var(--bg-raised);
		font-size: 12px;
		color: var(--text-2);
		transition:
			border-color 140ms,
			background 140ms,
			color 140ms;
	}
	.scenario:hover {
		border-color: var(--border-strong);
		color: var(--text);
	}
	.scenario[aria-pressed='true'] {
		border-color: color-mix(in oklab, var(--accent) 60%, transparent);
		background: color-mix(in oklab, var(--accent) 16%, var(--bg-raised));
		color: var(--text);
		font-weight: 560;
	}

	.example {
		display: grid;
		gap: 2px;
		min-width: 0;
	}
	.from {
		color: var(--text-3);
		font-size: 12px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.to {
		display: flex;
		align-items: baseline;
		gap: 6px;
		min-width: 0;
		color: var(--text-3);
	}
	.to :global(svg) {
		flex: none;
		align-self: center;
	}
	.prefix {
		color: var(--text-3);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		max-width: 40%;
		direction: rtl;
	}
	.path {
		/* Wraps rather than hiding the file name, which length limits shape. */
		flex: 1;
		min-width: 0;
		color: var(--text);
		overflow-wrap: anywhere;
	}
	.missing {
		color: var(--danger);
	}
	.requires,
	.muted {
		margin: 4px 0 0;
		color: var(--text-3);
	}
	.requires b {
		color: var(--text-2);
		font-weight: 560;
	}
	.error {
		color: var(--danger);
	}
	.preview-warn {
		margin-top: 4px;
		color: var(--warn-text);
		font-weight: 500;
	}
	.error-body {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 6px;
		min-width: 0;
	}
	.error-loc {
		padding: 1px 7px;
		border-radius: min(6px, var(--max-radius));
		border: 1px solid color-mix(in oklab, var(--danger) 40%, transparent);
		background: color-mix(in oklab, var(--danger) 12%, transparent);
		font-family: var(--mono);
		font-size: 11.5px;
		font-weight: 600;
		color: var(--danger);
		white-space: nowrap;
	}
	.error-loc:hover {
		background: color-mix(in oklab, var(--danger) 20%, transparent);
	}

	.insert-groups {
		display: grid;
		gap: 8px;
	}
	.core-vars,
	.cond-chips {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.var-chip,
	.cond-chip {
		padding: 4px 9px;
		border-radius: min(8px, var(--max-radius));
		border: 1px dashed var(--border-strong);
		font-family: var(--mono);
		font-size: 12px;
		transition:
			background 140ms,
			border-color 140ms,
			transform 140ms var(--ease-spring);
	}
	.var-chip {
		color: var(--accent);
	}
	.var-chip:hover {
		border-style: solid;
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 10%, transparent);
	}
	.cond-chip {
		color: var(--text-2);
	}
	.cond-chip:hover {
		border-style: solid;
		border-color: color-mix(in oklab, var(--accent) 45%, transparent);
		background: color-mix(in oklab, var(--accent) 8%, transparent);
		color: var(--text);
	}
	.var-chip:active,
	.cond-chip:active {
		transform: scale(0.95);
	}

	.var-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
		gap: 4px;
		max-height: 260px;
		overflow-y: auto;
	}
	.var {
		display: flex;
		align-items: baseline;
		gap: 8px;
		padding: 6px 10px;
		border-radius: min(8px, var(--max-radius));
		text-align: left;
		min-width: 0;
	}
	.var:hover {
		background: var(--surface-hover);
	}
	.var code {
		font-size: 12px;
		color: var(--accent);
		white-space: nowrap;
	}
	.var span {
		font-size: 12.5px;
		color: var(--text-3);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
</style>
