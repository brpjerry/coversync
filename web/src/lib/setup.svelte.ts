// Library setup: where managed files live, how they are laid out, and the
// rules they follow. Kept at module level so unsaved edits survive switching views.

import { SvelteSet } from 'svelte/reactivity';
import {
	api,
	ApiError,
	ART,
	type ArtRules,
	type CustomTag,
	type FolderStatus,
	type HideTracks,
	type Restructured,
	type SetupResponse,
	type Substitution,
	type TagCoverage,
	type TagGroup,
	type TagKind
} from './api';
import { count } from './format';
import { SetupStore } from './setup-store.svelte';
import { toast } from './toast.svelte';
import { undoAction } from './undo-saves';

const sameList = (a: string[], b: string[]) =>
	a.length === b.length && a.every((v, i) => v === b[i]);
const copySubs = (subs: Substitution[]) => subs.map((s) => ({ ...s, tags: [...s.tags] }));
const sameSubs = (a: Substitution[], b: Substitution[]) => JSON.stringify(a) === JSON.stringify(b);
const copyCustom = (tags: CustomTag[]) => tags.map((t) => ({ ...t }));
const sameCustom = (a: CustomTag[], b: CustomTag[]) => JSON.stringify(a) === JSON.stringify(b);
const copyHide = (h: HideTracks): HideTracks => ({ enabled: h.enabled, patterns: [...h.patterns] });
const sameHide = (a: HideTracks, b: HideTracks) =>
	a.enabled === b.enabled && sameList(a.patterns, b.patterns);
const defaultHide = (defaults: string[]): HideTracks => ({
	enabled: false,
	patterns: [...defaults]
});

class LibrarySetupStore extends SetupStore<SetupResponse> {
	groups = $state<TagGroup[]>([]);
	kinds = $state<TagKind[]>([]);
	essentials = $state<string[]>([]);
	albumKinds = $state<string[]>([]);
	notEditable = $state<string[]>([]);
	suggestions = $state<string[]>([]);
	variables = $state<{ id: string; label: string; group: string }[]>([]);
	artFileNames = $state<string[]>([]);
	hideTrackDefaults = $state<string[]>([]);
	coverage = $state<TagCoverage | null>(null);

	/** As last saved on the daemon. */
	saved = $state({
		required: [] as string[],
		folder: '',
		structure: '',
		art: { required: false, placement: 'file', file_name: 'cover' } as ArtRules,
		separator: ';',
		splitAt: [] as string[],
		substitutions: [] as Substitution[],
		collections: [] as string[],
		customTags: [] as CustomTag[],
		hideTracks: { enabled: false, patterns: [] } as HideTracks,
		structureUses: [] as string[],
		structureRequires: [] as string[]
	});
	/** Being edited. */
	required = new SvelteSet<string>();
	folder = $state('');
	structure = $state('');
	art = $state<ArtRules>({ required: false, placement: 'file', file_name: 'cover' });
	/** Kept as typed, spaces included: "; " isn't ";". */
	separator = $state(';');
	/** Phrases names are split at, like "feat.", in order. */
	splitAt = $state<string[]>([]);
	/** Regular expressions run on tags once names are split, in order. */
	substitutions = $state<Substitution[]>([]);
	/** What the import offers for an album's collection, in order. */
	collections = $state<string[]>([]);
	/** User-defined free-text tags, in order. */
	customTags = $state<CustomTag[]>([]);
	/** Rules for automatically hiding matching tracks in the Library. */
	hideTracks = $state<HideTracks>({ enabled: false, patterns: [] });
	/** The saved folder as the daemon sees it. */
	folderStatus = $state<FolderStatus | null>(null);
	/** Why the saved folder can't hold the library's database, if it can't. */
	libraryProblem = $state<string | null>(null);
	/** Bumped on every save, so album flags can be refreshed. */
	version = $state(0);
	/** Moving every album to fit the folder structure (see `moveAll`). */
	moving = $state(false);
	/** The albums the last move couldn't place, with why. */
	unmoved = $state<Restructured['failed']>([]);

	/** Tags added or removed, plus a changed folder, structure, art rule, separator, phrases, substitutions, collections or custom tags. */
	changes = $derived(
		this.saved.required.filter((id) => !this.required.has(id)).length +
			[...this.required].filter((id) => !this.saved.required.includes(id)).length +
			(this.folder.trim() !== this.saved.folder ? 1 : 0) +
			(this.structure.trim() !== this.saved.structure ? 1 : 0) +
			(this.art.required !== this.saved.art.required ? 1 : 0) +
			(this.art.placement !== this.saved.art.placement ? 1 : 0) +
			((this.art.file_name.trim() || 'cover') !== this.saved.art.file_name ? 1 : 0) +
			(this.separator !== this.saved.separator ? 1 : 0) +
			(sameList(this.splitAt, this.saved.splitAt) ? 0 : 1) +
			(sameSubs(this.substitutions, this.saved.substitutions) ? 0 : 1) +
			(sameList(this.collections, this.saved.collections) ? 0 : 1) +
			(sameCustom(this.customTags, this.saved.customTags) ? 0 : 1) +
			(sameHide(this.hideTracks, this.saved.hideTracks) ? 0 : 1)
	);

	protected fetch() {
		return api.setup();
	}

	protected take(r: SetupResponse, first: boolean) {
		if (first) {
			this.essentials = r.essentials;
			this.notEditable = r.not_editable;
			this.suggestions = r.suggestions;
			this.artFileNames = r.art_file_names;
			this.hideTrackDefaults = r.hide_track_defaults ?? [];
		}
		// With unsaved edits, the setup as saved (elsewhere, say) still moves
		// under them, so Revert goes back to it.
		if (first || this.changes === 0) this.#apply(r);
		else this.#rebase(r);
	}

	async loadCoverage() {
		try {
			this.coverage = await api.coverage();
		} catch {
			// Coverage is informational; the rules still work without it.
		}
	}

	/** The setup as saved, and what the daemon owns; fields not edited here follow it. */
	#rebase(r: SetupResponse) {
		const s = r.setup;
		const was = this.saved;
		// Groups, kinds, albumKinds and variables grow/shrink as custom tags change.
		this.groups = r.groups;
		this.kinds = r.kinds;
		this.albumKinds = r.album_kinds;
		this.variables = r.variables;
		const customTags = s.rules.custom_tags ?? [];
		const hideTracks = s.rules.hide_tracks
			? copyHide(s.rules.hide_tracks)
			: defaultHide(r.hide_track_defaults ?? this.hideTrackDefaults);
		this.saved = {
			required: s.rules.required_tags,
			folder: s.folder ?? '',
			structure: s.structure,
			art: s.rules.art,
			separator: s.rules.separator,
			splitAt: s.rules.split_at,
			substitutions: s.rules.substitutions,
			collections: s.rules.collections,
			customTags,
			hideTracks,
			structureUses: r.structure_uses,
			structureRequires: r.structure_requires
		};
		// A report on albums in another folder, structure or separator goes.
		if (
			this.saved.folder !== was.folder ||
			this.saved.structure !== was.structure ||
			this.saved.separator !== was.separator
		)
			this.unmoved = [];
		const requiredKept =
			this.required.size === was.required.length &&
			was.required.every((id) => this.required.has(id));
		if (requiredKept) {
			this.required.clear();
			for (const id of s.rules.required_tags) this.required.add(id);
		}
		if (this.folder.trim() === was.folder) this.folder = this.saved.folder;
		if (this.structure.trim() === was.structure) this.structure = this.saved.structure;
		if (this.art.required === was.art.required) this.art.required = s.rules.art.required;
		if (this.art.placement === was.art.placement) this.art.placement = s.rules.art.placement;
		if ((this.art.file_name.trim() || 'cover') === was.art.file_name)
			this.art.file_name = s.rules.art.file_name;
		if (this.separator === was.separator) this.separator = s.rules.separator;
		if (sameList(this.splitAt, was.splitAt)) this.splitAt = [...s.rules.split_at];
		if (sameSubs(this.substitutions, was.substitutions))
			this.substitutions = copySubs(s.rules.substitutions);
		if (sameList(this.collections, was.collections)) this.collections = [...s.rules.collections];
		if (sameCustom(this.customTags, was.customTags)) this.customTags = copyCustom(customTags);
		if (sameHide(this.hideTracks, was.hideTracks)) this.hideTracks = copyHide(hideTracks);
		this.folderStatus = r.folder;
		this.libraryProblem = r.library_problem;
	}

	#apply(r: SetupResponse) {
		const s = r.setup;
		this.#rebase(r);
		this.required.clear();
		for (const id of s.rules.required_tags) this.required.add(id);
		this.folder = this.saved.folder;
		this.structure = this.saved.structure;
		this.art = { ...s.rules.art };
		this.separator = s.rules.separator;
		this.splitAt = [...s.rules.split_at];
		this.substitutions = copySubs(s.rules.substitutions);
		this.collections = [...s.rules.collections];
		this.customTags = copyCustom(s.rules.custom_tags ?? []);
		this.hideTracks = copyHide(this.saved.hideTracks);
	}

	label(id: string) {
		if (id === ART) return 'Album art';
		return this.kinds.find((k) => k.id === id)?.label ?? id;
	}

	toggle(id: string, on = !this.required.has(id)) {
		if (on) this.required.add(id);
		else this.required.delete(id);
	}

	setAll(ids: string[], on: boolean) {
		for (const id of ids) this.toggle(id, on);
	}

	removeCustomTag(index: number) {
		const [removed] = this.customTags.splice(index, 1);
		if (!removed?.id) return;
		this.required.delete(removed.id);
		const next: Substitution[] = [];
		for (const sub of this.substitutions) {
			if (!sub.tags.includes(removed.id)) {
				next.push(sub);
				continue;
			}
			const tags = sub.tags.filter((t) => t !== removed.id);
			if (tags.length > 0) next.push({ ...sub, tags });
		}
		this.substitutions = next;
	}

	revert() {
		this.required.clear();
		for (const id of this.saved.required) this.required.add(id);
		this.folder = this.saved.folder;
		this.structure = this.saved.structure;
		this.art = { ...this.saved.art };
		this.separator = this.saved.separator;
		this.splitAt = [...this.saved.splitAt];
		this.substitutions = copySubs(this.saved.substitutions);
		this.collections = [...this.saved.collections];
		this.customTags = copyCustom(this.saved.customTags);
		this.hideTracks = copyHide(this.saved.hideTracks);
	}

	/** Move every album the saved folder structure puts elsewhere, and say what moved. */
	async moveAll() {
		if (this.moving) return;
		this.moving = true;
		const n = (k: number, one: string) => `${count(k)} ${k === 1 ? one : `${one}s`}`;
		const { folder, structure, separator } = this.saved;
		try {
			const r = await api.restructureLibrary();
			// Kept only while it's about the folder, structure and separator it was made in.
			const kept =
				this.saved.folder === folder &&
				this.saved.structure === structure &&
				this.saved.separator === separator;
			if (kept) this.unmoved = r.failed;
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
					`${n(r.failed.length, 'album')} couldn't be moved (` +
						(kept ? 'see Library setup' : 'Library setup changed during move') +
						')',
					'error',
					8000
				);
		} catch (e) {
			toast(e instanceof ApiError ? e.message : 'Failed to move albums', 'error', 8000);
		} finally {
			this.moving = false;
		}
	}

	save() {
		return this.write(async () => {
			try {
				// Send in catalog order; the daemon normalizes the same way.
				const ids = this.kinds.map((k) => k.id).filter((id) => this.required.has(id));
				const r = await api.saveSetup({
					rules: {
						required_tags: ids,
						art: { ...this.art, file_name: this.art.file_name.trim() },
						separator: this.separator,
						split_at: this.splitAt,
						substitutions: this.substitutions,
						collections: this.collections,
						custom_tags: this.customTags,
						hide_tracks: copyHide(this.hideTracks)
					},
					folder: this.folder.trim() || null,
					structure: this.structure.trim()
				});
				this.#apply(r);
				this.version++;
				if (r.adopted)
					toast(`Opened library in ${r.setup.folder} with its saved rules`, 'info', 6000);
				else toast('Library setup saved', 'success');
			} catch (e) {
				toast(e instanceof ApiError ? e.message : 'Failed to save Library setup', 'error', 6000);
			}
		});
	}
}

export const setup = new LibrarySetupStore();
