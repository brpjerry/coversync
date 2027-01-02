<script lang="ts">
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import CircleX from '@lucide/svelte/icons/circle-x';
	import FolderPlus from '@lucide/svelte/icons/folder-plus';
	import LibraryBig from '@lucide/svelte/icons/library-big';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import { fade } from 'svelte/transition';
	import { api } from '#lib/api.ts';
	import { plural } from '#lib/format.ts';
	import { LiveAnswer } from '#lib/live-answer.svelte.ts';

	interface Props {
		value: string;
		id: string;
		label: string;
		placeholder: string;
		/**
		 * Inbox folders must exist; a Library folder can be created on Save, an uploads
		 * folder by the first upload, and a trash folder once files go there.
		 */
		purpose: 'inbox' | 'library' | 'uploads' | 'trash';
		/** The folder as saved, to tell switching to another library from keeping this one. */
		saved?: string;
		/** Why the folder as saved isn't available, if it isn't. */
		problem?: string | null;
		/** The folder used while the field is empty, checked in its place. */
		fallback?: string;
	}
	let {
		value = $bindable(),
		id,
		label,
		placeholder,
		purpose,
		saved,
		problem = null,
		fallback = ''
	}: Props = $props();

	const check = new LiveAnswer(() => {
		// Again after a save, which can create it, and once it's back.
		void [saved, problem];
		const path = value.trim() || fallback.trim();
		return path ? () => api.checkFolder(path) : undefined;
	});

	type Tone = 'ok' | 'info' | 'library' | 'warn' | 'error';
	type Verdict = { tone: Tone; text: string };
	/** What each kind of folder says when it's not set, read-only or fine, and when it would be created. */
	const TEXTS: Record<
		Props['purpose'],
		{ unset: Verdict; created?: string; readOnly: Verdict; ok: string }
	> = {
		inbox: {
			unset: { tone: 'warn', text: 'Not set. Scanning is disabled.' },
			readOnly: {
				tone: 'warn',
				text: 'Found. Read-only for coversyncd, so only Copy mode works.'
			},
			ok: 'Found and writable.'
		},
		library: {
			unset: { tone: 'warn', text: 'Not set. A Library folder is required to import.' },
			created: 'when you save',
			readOnly: { tone: 'error', text: 'Read-only for coversyncd. Choose a writable folder.' },
			ok: 'Ready for imports.'
		},
		uploads: {
			unset: { tone: 'warn', text: 'Not set. Set an Inbox or uploads folder to enable uploads.' },
			created: 'on first upload',
			readOnly: {
				tone: 'error',
				text: 'Read-only for coversyncd. Choose a writable folder for uploads.'
			},
			ok: 'Ready for uploads.'
		},
		trash: {
			unset: { tone: 'info', text: 'Not set. Files are deleted permanently.' },
			created: 'when needed',
			readOnly: { tone: 'error', text: 'Read-only for coversyncd. Choose a writable folder.' },
			ok: 'Ready.'
		}
	};
	let verdict = $derived.by((): Verdict | null => {
		const texts = TEXTS[purpose];
		const status = check.value;
		if (check.error) return { tone: 'error', text: check.error };
		if (problem && value.trim() === saved) return { tone: 'error', text: problem };
		if (!value.trim() && !fallback.trim()) return texts.unset;
		if (!status) return null;
		if (status.exists && !status.dir)
			return { tone: 'error', text: "That's a file, not a folder." };
		if (!status.exists) {
			if (!texts.created) return { tone: 'error', text: 'Folder not found.' };
			return status.creatable
				? { tone: 'info', text: `Doesn't exist yet; will be created ${texts.created}.` }
				: {
						tone: 'error',
						text: "Doesn't exist and can't be created. The parent folder must exist and be writable by coversyncd."
					};
		}
		if (!status.writable) return texts.readOnly;
		if (purpose === 'library' && value.trim() !== saved) {
			const n = status.library;
			if (n === null) return { tone: 'info', text: 'Saving starts a new library here.' };
			return {
				tone: 'library',
				text: `Contains an existing coversync library (${plural(n, 'track')}). Saving switches to it and loads its rules.`
			};
		}
		return { tone: 'ok', text: texts.ok };
	});
</script>

<div class="folder-field">
	<label for={id}>{label}</label>
	<div class={['row', { bad: verdict?.tone === 'error' }]}>
		<FolderOpen size={17} />
		<input
			{id}
			bind:value
			{placeholder}
			spellcheck="false"
			autocomplete="off"
			autocapitalize="off"
		/>
	</div>
	{#if check.busy}
		<p class="verdict muted"><span class="spin"><LoaderCircle size={14} /></span> Checking…</p>
	{:else if verdict}
		{#key verdict.text}
			<p class="verdict {verdict.tone}" in:fade={{ duration: 160 }}>
				{#if verdict.tone === 'ok'}<CircleCheck size={14} />
				{:else if verdict.tone === 'info'}<FolderPlus size={14} />
				{:else if verdict.tone === 'library'}<LibraryBig size={14} />
				{:else if verdict.tone === 'warn'}<CircleAlert size={14} />
				{:else}<CircleX size={14} />{/if}
				{verdict.text}
			</p>
		{/key}
	{/if}
</div>

<style>
	.folder-field {
		display: grid;
		gap: 8px;
	}
	label {
		font-size: 12.5px;
		font-weight: 550;
		color: var(--text-2);
	}
	.row {
		display: flex;
		align-items: center;
		gap: 10px;
		height: 44px;
		padding: 0 14px;
		border-radius: min(12px, var(--max-radius));
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text-3);
		transition:
			border-color 160ms,
			background 160ms,
			box-shadow 200ms;
	}
	.row:focus-within {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		background: var(--bg-raised);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	.row.bad {
		border-color: color-mix(in oklab, var(--danger) 60%, transparent);
	}
	input {
		flex: 1;
		min-width: 0;
		border: 0;
		outline: 0;
		background: none;
		color: var(--text);
		font-family: var(--mono);
		font-size: 14px;
	}
	.verdict {
		display: flex;
		align-items: center;
		gap: 6px;
		margin: 0;
		font-size: 13px;
	}
	.verdict :global(svg) {
		flex: none;
	}
	.ok {
		color: var(--success);
	}
	.info,
	.library {
		color: var(--accent);
	}
	.warn {
		color: var(--warn);
	}
	.error {
		color: var(--danger);
	}
	.muted {
		color: var(--text-3);
	}
</style>
