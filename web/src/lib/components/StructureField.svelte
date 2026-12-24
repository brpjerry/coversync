<script lang="ts">
	import { tick } from 'svelte';
	import CornerDownRight from '@lucide/svelte/icons/corner-down-right';
	import CircleX from '@lucide/svelte/icons/circle-x';
	import Ruler from '@lucide/svelte/icons/ruler';
	import Eye from '@lucide/svelte/icons/eye';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import ShowAll from './ShowAll.svelte';
	import { api, type StructurePreview } from '#lib/api.ts';
	import { fold } from '#lib/format.ts';
	import { session } from '#lib/session.svelte.ts';
	import {
		editEnter,
		editTab,
		extractLimits,
		extractTemplateCollections,
		insertSnippet,
		offsetAtLineCol,
		rewriteLimit,
		tokenizeStructure,
		type EditResult
	} from '#lib/structure-editor.ts';

	interface Props {
		value: string;
		/** Library setup's separator: names take the first of a tag's values. */
		separator: string;
		/** The library folder, shown in front of the previewed paths. */
		folder: string;
		suggestions: string[];
		variables: { id: string; label: string; group: string }[];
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
	let preview = $state<StructurePreview | null>(null);
	let previewFailed = $state(false);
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
	let seq = 0;

	let lines = $derived(tokenizeStructure(value));
	let errorLine = $derived(preview?.error && preview.error_line ? preview.error_line : null);

	/** Configured collections (trimmed like Rust `str::trim()`, non-empty) plus any collection strings referenced in `{% if %}` conditions. */
	let cleanCollections = $derived(
		collections.map((c) => c.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '')).filter(Boolean)
	);
	let scenarioCollections = $derived([
		...new Set([...cleanCollections, ...extractTemplateCollections(value)])
	]);
	let showScenarios = $derived(scenarioCollections.length > 0 || /\bcollection\b/.test(value));
	let effectivePreviewCollection = $derived(
		previewCollection && !scenarioCollections.includes(previewCollection)
			? undefined
			: previewCollection
	);

	// Again after signing back in, if the last preview was refused.
	// Send raw `value` (untrimmed) so `error_line` / `error_column` match the editor's lines.
	$effect(() => {
		void session.generation;
		void variables;
		const structure = value;
		const sep = separator;
		const col = effectivePreviewCollection;
		const mine = ++seq;
		preview = null;
		previewFailed = false;
		const timer = setTimeout(async () => {
			try {
				// A device's goes by the daemon's saved separator, which this page may not have yet.
				const p = await api.preview(structure, device ? undefined : sep, col, device);
				if (mine === seq) {
					preview = p;
					previewFailed = false;
				}
			} catch {
				// The preview is a convenience; saving still validates.
				if (mine === seq) previewFailed = true;
			}
		}, 250);
		return () => clearTimeout(timer);
	});

	async function applyEdit(res: EditResult) {
		const el = textarea;
		const direction = el?.selectionDirection ?? undefined;
		if (el && el.value !== res.value) {
			const before = el.value;
			let start = 0;
			while (start < before.length && before[start] === res.value[start]) start++;
			let end = before.length;
			let nextEnd = res.value.length;
			while (end > start && nextEnd > start && before[end - 1] === res.value[nextEnd - 1]) {
				end--;
				nextEnd--;
			}
			const inserted = res.value.slice(start, nextEnd);
			el.focus();
			el.setSelectionRange(start, end);
			document.execCommand(inserted ? 'insertText' : 'delete', false, inserted);
		}
		value = res.value;
		await tick();
		if (!el) return;
		el.focus();
		el.setSelectionRange(res.start, res.end, direction);
	}

	/** Put `{id}` at the cursor and keep editing after it. */
	function insert(id: string) {
		const text = textarea?.value ?? value;
		const start = textarea?.selectionStart ?? text.length;
		const end = textarea?.selectionEnd ?? text.length;
		applyEdit(insertSnippet(text, start, end, `{${id}}`));
	}

	function insertCondition(kind: 'collection' | 'multi_disc' | 'not_single') {
		const text = textarea?.value ?? value;
		const start = textarea?.selectionStart ?? text.length;
		const end = textarea?.selectionEnd ?? text.length;
		if (kind === 'collection') {
			const sample = (cleanCollections[0] || 'Soundtracks')
				.replace(/\\/g, '\\\\')
				.replace(/"/g, '\\"');
			const snippet = [
				'{% if collection == "" %}',
				'  {collection}/{album}',
				'{% else %}',
				'  {album_artist}/{album}',
				'{% endif %}'
			].join('\n');
			const edit = insertSnippet(text, start, end, snippet, '""');
			const at = edit.start + 1;
			applyEdit({
				value: edit.value.slice(0, at) + sample + edit.value.slice(at),
				start: at,
				end: at + sample.length
			});
		} else if (kind === 'multi_disc') {
			applyEdit(insertSnippet(text, start, end, '{% if multi_disc %}{disc_number}-{% endif %}'));
		} else {
			applyEdit(insertSnippet(text, start, end, '{% if not single %}{track_number} - {% endif %}'));
		}
	}

	function insertDeclaration() {
		const text = textarea?.value ?? value;
		applyEdit(
			insertSnippet(
				text,
				0,
				0,
				'{% set album_slug = {album}/<{disc_number}-><{track_number} - >{title} %}\n',
				'album_slug'
			)
		);
	}

	function onkeydown(e: KeyboardEvent) {
		if (e.isComposing || e.keyCode === 229) return;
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
		if (!preview?.error_line || !textarea) return;
		const off = offsetAtLineCol(textarea.value, preview.error_line, preview.error_column ?? 1);
		textarea.focus();
		textarea.setSelectionRange(off, off);
	}

	/** Core and Custom variables are one click away; the rest sit under "Show all variables". */
	let coreVars = $derived(variables.filter((v) => v.group === 'core' || v.group === 'custom'));
	let otherVars = $derived(variables.filter((v) => v.group !== 'core' && v.group !== 'custom'));
	let shownVars = $derived(
		otherVars.filter((v) => fold(`${v.id} ${v.label}`).includes(fold(varFilter.trim())))
	);
	let prefix = $derived(folder.trim() ? `${folder.trim().replace(/\/$/, '')}/` : '');

	/** Text variables the structure uses, each with its limit ('' for none). */
	let limits = $derived(extractLimits(value));
	/** Rewrite every `{id}` token with the new limit; empty or 0 removes it. */
	function setLimit(id: string, raw: string) {
		value = rewriteLimit(value, id, raw);
	}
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
				{#each scenarioCollections as col (col)}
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

		{#if previewFailed}
			<p class="muted">Could not load preview right now.</p>
		{:else if preview?.error}
			<p class="error">
				<CircleX size={14} />
				<span class="error-body">
					{#if preview.error_line}
						<button type="button" class="error-loc tabular" onclick={jumpToError}>
							Line {preview.error_line}{#if preview.error_column}, col {preview.error_column}{/if}
						</button>
					{/if}
					<span>{preview.error}</span>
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
				<p class="preview-warn" role="status">
					<TriangleAlert size={14} />
					<span>{preview.warning}</span>
				</p>
			{/if}
			{#if device && preview.examples.length}
				<p class="requires">Example paths shown before device filename deduplication.</p>
			{/if}
			{#if device && (preview.requires.length || preview.examples.some((e) => e.missing.length))}
				<p class="requires">
					Files with missing tags still sync. Missing values are omitted, or replaced with <b>_</b>
					if an entire segment is empty.
				</p>
			{:else if preview.requires.length}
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

	{#if limits.length}
		<div class="limits" role="group" aria-label="Maximum lengths">
			<span class="limits-label"><Ruler size={14} /> Max length</span>
			{#each limits as [id, max] (id)}
				<label class={['limit', { on: !!max }]}>
					<code>{id}</code>
					<input
						type="number"
						min="1"
						max="180"
						inputmode="numeric"
						placeholder="any"
						value={max}
						oninput={(e) => setLimit(id, e.currentTarget.value)}
						aria-label="Maximum length of {label(id)}, in characters"
					/>
				</label>
			{/each}
			<span class="limits-hint">
				Maximum characters. Longer values are truncated, preferably at a word boundary.
			</span>
		</div>
	{/if}

	<div class="insert-groups">
		<div class="core-vars" role="group" aria-label="Insert a core variable">
			{#each coreVars as v (v.id)}
				<button
					type="button"
					class="var-chip"
					onclick={() => insert(v.id)}
					title="Insert {`{${v.id}}`} ({v.label})"
				>
					{`{${v.id}}`}
				</button>
			{/each}
		</div>
		<div class="cond-chips" role="group" aria-label="Insert a conditional block">
			<button
				type="button"
				class="cond-chip"
				onclick={() => insertCondition('collection')}
				title="Insert a multi-line collection condition"
			>
				{'{% if collection == "…" %}'}
			</button>
			<button
				type="button"
				class="cond-chip"
				onclick={() => insertCondition('multi_disc')}
				title="Insert a multi-disc prefix condition"
			>
				{'{% if multi_disc %}'}
			</button>
			<button
				type="button"
				class="cond-chip"
				onclick={() => insertCondition('not_single')}
				title="Insert a track-number prefix unless the album is a single"
			>
				{'{% if not single %}'}
			</button>
			<button
				type="button"
				class="cond-chip"
				onclick={insertDeclaration}
				title="Declare a reusable path fragment at the top of the structure"
			>
				{'{% set name = … %}'}
			</button>
		</div>
	</div>

	<ShowAll label="Show all variables" count={otherVars.length}>
		<input class="var-filter" placeholder="Filter variables" bind:value={varFilter} />
		<div class="var-grid">
			{#each shownVars as v (v.id)}
				<button type="button" class="var" onclick={() => insert(v.id)} title="Insert {`{${v.id}}`}">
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
		or <code>{'{% set name %}'}</code>…<code>{'{% endset %}'}</code>. Indentation around line breaks
		is ignored. Legacy <code>&lt; &gt;</code> optional syntax is still supported.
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
		border-radius: 12px;
		border: 1px solid var(--border);
		background: var(--editor-bg);
		overflow: hidden;
		transition:
			border-color 160ms,
			background 160ms,
			box-shadow 200ms;
	}
	@media (prefers-color-scheme: light) {
		:global(:root:not([data-theme='dark'])) .editor {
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
		align-items: stretch;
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
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 12px;
		line-height: 21px;
		text-align: right;
		user-select: none;
	}
	.gutter span {
		display: block;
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
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 13.5px;
		line-height: 21px;
		letter-spacing: 0;
		tab-size: 2;
		white-space: pre;
		word-spacing: normal;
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
		-webkit-text-fill-color: transparent;
		caret-color: var(--text);
	}
	.code-stack textarea::selection {
		background: color-mix(in oklab, var(--accent) 32%, transparent);
		color: transparent;
		-webkit-text-fill-color: transparent;
	}

	.tok-plain {
		color: var(--text);
	}
	.tok-var {
		color: var(--accent);
	}
	.tok-limit {
		color: color-mix(in oklab, var(--accent) 55%, var(--hl-op));
	}
	.tok-dir-delim {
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
	.tok-slash {
		color: var(--text-3);
	}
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
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
	}

	.suggestions {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.suggestion {
		max-width: 100%;
		padding: 5px 10px;
		border-radius: 8px;
		border: 1px solid var(--border);
		background: var(--surface);
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 12px;
		text-align: left;
		/* A structure with no spaces would otherwise widen the whole screen on phones. */
		overflow-wrap: anywhere;
		color: var(--text-2);
		transition:
			border-color 160ms,
			color 160ms,
			background 160ms;
	}
	.suggestion:hover {
		border-color: var(--border-strong);
		color: var(--text);
	}
	.suggestion.on {
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 10%, var(--surface));
		color: var(--text);
	}

	.limits {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 6px 8px;
	}
	.limits-label {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		margin-right: 2px;
		font-size: 12.5px;
		font-weight: 600;
		color: var(--text-2);
	}
	.limit {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		height: 30px;
		padding: 0 4px 0 9px;
		border-radius: 8px;
		border: 1px solid var(--border);
		background: var(--surface);
		font-size: 12px;
		color: var(--text-2);
		transition:
			border-color 160ms,
			background 160ms;
	}
	.limit.on {
		border-color: color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 10%, var(--surface));
		color: var(--text);
	}
	.limit:focus-within {
		border-color: var(--accent);
	}
	.limit input {
		width: 48px;
		height: 22px;
		padding: 0 6px;
		border: 0;
		border-radius: 6px;
		background: var(--bg-raised);
		color: var(--text);
		font: inherit;
		font-variant-numeric: tabular-nums;
		text-align: right;
		appearance: textfield;
		-moz-appearance: textfield;
	}
	.limit input::-webkit-inner-spin-button,
	.limit input::-webkit-outer-spin-button {
		appearance: none;
		margin: 0;
	}
	.limit input:focus {
		outline: none;
	}
	.limit input::placeholder {
		color: var(--text-3);
	}
	.limits-hint {
		flex-basis: 100%;
		font-size: 12px;
		color: var(--text-3);
	}

	.preview {
		display: grid;
		gap: 8px;
		padding: 14px 16px;
		border-radius: 14px;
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
		border-radius: 999px;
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
		display: flex;
		align-items: flex-start;
		gap: 7px;
		margin: 0;
		color: var(--danger);
	}
	.error :global(svg) {
		flex: none;
		margin-top: 3px;
	}
	.preview-warn {
		display: flex;
		align-items: flex-start;
		gap: 7px;
		margin: 4px 0 0;
		color: var(--warn-text);
		font-weight: 500;
	}
	.preview-warn :global(svg) {
		flex: none;
		margin-top: 3px;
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
		border-radius: 6px;
		border: 1px solid color-mix(in oklab, var(--danger) 40%, transparent);
		background: color-mix(in oklab, var(--danger) 12%, transparent);
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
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
		border-radius: 8px;
		border: 1px dashed var(--border-strong);
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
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

	.var-filter {
		height: 36px;
		padding: 0 12px;
		border-radius: 10px;
		border: 1px solid var(--border);
		background: var(--surface);
		outline: none;
	}
	.var-filter:focus {
		border-color: color-mix(in oklab, var(--accent) 60%, transparent);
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
		border-radius: 8px;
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
