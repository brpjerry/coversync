// Appearance: the top bar's sort menu, the sidebar's tag filters and the album
// grid's cover size. Loaded at start-up because the top bar, sidebar and grid
// need them.

import {
	api,
	type AppearanceResponse,
	type AppearanceSetup,
	type TagGroup,
	type TagKind
} from './api';
import { SetupStore } from './setup-store.svelte';
import { toast } from './toast.svelte';

/** As the daemon has them, so the top bar, sidebar and grid are right before it answers. */
export const DEFAULT_SORTS = ['album_artist', 'album', 'date', 'added'];
export const DEFAULT_FILTERS = ['genre', 'album_artist', 'date', 'attention'];
const DEFAULT_LABELS: Record<string, string> = {
	album_artist: 'Album artist',
	album: 'Album',
	date: 'Year',
	genre: 'Genre',
	added: 'Recently added',
	attention: 'Needs attention'
};
export const COVER_SIZES = { min: 120, max: 320, default: 176 };

class AppearanceStore extends SetupStore<AppearanceResponse, AppearanceSetup> {
	sortable = $state<TagKind[]>([]);
	filterable = $state<TagKind[]>([]);
	groups = $state<TagGroup[]>([]);
	/** Loaded, or given up on: the grid can lay out without jumping later. */
	settled = $derived(this.loaded || this.failed);

	constructor() {
		super({
			sort_tabs: DEFAULT_SORTS,
			filter_tags: DEFAULT_FILTERS,
			cover_size: COVER_SIZES.default
		});
	}

	protected fetch() {
		return api.appearance();
	}

	protected async send(settings: AppearanceSetup) {
		const r = await api.saveAppearance(settings);
		toast('Appearance saved', 'success');
		return r;
	}

	protected take(r: AppearanceResponse) {
		this.sortable = r.sortable;
		this.filterable = r.filterable;
		this.groups = r.groups;
		return r.setup;
	}

	label(id: string) {
		const found =
			this.sortable.find((s) => s.id === id) ?? this.filterable.find((s) => s.id === id);
		return found?.label ?? DEFAULT_LABELS[id] ?? id;
	}
}

export const appearance = new AppearanceStore();
