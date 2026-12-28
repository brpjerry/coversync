// Library setup: where managed files live, how they are laid out, and the
// rules they follow. Kept at module level so unsaved edits survive switching views.

import {
	api,
	ART,
	type LibrarySetup,
	type Restructured,
	type SetupResponse,
	type TagCoverage,
	type TagGroup,
	type TagKind
} from './api';
import { count } from './format';
import { SetupStore } from './setup-store.svelte';
import { toast } from './toast.svelte';
import { undoAction } from './undo-saves';

/** `folder` is '' without one. */
type Settings = LibrarySetup['rules'] & { folder: string; structure: string };

class LibrarySetupStore extends SetupStore<SetupResponse, Settings> {
	groups = $state<TagGroup[]>([]);
	kinds = $state<TagKind[]>([]);
	essentials = $state<string[]>([]);
	albumKinds = $state<string[]>([]);
	notEditable = $state<string[]>([]);
	suggestions = $state<string[]>([]);
	variables = $state<TagKind[]>([]);
	artFileNames = $state<string[]>([]);
	hideTrackDefaults = $state<string[]>([]);
	coverage = $state<TagCoverage | null>(null);
	/** Catalog kinds the saved structure uses, and those it needs on every file. */
	structureUses = $state<string[]>([]);
	structureRequires = $state<string[]>([]);
	/** Why the saved folder's Library isn't available, if it isn't. */
	libraryProblem = $state<string | null>(null);
	/** Moving every album to fit the folder structure (see `moveAll`). */
	moving = $state(false);
	/** The albums the last move couldn't place, with why. */
	unmoved = $state<Restructured['failed']>([]);

	constructor() {
		super({
			required_tags: [],
			art: { required: false, placement: 'file', file_name: 'cover' },
			separator: ';',
			split_at: [],
			substitutions: [],
			collections: [],
			custom_tags: [],
			hide_tracks: { enabled: false, patterns: [] },
			folder: '',
			structure: ''
		});
	}

	/** The separator stays as typed, spaces included: "; " isn't ";". */
	protected clean(s: Settings) {
		return {
			...s,
			// In catalog order, as the daemon keeps them.
			required_tags: this.kinds.map((k) => k.id).filter((id) => s.required_tags.includes(id)),
			art: { ...s.art, file_name: s.art.file_name.trim() || 'cover' },
			folder: s.folder.trim(),
			structure: s.structure.trim()
		};
	}

	protected fetch() {
		return api.setup();
	}

	protected async send({ folder, structure, ...rules }: Settings) {
		const r = await api.saveSetup({ rules, folder: folder || null, structure });
		this.unmoved = [];
		if (r.adopted) toast(`Opened library in ${r.setup.folder} with its saved rules`, 'info', 6000);
		else toast('Library setup saved', 'success');
		return r;
	}

	protected take(r: SetupResponse) {
		this.groups = r.groups;
		this.kinds = r.kinds;
		this.essentials = r.essentials;
		this.albumKinds = r.album_kinds;
		this.notEditable = r.not_editable;
		this.suggestions = r.suggestions;
		this.variables = r.variables;
		this.artFileNames = r.art_file_names;
		this.hideTrackDefaults = r.hide_track_defaults;
		this.structureUses = r.structure_uses;
		this.structureRequires = r.structure_requires;
		this.libraryProblem = r.library_problem;
		const { rules, folder, structure } = r.setup;
		return { ...rules, folder: folder ?? '', structure };
	}

	async loadCoverage() {
		try {
			this.coverage = await api.coverage();
		} catch {
			// Coverage is informational; the rules still work without it.
		}
	}

	/** A required tag, or one the folder structure needs on every branch (`{collection}` is always optional). */
	needs(kind: string) {
		return this.saved.required_tags.includes(kind) || this.structureRequires.includes(kind);
	}

	label(id: string) {
		if (id === ART) return 'Album art';
		return this.kinds.find((k) => k.id === id)?.label ?? id;
	}

	setRequired(ids: string[], on: boolean) {
		const others = this.draft.required_tags.filter((id) => !ids.includes(id));
		this.draft.required_tags = on ? [...others, ...ids] : others;
	}

	removeCustomTag(index: number) {
		const [removed] = this.draft.custom_tags.splice(index, 1);
		if (!removed.id) return;
		this.setRequired([removed.id], false);
		// A substitution that changed only this tag goes with it.
		this.draft.substitutions = this.draft.substitutions.flatMap((sub) => {
			const tags = sub.tags.filter((t) => t !== removed.id);
			return tags.length || !sub.tags.length ? [{ ...sub, tags }] : [];
		});
	}

	/** Move every album the saved folder structure puts elsewhere, and say what moved. */
	async moveAll() {
		if (this.moving) return;
		this.moving = true;
		const n = (k: number, one: string) => `${count(k)} ${k === 1 ? one : `${one}s`}`;
		try {
			const r = await api.restructureLibrary();
			this.unmoved = r.failed;
			if (r.albums)
				toast(
					`Moved ${n(r.files, 'file')} across ${n(r.albums, 'album')} to match the folder structure`,
					'success',
					10000,
					undoAction(r.saves)
				);
			else if (!r.failed.length) toast('All albums already match the folder structure', 'success');
			if (r.failed.length)
				toast(
					`${n(r.failed.length, 'album')} couldn't be moved (see Library setup)`,
					'error',
					8000
				);
		} catch (e) {
			toast((e as Error).message, 'error', 8000);
		} finally {
			this.moving = false;
		}
	}
}

export const setup = new LibrarySetupStore();
