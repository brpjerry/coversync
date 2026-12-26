<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { cubicOut } from 'svelte/easing';
	import { fade, fly } from 'svelte/transition';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import Disc3 from '@lucide/svelte/icons/disc-3';
	import FolderCog from '@lucide/svelte/icons/folder-cog';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Inbox from '@lucide/svelte/icons/inbox';
	import LibraryBig from '@lucide/svelte/icons/library-big';
	import Settings2 from '@lucide/svelte/icons/settings-2';
	import FolderInput from '@lucide/svelte/icons/folder-input';
	import PanelTopOpen from '@lucide/svelte/icons/panel-top-open';
	import Play from '@lucide/svelte/icons/play';
	import FilterX from '@lucide/svelte/icons/funnel-x';
	import Upload from '@lucide/svelte/icons/upload';
	import ListChecks from '@lucide/svelte/icons/list-checks';
	import SquareCheck from '@lucide/svelte/icons/square-check';
	import Square from '@lucide/svelte/icons/square';
	import Tags from '@lucide/svelte/icons/tags';
	import FolderTree from '@lucide/svelte/icons/folder-tree';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		api,
		ApiError,
		type Album,
		type AlbumDetail as Detail,
		type ImportEdits,
		type ImportPlan,
		type ImportResult,
		type Status,
		type TagWriteResult
	} from '#lib/api.ts';
	import {
		collection,
		isSetup,
		migrateSort,
		parseView,
		readPref,
		writePref,
		VIEWS,
		type Sort,
		type View
	} from '#lib/browse.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import { appearance } from '#lib/appearance.svelte.ts';
	import { inboxSetup } from '#lib/inbox-setup.svelte.ts';
	import { syncSetup } from '#lib/sync-setup.svelte.ts';
	import { devices } from '#lib/devices.svelte.ts';
	import { matcher, picked, type Filters } from '#lib/filters.ts';
	import { listen, type Listening, type NoticeHandlers, type Notices } from '#lib/events.ts';
	import { count, fold } from '#lib/format.ts';
	import { describeIncomplete } from '#lib/incomplete.ts';
	import { GRID_MAX_WIDTH, gridLayout } from '#lib/grid.ts';
	import { player } from '#lib/player.svelte.ts';
	import { session } from '#lib/session.svelte.ts';
	import { desktopApp } from '#lib/desktop.svelte.ts';
	import { notify } from '#lib/notify.ts';
	import { dismiss, toast, update, type ToastAction } from '#lib/toast.svelte.ts';
	import { undoAction, undoSaves } from '#lib/undo-saves.ts';
	import { ImportBatch, type BatchItem } from '#lib/batch.svelte.ts';
	import { TagSaves, type SaveItem, type SaveJob } from '#lib/tag-batch.svelte.ts';
	import { drafts } from '#lib/drafts.svelte.ts';
	import TopBar from '#lib/components/TopBar.svelte';
	import SortMenu from '#lib/components/SortMenu.svelte';
	import Sidebar from '#lib/components/Sidebar.svelte';
	import LibrarySetup from '#lib/components/LibrarySetup.svelte';
	import CustomTagsSetup from '#lib/components/CustomTagsSetup.svelte';
	import InboxSetup from '#lib/components/InboxSetup.svelte';
	import AppearanceSetup from '#lib/components/AppearanceSetup.svelte';
	import SyncSetup from '#lib/components/SyncSetup.svelte';
	import AlbumGrid from '#lib/components/AlbumGrid.svelte';
	import AlbumDetail from '#lib/components/AlbumDetail.svelte';
	import PlayerBar from '#lib/components/PlayerBar.svelte';
	import Toasts from '#lib/components/Toasts.svelte';
	import ContextMenu, { type MenuEntry } from '#lib/components/ContextMenu.svelte';
	import ImportDialog from '#lib/components/ImportDialog.svelte';
	import SelectionBar from '#lib/components/SelectionBar.svelte';
	import BatchBar from '#lib/components/BatchBar.svelte';
	import BatchSummary from '#lib/components/BatchSummary.svelte';
	import TagBatchDialog from '#lib/components/TagBatchDialog.svelte';
	import TagBatchProblems from '#lib/components/TagBatchProblems.svelte';
	import UploadButton from '#lib/components/UploadButton.svelte';
	import UploadsPanel from '#lib/components/UploadsPanel.svelte';
	import { uploads, UploadsUnavailable } from '#lib/uploads.svelte.ts';
	import type { Picked } from '#lib/upload-files.ts';
	import type { Draft, TagDraft } from '#lib/components/TagEditor.svelte';

	const SORT_KEY = 'coversync.sort';
	const SIDEBAR_KEY = 'coversync.sidebar';
	const NARROW = '(max-width: 900px)';

	/** Scanned on-disk files: the unmanaged inbox. */
	let albums = $state<Album[]>([]);
	/** Albums coversync manages, in the Library folder. */
	let library = $state<Album[]>([]);
	let status = $state<Status | null>(null);
	let loaded = $state(false);
	let query = $state('');
	let sort = $state<Sort>(
		migrateSort(readPref(SORT_KEY, (v): v is string => typeof v === 'string', 'album_artist'))
	);
	/** The sort in use: the chosen one, or the menu's first if it was removed in Appearance. */
	let activeSort = $derived(
		appearance.sorts.saved.includes(sort) ? sort : appearance.sorts.saved[0]
	);
	let search = $state<HTMLInputElement>();
	let detail = $state<Detail | null>(null);

	let view = $derived(parseView(page.url.searchParams.get('view')));

	// On narrow screens the sidebar is a drawer that starts closed; whether
	// it's open on wider ones is remembered.
	let narrow = $state(matchMedia(NARROW).matches);
	let sidebarClosed = $state(
		readPref(SIDEBAR_KEY, (v): v is string => v === 'collapsed' || v === 'expanded', 'expanded') ===
			'collapsed'
	);
	let drawerOpen = $state(false);
	let collapsed = $derived(narrow ? !drawerOpen : sidebarClosed);

	function toggleSidebar() {
		if (narrow) drawerOpen = !drawerOpen;
		else {
			sidebarClosed = !sidebarClosed;
			writePref(SIDEBAR_KEY, sidebarClosed ? 'collapsed' : 'expanded');
		}
	}

	$effect(() => writePref(SORT_KEY, sort));

	/** The album grid last shown, or for a setup screen opened directly, its own collection. */
	let lastGrid = $state<'inbox' | 'library'>(
		collection(parseView(page.url.searchParams.get('view'))) ?? 'inbox'
	);
	$effect(() => {
		if (view === 'inbox' || view === 'library') lastGrid = view;
	});
	/**
	 * The album grid shown, or the one behind a setup screen: where its back
	 * button returns to, and what the sidebar's filters list.
	 */
	let browsing = $derived(view === 'inbox' || view === 'library' ? view : lastGrid);
	let setupBack = $derived({
		label: browsing === 'library' ? 'Back to Library' : 'Back to Inbox',
		run: () => setView(browsing)
	});
	/** Views slide in from the side of the tab they come after. */
	let direction = $state(1);
	async function setView(next: View) {
		drawerOpen = false;
		if (next === view) return;
		direction = VIEWS.indexOf(next) > VIEWS.indexOf(view) ? 1 : -1;
		query = '';
		const url = new URL(page.url.href);
		if (next === 'inbox') url.searchParams.delete('view');
		else url.searchParams.set('view', next);
		// Same page, so nothing reloads; keep focus on the tab and return to the top.
		await goto(url, { replace: true, reset: false });
		scrollTo({ top: 0 });
	}
	let source = $derived(browsing === 'library' ? library : albums);

	const collator = new Intl.Collator(undefined, { sensitivity: 'base', numeric: true });
	const cmp = (a: string, b: string) => collator.compare(a, b);
	/** Dates read newest first; everything else A to Z. */
	const NEWEST_FIRST = new Set([
		'added',
		'date',
		'release_date',
		'original_date',
		'encoding_time',
		'tagging_time'
	]);

	/** An album's value for a sort: built-in fields, else the daemon's sort values. */
	function sortValue(a: Album, key: Sort): string | number | null {
		switch (key) {
			case 'added':
				return a.added_at;
			case 'album_artist':
				return a.artist;
			case 'album':
				return a.title;
			case 'date':
				return a.year;
			case 'genre':
				return a.genre;
			default:
				return a.sort_values?.[key] ?? null;
		}
	}

	/** Albums without a value go last; ties fall back to artist, year, title. */
	function comparator(key: Sort) {
		const sign = NEWEST_FIRST.has(key) ? -1 : 1;
		return (a: Album, b: Album) => {
			const x = sortValue(a, key);
			const y = sortValue(b, key);
			const xMissing = x === null || x === '';
			const yMissing = y === null || y === '';
			if (xMissing !== yMissing) return xMissing ? 1 : -1;
			if (!xMissing) {
				const c =
					typeof x === 'number' && typeof y === 'number' ? x - y : cmp(String(x), String(y));
				if (c) return sign * c;
			}
			return cmp(a.artist, b.artist) || (a.year ?? 0) - (b.year ?? 0) || cmp(a.title, b.title);
		};
	}

	let byId = $derived(new Map([...albums, ...library].map((a) => [a.id, a])));
	let haystack = $derived(
		new Map(
			[...albums, ...library].map((a) => [
				a.id,
				fold(`${a.title} ${a.artist} ${a.genre ?? ''} ${a.year ?? ''}`)
			])
		)
	);
	// Each collection is sorted once per sort order, so switching back and
	// forth is a lookup; searching then filters the sorted list.
	const sortCache = new WeakMap<Album[], Map<Sort, Album[]>>();
	function sorted(list: Album[], by: Sort) {
		let orders = sortCache.get(list);
		if (!orders) sortCache.set(list, (orders = new Map()));
		let out = orders.get(by);
		if (!out) orders.set(by, (out = list.slice().sort(comparator(by))));
		return out;
	}
	/** Albums the sort and search leave, in order; the sidebar's tag filters narrow them. */
	let searched = $derived.by(() => {
		const list = sorted(source, activeSort);
		// Setup screens use the search field for their own lists.
		const terms = isSetup(view) ? [] : fold(query).split(/\s+/).filter(Boolean);
		return terms.length
			? list.filter((a) => terms.every((t) => haystack.get(a.id)!.includes(t)))
			: list;
	});
	/** Tag values picked in the sidebar, kept per collection as their tags differ. */
	let filters = $state<Record<'inbox' | 'library', Filters>>({ inbox: {}, library: {} });
	let filterKinds = $derived(appearance.filters.saved);
	let filtered = $derived(picked(filters[browsing], filterKinds));
	let visible = $derived(
		filtered ? searched.filter(matcher(filters[browsing], filterKinds)) : searched
	);
	/** Filtering by what albums need: their cards say what. */
	let attentionView = $derived(
		filterKinds.includes('attention') && !!filters[browsing].attention?.length
	);

	// Selecting albums: Inbox ones to import them one after another (see
	// ImportBatch), Library ones to edit their tags together (see TagSaves).
	let selecting = $state(false);
	/** The ids of the albums selected, in the grid browsed, those the search and filters hide included. */
	const selected = new SvelteSet<string>();
	/** The album a Shift-click selects from. */
	let anchor: string | null = null;
	/** An album grid is shown (not a setup screen). */
	let gridShown = $derived(view === 'inbox' || view === 'library');
	// Each grid's selection is its own: going to the other one ends it.
	$effect(() => {
		void browsing;
		untrack(stopSelecting);
	});
	// Albums that leave the grid (imported, hidden, gone in a rescan, moved by a save) leave the selection.
	$effect(() => {
		const here = new Set(source.map((a) => a.id));
		untrack(() => {
			for (const id of selected) if (!here.has(id)) selected.delete(id);
		});
	});
	let selectedHidden = $derived.by(() => {
		const shown = new Set(visible.map((a) => a.id));
		return [...selected].filter((id) => !shown.has(id)).length;
	});

	/** Select or deselect `album`; with Shift, select those between it and the last one picked. */
	function select(album: Album, e: MouseEvent | null) {
		selecting = true;
		if (e?.shiftKey && anchor && anchor !== album.id) {
			const ids = visible.map((a) => a.id);
			const [from, to] = [ids.indexOf(anchor), ids.indexOf(album.id)];
			if (from >= 0 && to >= 0) {
				for (const id of ids.slice(Math.min(from, to), Math.max(from, to) + 1)) selected.add(id);
				anchor = album.id;
				return;
			}
		}
		if (!selected.delete(album.id)) selected.add(album.id);
		anchor = album.id;
	}

	function stopSelecting() {
		selecting = false;
		selected.clear();
		anchor = null;
	}

	/** The album grid's width, for the Appearance screen's cover size preview. */
	let mainBox = $state<DOMRectReadOnly>();
	let gridWidth = $derived(Math.min(GRID_MAX_WIDTH, mainBox?.width ?? 0));
	/** The skeleton grid's cards match the real ones'. */
	let ghostWidth = $derived(gridLayout(gridWidth, appearance.savedCoverSize).minWidth);
	/** The top of the grid last browsed, for previewing cover sizes with real covers. */
	let previewAlbums = $derived.by(() => {
		const list = browsing === 'library' && library.length ? library : albums;
		return sorted(list, activeSort).slice(0, 12);
	});

	/** Card badge while filtering by Needs attention: what's missing, and on how many tracks; or which tracks. */
	function attentionFlag(a: Album) {
		const at = a.attention;
		const names = at?.missing.map((k) => setup.label(k)) ?? [];
		const text = [];
		const title = [];
		if (at) {
			// Attention checks every track on the album, hidden tracks included.
			const total = a.track_count + (a.hidden_tracks ?? 0);
			text.push(names.length === 1 ? names[0] : `${names.length} missing`);
			title.push(
				`Missing ${names.join(', ')} on ${at.tracks} of ${total} ${total === 1 ? 'track' : 'tracks'}`
			);
		}
		if (a.incomplete) {
			text.push('Incomplete');
			title.push(describeIncomplete(a.incomplete));
		}
		return text.length ? { text: text.join(' · '), title: title.join('. ') } : null;
	}

	let openId = $derived(page.state.album ?? null);
	let openAlbum = $derived(openId ? (byId.get(openId) ?? null) : null);

	/** The open album's tag editor's edits: none, some not sent yet, or some being saved. */
	let draft = $state<Draft>('none');
	/**
	 * The sheet stays on the open album as it last showed it, though the grids
	 * have moved on. When `changed`, the album changed elsewhere (edited,
	 * renamed, imported, gone) while its tags had unsaved edits here, and the
	 * sheet keeps them until the user reloads it. Otherwise the sheet is on its
	 * way to the album's new id. `next` is the album's id now, if known. After
	 * a save refused for that, the sheet shows the album as it is now, with
	 * the edits on top (`kept`; see TagEditor).
	 */
	let held = $state<{
		from: string;
		next: string | null;
		album: Album;
		detail: Detail | null;
		changed: boolean;
		kept: TagDraft | null;
	} | null>(null);
	let holding = $derived(held?.from === openId ? held : null);
	/** Counts the sheet's openings (and closings): a Reload belongs to one. */
	let openings = 0;
	$effect(() => {
		void openId;
		openings++;
	});
	// `detail` is the open sheet's: once it closes, or another album opens, it's
	// dropped, and the next opening reads the album again. Moving on to the
	// album's new id (a rename, Reload) keeps what was read for it.
	$effect(() => {
		const id = openId;
		untrack(() => {
			if (detail && detail.id !== id) detail = null;
			if (held && held.from !== id) held = null;
		});
	});
	let sheet = $state<ReturnType<typeof AlbumDetail>>();
	/** What the album sheet shows. */
	let sheetAlbum = $derived(holding?.album ?? openAlbum);
	let sheetDetail = $derived(
		holding ? holding.detail : detail?.id === sheetAlbum?.id ? detail : null
	);

	// Load the open album's tracks (again after signing back in, if that failed).
	$effect(() => {
		void openId;
		void session.generation;
		untrack(() => enqueue({ kind: 'open' }));
	});

	$effect(() => {
		document.documentElement.style.overflow =
			sheetAlbum || importing || batchShown || tagDialog || problems ? 'hidden' : '';
	});

	// Room the player takes at the bottom of the window, for bars that float above it.
	$effect(() => {
		document.documentElement.style.setProperty(
			'--dock',
			player.current ? 'calc(var(--player-h) + 12px)' : '0px'
		);
	});

	const reducedMotion = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

	/** Run a DOM update as a view transition morphing `from` into the cover `to` finds after it. */
	async function morph(
		from: HTMLElement | null,
		update: () => Promise<void>,
		to: () => HTMLElement | null
	) {
		if (!from || !document.startViewTransition || reducedMotion()) return update();
		from.style.viewTransitionName = 'album-cover';
		const vt = document.startViewTransition(async () => {
			from.style.viewTransitionName = '';
			await update();
		});
		follow(vt, to);
		await vt.updateCallbackDone.catch(() => {});
	}

	/**
	 * Keep the end of the cover's path on `landing` when the page or the sheet scrolls
	 * during the transition. Firefox fixes that end when the transition starts, so the
	 * cover flew to where its card had been and jumped when it finished. The spec (and
	 * Chrome) moves it with the element, so it's only moved here if, a frame after the
	 * first scroll that moves the cover, the browser hasn't moved it itself.
	 */
	function follow(vt: ViewTransition, landing: () => HTMLElement | null) {
		vt.ready
			.then(() => {
				const effect = document
					.getAnimations()
					.map((a) => a.effect)
					.find(
						(e): e is KeyframeEffect =>
							e instanceof KeyframeEffect &&
							e.pseudoElement === '::view-transition-group(album-cover)'
					);
				const end = () => effect?.getKeyframes().find((k) => k.offset === 1);
				const fixed = end()?.transform;
				const el = landing();
				if (!effect || typeof fixed !== 'string' || !el) return;
				const start = el.getBoundingClientRect();
				// Who moves the end: found out at the first scroll that moves the cover.
				let mover: 'unknown' | 'checking' | 'us' = 'unknown';
				const move = () => {
					const r = el.getBoundingClientRect();
					const frames = effect.getKeyframes();
					const last = frames.find((k) => k.offset === 1)!;
					last.transform = `translate(${r.left - start.left}px, ${r.top - start.top}px) ${fixed}`;
					effect.setKeyframes(frames);
				};
				const stop = () => removeEventListener('scroll', onscroll, { capture: true });
				const onscroll = () => {
					// The grid drops cards scrolled far out of view, and a detached card
					// measures 0×0 at 0,0: keep the last end it had.
					if (!el.isConnected) return;
					if (mover === 'us') return move();
					if (mover === 'checking') return;
					const r = el.getBoundingClientRect();
					if (r.left === start.left && r.top === start.top) return;
					mover = 'checking';
					// Two frames: the browser updates the end after this one's callbacks.
					requestAnimationFrame(() =>
						requestAnimationFrame(() => {
							if (end()?.transform !== fixed) return stop();
							mover = 'us';
							if (el.isConnected) move();
						})
					);
				};
				addEventListener('scroll', onscroll, { capture: true, passive: true });
				vt.finished.finally(stop);
			})
			.catch(() => {});
	}

	function gridCover(id: string): HTMLElement | null {
		const el = document.querySelector<HTMLElement>(`[data-album="${id}"] .cover`);
		if (!el) return null;
		const r = el.getBoundingClientRect();
		return r.bottom > 0 && r.top < innerHeight ? el : null;
	}

	async function open(album: Album, cover: HTMLElement | null = gridCover(album.id)) {
		if (openId === album.id) return;
		await morph(
			cover,
			async () => {
				// Behind the sheet the page is blurred with a filter, which would lay the
				// fixed drawer out against the page instead of the window.
				drawerOpen = false;
				// Shallow: a history entry with the album in page.state, no navigation.
				await goto(page.url.href, { state: { album: album.id }, shallow: true });
				await tick();
			},
			() => document.querySelector<HTMLElement>('.hero-cover')
		);
	}

	function back(): Promise<void> {
		return new Promise((resolve) => {
			const done = () => tick().then(() => resolve());
			const timer = setTimeout(done, 400);
			addEventListener('popstate', () => (clearTimeout(timer), done()), { once: true });
			history.back();
		});
	}

	async function close() {
		const id = openId;
		if (!id) return;
		const hero = document.querySelector<HTMLElement>('.hero-cover');
		// A cover scrolled out of the window (from the tag editor, say) would fly
		// in from off screen: then the album just fades in on the grid.
		const seen = hero?.getBoundingClientRect();
		const heroCover = seen && seen.bottom > 0 && seen.top < innerHeight ? hero : null;
		const target = gridCover(id);
		if (!target || !document.startViewTransition || reducedMotion()) return back();
		// The sheet names its cover itself (see AlbumDetail): unnamed for this
		// transition, it fades out with the sheet.
		const hidden = hero && !heroCover ? hero : null;
		if (hidden) hidden.style.viewTransitionName = 'none';
		const vt = document.startViewTransition(async () => {
			await back();
			// History can go back to another album, whose sheet stays: then its
			// cover (the same element) is the end, named again now that the
			// old one's snapshot is taken.
			if (sheetAlbum) {
				if (hidden) hidden.style.viewTransitionName = 'album-cover';
				return;
			}
			// Back at the grid, the cover lands on its card, and the sheet fading
			// out leaves its own cover to the moving snapshot (see AlbumDetail).
			// Now, not on the fade's outrostart, which Svelte sends a frame later.
			document.querySelector('.sheet-wrap')?.classList.add('closing');
			target.style.viewTransitionName = 'album-cover';
		});
		heroCover?.style.setProperty('view-transition-name', 'album-cover');
		follow(vt, () => (sheetAlbum ? document.querySelector<HTMLElement>('.hero-cover') : target));
		vt.finished.finally(() => {
			target.style.viewTransitionName = '';
			if (hidden) hidden.style.viewTransitionName = 'album-cover';
		});
	}

	async function playAlbum(album: Album) {
		try {
			const d = detail?.id === album.id ? detail : await api.album(album.id);
			const visibleTracks = d.tracks.filter((t) => !t.hidden);
			player.playAlbum(album, visibleTracks.length ? visibleTracks : d.tracks, 0);
		} catch {
			toast('Could not load album', 'error');
		}
	}

	function onsaved(result: TagWriteResult, id: string) {
		const from = openId;
		// Saved over whatever changed elsewhere: the sheet shows the album as
		// saved at once, so edits begun after Save stay. What came meanwhile is
		// checked after it (see enqueue).
		saves++;
		customTagVersion++;
		// Answered once the sheet that saved has closed (or shows another album):
		// only the grids show it.
		if (sheetDetail?.id !== id) return loadAlbums();
		// One object for the answer wherever the sheet shows it: the editor is
		// keyed on it, and starting over would lose edits made since.
		if (result.album) detail = result.album;
		const saved = result.album ? detail : null;
		// If the album has left the grids meanwhile (renamed elsewhere, say), the
		// sheet stays on it, quietly, until the notice saying where it went.
		held =
			holding && !openAlbum && sheetAlbum
				? { ...holding, album: sheetAlbum, detail: saved, changed: false, kept: null }
				: null;
		const grids = loadAlbums();
		if (!from || result.album_id === from) return grids;
		// A new title: the sheet stays while the grids catch up with the new id.
		if (sheetAlbum)
			held = {
				from,
				next: result.album_id,
				album: sheetAlbum,
				detail: saved,
				changed: false,
				kept: null
			};
		enqueue({ kind: 'moved', from, to: result.album_id }, true);
		return grids;
	}

	let lastAlbums = 0;
	async function fetchAlbums() {
		try {
			const [inbox, managed] = await Promise.all([api.albums('inbox'), api.albums('library')]);
			// The open album has left the grids (renamed, imported or removed
			// elsewhere) while its tags have unsaved edits, or while a notice
			// saying where it went waits its turn: the sheet stays on it.
			const gone = (id: string) =>
				!inbox.some((a) => a.id === id) && !managed.some((a) => a.id === id);
			const moving = !!openId && renamedLater(openId);
			// During a save, or when moving, it stays without a word.
			if (
				openId &&
				(draft !== 'none' || moving) &&
				!holding &&
				!leavingHere.has(openId) &&
				gone(openId)
			)
				hold(null, draft === 'draft');
			[albums, library] = [inbox, managed];
			lastAlbums = Date.now();
			// Finished uploads' albums may be among them.
			void uploads.albumsLoaded(inbox);
		} catch {
			toast('Could not reach coversyncd', 'error');
		}
		loaded = true;
	}
	let albumsLoading: Promise<void> | null = null;
	let albumsNext: Promise<void> | null = null;
	/**
	 * Reload both grids. Asked again while a reload runs, which may have been
	 * answered before the change, one more follows it (just one, however often
	 * it's asked), so the albums shown last are always the newest.
	 */
	function loadAlbums(): Promise<void> {
		if (!albumsLoading)
			return (albumsLoading = fetchAlbums().finally(() => (albumsLoading = null)));
		return (albumsNext ??= albumsLoading.then(() => {
			albumsNext = null;
			return loadAlbums();
		}));
	}

	// New rules or folder structure change which albums need attention.
	$effect(() => {
		if (setup.version + inboxSetup.version > 0) untrack(() => loadAlbums());
	});

	/** Bumped whenever the visible Inbox changes (a scan finished, files were unhidden). */
	let dataGeneration = $state(0);

	async function inboxChanged() {
		await loadAlbums();
		dataGeneration++;
	}
	/**
	 * A scan ended: show what it found. One that stopped short may still have
	 * indexed some files, but uploads done before it haven't all been scanned.
	 */
	function scanEnded(scan: Status['scan']) {
		if (scan.phase === 'failed') toast('Scan failed. Check coversyncd logs for details.', 'error');
		// Uploads finished before it have their albums in the Inbox now, if any.
		else uploads.scanFinished();
		dataGeneration++;
		// The Inbox folder may have come or gone; the empty Inbox's message says which.
		inboxSetup.refresh();
		// The Library may have changed, and with it what devices have left to sync.
		devices.readSyncAll();
		return loadAlbums();
	}

	/** While a scan runs, the grids reload about this often, so albums appear as it reads them. */
	const SCAN_RELOAD_MS = 4000;
	/**
	 * The daemon's change notices are arriving, so polling is only a safety
	 * net. Without them, scans are polled for as before.
	 */
	let live = false;
	const SAFETY_POLL_MS = 60_000;
	/** Counts pushed scan ends, so a poll answered after one doesn't end the scan again. */
	let scanFinishes = 0;
	/** The scan's progress as last pushed, which a poll answered before it mustn't undo. */
	let pushedScan: Status['scan'] | null = null;
	let pollTimer: ReturnType<typeof setTimeout>;
	async function poll() {
		clearTimeout(pollTimer);
		// Signed out: signing back in polls again.
		if (session.state === 'out') return;
		try {
			const wasRunning = status?.scan.running ?? false;
			const finishes = scanFinishes;
			const pushed = pushedScan;
			const fresh = await api.status();
			status = pushedScan && pushedScan !== pushed ? { ...fresh, scan: pushedScan } : fresh;
			// A scan_finished that came meanwhile has seen to the end itself.
			if (wasRunning && !status.scan.running && finishes === scanFinishes)
				await scanEnded(status.scan);
			else if (status.scan.running && Date.now() - lastAlbums > SCAN_RELOAD_MS) await loadAlbums();
		} catch {}
		// Only one poll waits at a time, even when two ran at once.
		clearTimeout(pollTimer);
		pollTimer = setTimeout(poll, live ? SAFETY_POLL_MS : status?.scan.running ? 1500 : 10000);
	}

	/** How long the first reads wait for the stream to open. */
	const OPEN_WAIT_MS = 1500;
	let readsStarted = false;
	let startReads = () => {};

	/**
	 * The stream first opened. The first reads start only now, so a change
	 * made before them is in them, and one made after comes as a notice. If
	 * they couldn't wait for it (see `OPEN_WAIT_MS`), they may have missed some.
	 */
	function onfirst() {
		if (readsStarted) resync();
		else startReads();
	}

	function onlive(up: boolean) {
		if (up === live) return;
		live = up;
		// Down: poll again straight away. Up: the safety poll takes over after a resync.
		if (!up) poll();
		else {
			// The server answers: the app can be found now, if it couldn't before.
			findApp();
			uploads.reconnected();
		}
	}

	/**
	 * In the desktop app, which notifies of what finishes while its window is
	 * in the background, the page hears of it while hidden too.
	 */
	async function findApp() {
		await desktopApp.detect();
		if (desktopApp.has('notify')) listening?.stayOpen();
	}

	/** An album as a notification names it. */
	const named = (id: string) => {
		const album = albums.find((a) => a.id === id);
		return album ? `${album.artist} · ${album.title}` : '';
	};

	/** The open album's id as of the latest notice (a held sheet's album may have a new one). */
	const openNow = () => holding?.next ?? openId;

	/** An album: `null` if it's gone (404), `undefined` if that couldn't be told. */
	const fetchAlbum = (id: string) =>
		api.album(id).catch((e) => (e instanceof ApiError && e.status === 404 ? null : undefined));

	/** Once the grid reloads asked for so far are done. */
	const gridsSettled = (): Promise<void> => albumsNext ?? albumsLoading ?? Promise.resolve();

	/**
	 * Keep the sheet on the open album as it shows it now, with its unsaved
	 * edits, and say it changed elsewhere (unless not `changed`, yet). `next` is
	 * the album's id now, if known.
	 */
	function hold(next: string | null, changed = true) {
		if (!openId || !sheetAlbum) return;
		held = {
			from: openId,
			next: next ?? holding?.next ?? null,
			album: sheetAlbum,
			detail: sheetDetail,
			changed,
			kept: holding?.kept ?? null
		};
	}

	/**
	 * What can change the open album's sheet once it's open: an album opened,
	 * a notice, a resync, this page's save giving it a new title, and Reload.
	 * They run one at a time, in order, each going by the sheet as it is when
	 * its turn comes, so none lands over another. While this page saves, they
	 * wait (but for opening an album) until it's answered.
	 */
	type Job =
		| { kind: 'open' }
		| { kind: 'notice'; id: string; previous: string | null; version?: string | null }
		| { kind: 'resync' }
		| { kind: 'moved'; from: string; to: string }
		| {
				kind: 'reload';
				sheet: string;
				opening: number;
				keepDraft: boolean;
				/** For a retry: the album the editor that asked showed. */
				from?: Detail;
		  }
		| {
				kind: 'refused';
				saved: string;
				current: Detail | null;
				kept: () => TagDraft | null;
		  };
	let jobs: Job[] = [];
	let running = false;
	let wake: (() => void) | null = null;
	/** Bumped by each save that worked, whose answer is shown at once (see onsaved). */
	let saves = 0;

	function enqueue(job: Job, first = false) {
		// A later resync, reload or open makes one still waiting moot.
		if (job.kind === 'resync' || job.kind === 'reload' || job.kind === 'open')
			jobs = jobs.filter((j) => j.kind !== job.kind);
		if (first) jobs.unshift(job);
		else jobs.push(job);
		if (running) wake?.();
		else void run();
	}

	async function run() {
		running = true;
		try {
			while (jobs.length) {
				// A save's own answers (moved, refused) go on while it's answered.
				const job =
					draft === 'saving'
						? jobs.find((j) => j.kind === 'open' || j.kind === 'moved' || j.kind === 'refused')
						: jobs[0];
				if (!job) {
					await new Promise<void>((resolve) => (wake = resolve));
					wake = null;
					continue;
				}
				jobs = jobs.filter((j) => j !== job);
				// An answer that may be from before a save made meanwhile is asked again.
				if (!(await perform(job))) jobs.unshift(job);
				// The sheet, and its editor, settle before the next.
				await tick();
			}
		} finally {
			running = false;
		}
	}

	/** A notice still waiting renames album `id`. */
	const renamedLater = (id: string) =>
		jobs.some((j) => j.kind === 'notice' && j.previous === id && j.id !== id);

	/** Returns false if the job is to run again. */
	async function perform(job: Job): Promise<boolean> {
		try {
			const now = openNow();
			switch (job.kind) {
				case 'open':
					await loadOpen();
					return true;
				case 'notice':
					if (now === null || (now !== job.id && now !== job.previous)) return true;
					// A later notice says where the album went: that one shows it, and
					// now matches the sheet as this one would have.
					if (renamedLater(job.id)) {
						if (job.id !== now)
							jobs = jobs.map((j) =>
								j.kind === 'notice' && j.previous === job.id ? { ...j, previous: now } : j
							);
						return true;
					}
					// The sheet shows that version already (a save of this page's,
					// answered or refused): nothing to show.
					if (job.version && sheetDetail?.version === job.version) return true;
					// Held: Reload shows it as it is; a new id is noted for that.
					if (holding?.changed) {
						if (job.id !== now) hold(job.id);
						return true;
					}
					return await check(job.id);
				case 'resync':
					if (now === null || holding?.changed || renamedLater(now)) return true;
					return await check(now, true);
				case 'moved':
					// The sheet moves once the grids have the new id.
					if (openId !== job.from) return true;
					await gridsSettled();
					// Renamed again elsewhere: the notice saying so takes the sheet there.
					if (openId === job.from && !renamedLater(job.to))
						await goto(page.url.href, { state: { album: job.to }, shallow: true, replace: true });
					return true;
				case 'reload':
					await reload(job.sheet, job.opening, job.keepDraft, job.from);
					return true;
				case 'refused':
					refused(job);
					return true;
			}
		} catch (e) {
			console.error(e);
			return true;
		}
	}

	/** An album was opened: load its tracks. */
	async function loadOpen() {
		const id = openId;
		if (!id || detail?.id === id) return;
		const d = await fetchAlbum(id);
		if (openId !== id) return;
		if (d) detail = d;
		else toast('Could not load album', 'error');
	}

	/**
	 * The open album changed, and is now `to` (a new id or not). Fetch it, then
	 * go by the sheet as it is once that's answered: with no unsaved edits,
	 * show it, under the new id once the grids have it; with some, keep them
	 * and say it changed, if it did. An answer that couldn't be had changes
	 * nothing. Returns false if a save of this page's was answered meanwhile,
	 * as the album may have been read before it. `settle`: a resync, with no
	 * notice to come; otherwise a new id already gone has been renamed again,
	 * and the notice saying so moves the sheet on.
	 */
	async function check(to: string, settle = false): Promise<boolean> {
		const from = openId;
		if (!from || !sheetAlbum) return true;
		// A new id is a change: with edits, say so at once.
		if (to !== from && draft === 'draft') {
			hold(to);
			return true;
		}
		// Without, the sheet stays as it is while it moves.
		if (to !== from)
			held = {
				from,
				next: to,
				album: sheetAlbum,
				detail: sheetDetail,
				changed: false,
				kept: null
			};
		const before = saves;
		const [fresh] = await Promise.all([fetchAlbum(to), to !== from ? gridsSettled() : null]);
		if (openId !== from) return true;
		if (saves !== before) return false;
		// A notice waiting renames it again: that one shows it.
		if (renamedLater(to)) return true;
		// Not known (the daemon away, signed out): a later resync asks again.
		if (fresh === undefined) return true;
		// Unchanged (this page's own save, come back): the editor and its edits
		// are left be. Its version says, as a save's does (see refused).
		if (fresh && to === from && fresh.version === sheetDetail?.version) return true;
		if (draft !== 'none') {
			// A save begun meanwhile says so if it fails (see ondraft).
			hold(fresh ? to : null, draft === 'draft');
			return true;
		}
		if (!fresh) {
			if (settle || to === from) hold(null);
			return true;
		}
		if (to === from) held = null;
		detail = fresh;
		if (openId !== to)
			await goto(page.url.href, { state: { album: to }, shallow: true, replace: true });
		return true;
	}

	/**
	 * Show the album of the sheet opened as `sheet` as it is now: Reload drops
	 * its edits; the tag editor's Try again (`keepDraft`) keeps the kept ones,
	 * if the editor that asked (showing the album `from`) is still the one shown.
	 */
	async function reload(sheet: string, opening: number, keepDraft: boolean, from?: Detail) {
		const h = holding;
		const before = saves;
		// A retry from an editor since replaced (a second Try again, queued
		// behind the first) would put the kept edits back over new ones.
		if (keepDraft && from !== undefined && (h ? h.detail : detail) !== from) return;
		// The sheet it was asked on, still held (or, for the editor's Try
		// again, open), or it's moot: closed (or reopened) since, or saved over.
		const current = () => openId === sheet && openings === opening && holding === h;
		if ((!h && !keepDraft) || !current()) return;
		const to = h?.next ?? sheet;
		const [fresh] = await Promise.all([fetchAlbum(to), loadAlbums()]);
		if (!current() || saves !== before) return;
		if (fresh === undefined) {
			toast("Couldn't reload the album. Try again in a moment.", 'error');
			return;
		}
		if (fresh === null && keepDraft) {
			// The editor's Try again: its edits stay, with the sheet, for when
			// the album's new id comes (or to be closed).
			toast("Couldn't find this album. It may have been renamed or removed.", 'error');
			return;
		}
		if (fresh === null) {
			// Its new id isn't known when the notice was missed (a hidden tab, the stream down).
			toast('This album was renamed, imported, or removed.', 'info');
			held = null;
			return close();
		}
		// A new copy of the album: the editor starts over, without the edits,
		// or with the kept ones on top.
		detail = fresh;
		const kept = keepDraft ? (h?.kept ?? null) : null;
		// Still reviewing the kept edits: the notice stays (tracks they lost, Reload).
		if (kept) held = { from: to, next: null, album: fresh, detail, changed: true, kept };
		else
			held =
				to === sheet || !h
					? null
					: { from: sheet, next: to, album: h.album, detail, changed: false, kept: null };
		if (openId !== to)
			await goto(page.url.href, { state: { album: to }, shallow: true, replace: true });
	}

	function ondraft(next: Draft) {
		const was = draft;
		draft = next;
		if (was !== 'saving' || next === 'saving') return;
		// The save failed, and the album moved meanwhile (the sheet stayed for it): say so now.
		if (next === 'draft' && holding && !holding.changed) hold(holding.next);
		// What came during the save goes on, after its answer.
		wake?.();
	}

	/**
	 * A save was refused because the album had changed elsewhere since the
	 * sheet's copy: `current` is the album as it is now (null: gone), `kept`
	 * reads the edits from the editor that saved (null once it has closed), and
	 * `id` is the album's id the save was sent for. It goes through the queue,
	 * ahead of what came meanwhile, so no notice lands over it.
	 */
	function onrefused(current: Detail | null, kept: () => TagDraft | null, id: string) {
		// The sheet has moved on (closed, or another album): only the toast says so.
		if (sheetDetail?.id !== id) return;
		enqueue({ kind: 'refused', saved: id, current, kept }, true);
	}

	/**
	 * Hold the sheet on the album as it is now, with the edits of the editor
	 * that saved on top, as they are now, and the fields changed since marked
	 * (see TagEditor). That editor closed (the sheet with it, or left for the
	 * Tracks view), it's moot. Notices about versions the sheet shows from now
	 * on change nothing. Gone, the sheet stays as it is, held.
	 */
	function refused(job: Extract<Job, { kind: 'refused' }>) {
		if (!openId || sheetDetail?.id !== job.saved) return;
		const kept = job.kept();
		if (!kept) return;
		if (!job.current) return hold(null);
		held = {
			from: openId,
			next: job.current.id === openId ? null : job.current.id,
			album: job.current,
			detail: job.current,
			changed: true,
			kept
		};
		void loadAlbums();
	}

	/** The tag editor's edits were dropped: those kept from a refused save go too. */
	function ondiscard() {
		if (holding?.kept) held = { ...holding, kept: null };
	}

	/**
	 * Show the open sheet's album as it is now: dropping the held sheet's
	 * unsaved edits (Reload), or keeping them (`keepDraft`: the tag editor's
	 * Try again after the album changed while its tags were read).
	 */
	function reloadHeld(keepDraft = false, from?: Detail) {
		if (openId) enqueue({ kind: 'reload', sheet: openId, opening: openings, keepDraft, from });
	}

	/** An album was edited, here or elsewhere: show it as it is now. */
	function albumChanged({ id, previous_id, collection, version }: Notices['album_changed']) {
		// The Inbox's tag coverage, which Library setup shows, may have changed;
		// a Library album's files are what devices sync.
		if (collection === 'inbox') dataGeneration++;
		else devices.readSyncAll();
		loadAlbums();
		enqueue({ kind: 'notice', id, previous: previous_id, version });
	}

	/** Reload everything: notices were missed, or the stream has just come back. */
	function resync() {
		poll();
		appearance.refresh();
		syncSetup.refresh();
		devices.load();
		setup.refresh();
		inboxSetup.refresh();
		dataGeneration++;
		loadAlbums();
		enqueue({ kind: 'resync' });
	}

	/** What each change notice reloads. */
	const notices: NoticeHandlers = {
		scan(scan) {
			pushedScan = scan;
			// Until the first poll answers, it's kept for that (see poll).
			if (status) status = { ...status, scan };
			// Albums appear in the grids as the scan reads their tags.
			if (!albumsLoading && Date.now() - lastAlbums > SCAN_RELOAD_MS) loadAlbums();
		},
		scan_finished(scan) {
			pushedScan = scan;
			scanFinishes++;
			if (status) status = { ...status, scan };
			scanEnded(scan);
			if (scan.phase === 'failed') return;
			// The scan's count is of the Inbox's albums.
			const found = `${count(scan.albums)} ${scan.albums === 1 ? 'album' : 'albums'} in the Inbox`;
			const unread = scan.errors
				? `, ${count(scan.errors)} ${scan.errors === 1 ? 'file or folder' : 'files or folders'} couldn’t be read`
				: '';
			notify('Scan finished', found + unread, 'scan');
		},
		imported({ album_id, inbox_id }) {
			if (desktopApp.has('notify')) {
				// As the Library has it: the import may have changed its tags. Failing that, by
				// its Inbox entry, if the grid still has it.
				const before = named(inbox_id);
				api
					.album(album_id)
					.then(
						(album) => `${album.artist} · ${album.title}`,
						() => before
					)
					.then((name) => notify('Imported to the Library', name, `import-${album_id}`));
			}
			// Copies hide the Inbox files, which Inbox setup counts.
			inboxSetup.refresh();
			inboxChanged();
			// Devices have the album to sync now.
			devices.readSyncAll();
			// The Inbox album open moves to the Library (an import made here
			// closes its sheet itself); a Library album open may have more tracks.
			enqueue({
				kind: 'notice',
				id: album_id,
				previous: leavingHere.has(inbox_id) ? null : inbox_id
			});
		},
		unimported({ album_id, inbox_id }) {
			inboxSetup.refresh();
			inboxChanged();
			devices.readSyncAll();
			// The Library album open moves to the Inbox (an undo made here closes its sheet itself).
			enqueue({
				kind: 'notice',
				id: inbox_id,
				previous: leavingHere.has(album_id) ? null : album_id
			});
		},
		album_changed: albumChanged,
		device_sync({ device }) {
			devices.readSync(device);
		},
		deleted({ album_ids }) {
			inboxChanged();
			// Devices have Library albums to remove.
			devices.readSyncAll();
			// An album deleted elsewhere that's open says so (one deleted here closes its sheet itself).
			for (const id of album_ids)
				if (!leavingHere.has(id)) enqueue({ kind: 'notice', id, previous: null });
		},
		lookup_finished({ album_id, state }) {
			notify(
				state === 'done' ? 'Suggestions ready' : 'Suggestion lookup failed',
				named(album_id),
				`lookup-${album_id}`
			);
		},
		setup_saved({ setup: saved }) {
			// Each can change which albums need attention, or what sorts and filters show.
			if (saved === 'library') {
				setup.refresh();
				// Hide-tracks changes affect which tracks an open Library sheet shows.
				if (openId && sheetAlbum?.collection === 'library' && draft === 'none') {
					enqueue({ kind: 'open' });
				}
			} else if (saved === 'inbox') {
				// Hidden files may be back in the Inbox.
				inboxSetup.refresh();
				dataGeneration++;
			} else if (saved === 'appearance') appearance.refresh();
			else {
				// Sync setup also shows each device's sync settings.
				devices.load();
				return syncSetup.refresh();
			}
			loadAlbums();
		},
		resync
	};

	// Right-click menu on album cards.
	let menu = $state<{ album: Album; x: number; y: number } | null>(null);
	let menuItems = $derived.by((): MenuEntry[] => {
		const a = menu?.album;
		if (!a) return [];
		const items: MenuEntry[] = [
			{ label: 'Open', icon: PanelTopOpen, run: () => open(a) },
			{ label: 'Play', icon: Play, run: () => playAlbum(a) }
		];
		const chosen = selected.has(a.id);
		items.push({
			label: chosen ? 'Deselect' : 'Select',
			icon: chosen ? Square : SquareCheck,
			run: () => select(a, null)
		});
		if (a.collection === 'library') {
			if (chosen && selected.size > 1)
				items.push('separator', {
					label: `Edit tags (${selected.size} selected)…`,
					icon: Tags,
					primary: true,
					run: editSelected
				});
		}
		if (a.collection === 'inbox') {
			items.push(
				'separator',
				chosen && selected.size > 1
					? {
							label: `Import ${selected.size} selected`,
							icon: FolderInput,
							primary: true,
							run: importSelected
						}
					: {
							label: 'Import to Library',
							icon: FolderInput,
							primary: true,
							run: () => startImport(a)
						}
			);
		}
		// No asking: Inbox setup's trash folder, if set, is the way back.
		items.push(
			'separator',
			chosen && selected.size > 1
				? { label: `Delete ${selected.size} selected`, icon: Trash2, run: () => deleteSelected(a) }
				: { label: 'Delete', icon: Trash2, run: () => deleteAlbums([a]) }
		);
		return items;
	});

	// Import: check the album against the library rules and open the import
	// dialog with the gaps marked; after the tag editor, only when something
	// is missing or there's a collection to pick (see startImport).
	/** The import editor: the plan plus any edits made before it opened. */
	let importing = $state<{ album: Album; plan: ImportPlan; edits: ImportEdits } | null>(null);

	/** Point toasts about setup problems at the screen that fixes them. */
	function fixAction(problem: string): ToastAction | undefined {
		if (/library folder|folder structure/i.test(problem))
			return { label: 'Library setup', run: () => setView('library-setup') };
		if (/Inbox folder|Move/i.test(problem))
			return { label: 'Inbox setup', run: () => setView('inbox-setup') };
	}

	/**
	 * Without MusicBrainz's suggestions an import starts in the album's tag
	 * editor, whose Import comes back here with its `edits`. One that didn't
	 * start there always opens the import dialog, so the album is looked
	 * over first even if this page's copy of the setting is out of date.
	 */
	async function startImport(album: Album, edits?: ImportEdits) {
		// Taken as off until Inbox setup has loaded: the editor's Import
		// still brings suggestions, if they're on, in the dialog.
		if (!edits && !inboxSetup.saved.suggestions) {
			await open(album);
			sheet?.edit();
			return;
		}
		const checking = toast(`Checking “${album.title}”…`, 'progress', 0);
		let plan: ImportPlan;
		try {
			plan = await api.importPlan(album.id, edits ?? {});
		} catch (e) {
			toast(e instanceof ApiError ? e.message : 'Could not check the album', 'error', 6000);
			return;
		} finally {
			dismiss(checking);
		}
		// The editor needs the tag catalog (labels, album-wide kinds) up front.
		await setup.load();
		const asks = plan.failing.length || plan.disagree.length || plan.art.missing || plan.suggest;
		// A collection to pick: Library setup's, or one the files are in already.
		const collection =
			setup.saved.collections.length || plan.tracks.some((t) => t.values.collection);
		if (!edits || asks || collection) {
			importing = { album, plan, edits: edits ?? {} };
		} else if (plan.problems.length) {
			toast(plan.problems.join(' '), 'error', 8000, fixAction(plan.problems[0]));
		} else {
			await runImport(album, edits, plan.autofilled);
		}
	}

	/**
	 * The albums this page is moving between the Inbox and the Library (importing,
	 * or undoing an import), whose sheets it closes itself.
	 */
	const leavingHere = new Set<string>();
	/** Import requests on their way: leaving the page could stop those not sent yet. */
	let importRequests = 0;
	/** Returns an error message, or null when the album was imported. */
	/** `autofilled`: kinds autofill sets, mentioned in the success toast. */
	async function runImport(
		album: Album,
		edits: ImportEdits,
		autofilled: string[] = [],
		art?: string,
		suggested = 0,
		musicbrainzArt?: string
	): Promise<string | null> {
		const working = toast(`Importing “${album.title}”…`, 'progress', 0);
		leavingHere.add(album.id);
		try {
			importRequests++;
			const r = await api
				.importAlbum(album.id, edits, art, musicbrainzArt)
				.finally(() => importRequests--);
			importing = null;
			// The album leaves the Inbox; close its sheet first so history stays tidy.
			if (openId === album.id) await close();
			await loadAlbums();
			dataGeneration++;
			customTagVersion++;
			const how = r.mode === 'copy' ? 'copied' : 'moved';
			const filled = autofilled.length
				? ` · autofilled ${autofilled.map((k) => setup.label(k)).join(', ')}`
				: '';
			const placed = r.art ? ` · ${r.art}` : '';
			const taken = [
				suggested && `${suggested} ${suggested === 1 ? 'tag' : 'tags'}`,
				musicbrainzArt && 'cover art'
			].filter(Boolean);
			const fromMb = taken.length ? ` · ${taken.join(' and ')} from MusicBrainz` : '';
			toast(
				`Imported “${album.title}”: ${r.files} ${r.files === 1 ? 'file' : 'files'} ${how}${filled}${fromMb}${placed}`,
				'success',
				7000,
				{ label: 'Show', run: () => showInLibrary(r.album_id) }
			);
			tellNotMoved(album, r);
			return null;
		} catch (e) {
			const message = e instanceof ApiError ? e.message : 'Import failed';
			if (!importing) toast(message, 'error', 8000, fixAction(message));
			return message;
		} finally {
			leavingHere.delete(album.id);
			dismiss(working);
		}
	}

	/** An import that was to move an album's files may have had to keep the originals. */
	function tellNotMoved(album: Album, r: ImportResult) {
		if (!r.not_moved) return;
		toast(
			`“${album.title}” was copied, not moved. ${r.not_moved} The originals are still where they were, hidden from the Inbox.`,
			'error',
			0
		);
	}

	// Several Inbox albums imported one after another: each one's import
	// dialog in turn, each import running in the background while the next
	// album is looked at.
	let batch = $state<ImportBatch | null>(null);
	/** Bumped by every move between the batch's albums, and by Stop: a move still on its way gives way to it. */
	let visit = 0;
	/** The batch, or its summary, is up: the page under it waits (its bar is outside it). */
	let batchShown = $derived(!!batch && (batch.ended ? !batch.dismissed : true));

	/** Import the albums selected, in the Inbox's order. */
	async function importSelected() {
		// The selection as it is once setup is read (picks can change meanwhile),
		// kept until the batch is under way.
		await Promise.all([setup.load(), inboxSetup.load()]);
		if (!selecting) return;
		const list = sorted(albums, activeSort).filter((a) => selected.has(a.id));
		if (list.length && (await startBatch(list))) stopSelecting();
	}

	/** Returns whether the batch started. */
	async function startBatch(list: Album[]): Promise<boolean> {
		// Setup was read first (see importSelected): the catalog for the
		// labels and fields, and whether Smart suggestions are on.
		if (batch && !batch.ended) return false;
		if (!setup.loaded || !inboxSetup.loaded) {
			toast("Couldn't load Library or Inbox setup. Nothing was imported.", 'error', 6000);
			return false;
		}
		batch?.close();
		const b = new ImportBatch(list, inboxSetup.saved.suggestions);
		batch = b;
		void b.loadPlans();
		void showBatchItem(0);
		return true;
	}

	// Leaving the page while a batch's imports, or tag saves, are on their way
	// can stop those the browser hasn't sent yet: ask first.
	onMount(() => {
		const leaving = (e: BeforeUnloadEvent) => {
			// Any batch's: a summary closed early leaves its imports going.
			if (importRequests || tagSaves.running) e.preventDefault();
		};
		addEventListener('beforeunload', leaving);
		return () => removeEventListener('beforeunload', leaving);
	});

	/** The strip, or Alt+←/→: another album of the batch. */
	function jumpBatch(index: number) {
		const b = batch;
		if (!b || b.ended || index < 0 || index >= b.items.length || index === b.index) return;
		void showBatchItem(index);
	}

	/** Go to the batch's album at `index`: its dialog, once its plan is in. */
	async function showBatchItem(index: number): Promise<void> {
		const b = batch;
		if (!b || b.ended) return;
		const mine = ++visit;
		b.index = index;
		const item = b.current;
		// Imported, or on its way: its dialog says where to.
		if (!item.open) return;
		if (!item.plan && !(await b.firstPlan(item))) {
			if (mine !== visit || b !== batch || b.ended) return;
			// Its dialog can't open: it's listed as failed, with why, and Retry.
			item.status = 'failed';
			return advanceBatch();
		}
		if (mine !== visit || b !== batch || b.ended) return;
		// Its plan failed before and came back since: it's an album like any other now.
		if (!item.opened) {
			item.error = null;
			if (item.status === 'failed') item.status = 'waiting';
		}
		item.opened = true;
		void b.prefetch();
	}

	/** Import the batch's `item` in the background, and go on to the next album. */
	function batchImport(
		b: ImportBatch,
		item: BatchItem,
		edits: ImportEdits,
		art?: string,
		musicbrainzArt?: string
	): Promise<string | null> {
		if (!item.open || b.ended) return Promise.resolve(null);
		const id = item.album.id;
		leavingHere.add(id);
		importRequests++;
		void b.import(item, edits, art, musicbrainzArt).then(async (r) => {
			importRequests--;
			if (r) tellNotMoved(item.album, r);
			leavingHere.delete(id);
			await loadAlbums();
			dataGeneration++;
			customTagVersion++;
			batchProgress(b);
		});
		batchProgress(b);
		void advanceBatch();
		return Promise.resolve(null);
	}

	async function advanceBatch(): Promise<void> {
		const b = batch;
		if (!b || b.ended) return;
		const next = b.nextWaiting();
		if (next !== null) return showBatchItem(next);
		++visit;
		b.ended = true;
	}

	function skipBatchItem() {
		batch?.skip();
		void advanceBatch();
	}

	function stopBatch() {
		const b = batch;
		if (!b || b.ended) return;
		const left = b.waiting;
		const albumsLeft = left === 1 ? "1 album hasn't" : `${left} albums haven't`;
		if (
			left &&
			!confirm(`Stop importing? ${albumsLeft} been imported. Imports already started will finish.`)
		)
			return;
		++visit;
		b.ended = true;
		// The albums left, those still in the Inbox, stay selected to pick the batch up again.
		const inbox = new Set(albums.map((a) => a.id));
		const remaining = b.items.filter(
			(i) => (i.status === 'waiting' || i.status === 'failed') && inbox.has(i.album.id)
		);
		if (remaining.length) {
			selected.clear();
			for (const i of remaining) selected.add(i.album.id);
			selecting = true;
		}
	}

	/** Back to a failed album: its dialog as it was, still saying why it failed. */
	function retryBatchItem(item: BatchItem) {
		const b = batch;
		if (!b) return;
		item.status = 'waiting';
		b.ended = false;
		// Stop's selection of the albums left: the batch has them again.
		stopSelecting();
		// Plans fetched ahead stopped with the batch.
		void b.loadPlans();
		void showBatchItem(b.items.indexOf(item));
	}

	/** Done with the summary: the batch goes once its imports have. */
	function closeSummary() {
		const b = batch;
		if (!b) return;
		if (b.count('importing')) b.dismissed = true;
		else {
			b.close();
			batch = null;
		}
	}

	/**
	 * One toast for a batch's imports while they run; when they're done and
	 * its summary was closed, one saying how they went.
	 */
	function batchProgress(b: ImportBatch) {
		const running = b.count('importing');
		const finished = b.count('imported') + b.count('failed');
		if (running) {
			const text = `Importing ${finished + 1} of ${finished + running}…`;
			if (b.toast === null) b.toast = toast(text, 'progress', 0);
			else update(b.toast, text);
			return;
		}
		if (b.toast !== null) dismiss(b.toast);
		b.toast = null;
		if (!b.ended || !b.dismissed || b.announced) return;
		b.announced = true;
		const imported = b.count('imported');
		const failed = b.count('failed');
		toast(
			`Imported ${imported} ${imported === 1 ? 'album' : 'albums'}${failed ? ` · ${failed} failed` : ''}`,
			failed ? 'error' : 'success',
			7000,
			{ label: 'Show', run: () => setView('library') }
		);
		b.close();
		if (batch === b) batch = null;
	}

	// Several Library albums' tags edited together (Edit tags…, Collection ▾):
	// saved one album after another, in the background.
	const tagSaves = new TagSaves({ progress: savesProgress, finished: savesFinished });
	/** The progress toast of the saves running. */
	let savesToast: number | null = null;
	/** The Edit tags dialog, for these albums. */
	let tagDialog = $state<{ albums: Album[] } | null>(null);
	/** The albums of the last run that weren't saved as asked, listed. */
	let problems = $state<SaveItem[] | null>(null);
	/** A dialog over the grid: the import batch, or Edit tags of several albums, or its problems. */
	let overlay = $derived(batchShown || !!tagDialog || !!problems);
	// Signing out asks first while saves are left.
	$effect(() => {
		drafts.saves = tagSaves.running;
	});

	/** The Library albums selected, in the grid's order. */
	const selectedLibrary = () => sorted(library, activeSort).filter((a) => selected.has(a.id));
	/** Edit tags… or Collection ▾ asked for last: the one that opens once setup is read. */
	let opening = 0;

	/**
	 * Library setup is read, for what it needs (see `needed`) and its
	 * collections, and the albums are still selected in the Library.
	 */
	async function tagSetupReady(): Promise<boolean> {
		const mine = ++opening;
		await setup.load();
		if (mine !== opening) return false;
		if (view !== 'library' || !selecting || !selected.size || overlay || sheetAlbum) return false;
		if (!setup.loaded) toast("Couldn't load Library setup. Try again.", 'error', 6000);
		return setup.loaded;
	}

	async function editSelected() {
		if (await tagSetupReady()) tagDialog = { albums: selectedLibrary() };
	}

	/** Save these albums' tags; the selection clears for the next batch. */
	function saveTags(jobs: SaveJob[]) {
		tagDialog = null;
		selected.clear();
		anchor = null;
		void tagSaves.add(jobs);
	}

	/** Whether the saved folder structure uses `kind` (as a variable or in a condition). */
	const inStructure = (kind: string) => setup.saved.structureUses.includes(kind);
	/**
	 * Library setup needs the tag on every album: a required tag, or one the
	 * folder structure needs on every branch (`{collection}` is always optional).
	 */
	const needed = (kind: string) =>
		setup.saved.required.includes(kind) || setup.saved.structureRequires.includes(kind);

	/** Values the Edit tags dialog suggests: the Library's album artists and genres. */
	let tagSuggestions = $derived.by(() => {
		const values = (pick: (a: Album) => string | null) =>
			[...new Set(library.map(pick).filter((v): v is string => !!v))].sort(cmp);
		return { album_artist: values((a) => a.artist), genre: values((a) => a.genre) };
	});

	/** Distinct values currently used in the Library for each configured custom tag. */
	let customTagValues = $state<Record<string, string[]>>({});
	let customTagSeq = 0;
	let customTagVersion = $state(0);
	let customTagUiOpen = $derived(!!(sheetAlbum || importing || batchShown || tagDialog));
	$effect(() => {
		void session.generation;
		void customTagVersion;
		const custom = setup.saved.customTags;
		const open = customTagUiOpen;
		if (session.state === 'out' || !custom.length) {
			customTagSeq++;
			customTagValues = {};
			return;
		}
		if (!open) return;
		const mine = ++customTagSeq;
		api
			.customTagValues()
			.then((vals) => {
				if (mine === customTagSeq) customTagValues = vals;
			})
			.catch(() => {});
	});

	// Collection ▾ in the Library's selection bar: move the albums selected to one.
	let collectionMenu = $state<{ x: number; y: number } | null>(null);
	/** Its button: the menu reads it as it closes (to give it focus back), so it outlives the menu. */
	let collectionButton = $state<HTMLElement>();
	// Closed with the selection it was opened for.
	$effect(() => {
		if (view !== 'library' || !selected.size) collectionMenu = null;
	});
	let collectionItems = $derived.by((): MenuEntry[] => [
		// None only when Library setup doesn't require a collection.
		...[...(needed('collection') ? [] : ['']), ...setup.saved.collections].map((c) => ({
			label: c || 'None',
			icon: FolderTree,
			run: () => saveTags(selectedLibrary().map((album) => ({ album, set: { collection: c } })))
		})),
		'separator',
		{ label: 'Collections…', icon: Settings2, run: () => setView('custom-tags-setup') }
	]);
	async function openCollectionMenu(e: MouseEvent) {
		const button = e.currentTarget as HTMLElement;
		if (collectionMenu) return void (collectionMenu = null);
		if (!(await tagSetupReady()) || !button.isConnected) return;
		collectionButton = button;
		const r = button.getBoundingClientRect();
		collectionMenu = { x: r.left, y: r.top - 6 };
	}

	function savesProgress(s: TagSaves) {
		if (!s.running) return;
		const total = s.items.length;
		const done = s.done;
		const text = `Saving tags: ${count(Math.min(done + 1, total))} of ${count(total)} ${total === 1 ? 'album' : 'albums'}…`;
		if (savesToast === null) savesToast = toast(text, 'progress', 0);
		else update(savesToast, text);
	}

	/** One toast for the run: what was saved and moved, and which albums need a look. */
	function savesFinished(items: SaveItem[]) {
		if (savesToast !== null) dismiss(savesToast);
		savesToast = null;
		loadAlbums();
		const albumsOf = (n: number) => `${count(n)} ${n === 1 ? 'album' : 'albums'}`;
		const bad = items.filter((i) => i.problem);
		const ok = items.filter((i) => i.status === 'saved' && !i.problem).length;
		const same = items.filter((i) => i.status === 'unchanged').length;
		const moved = items.reduce((n, i) => n + i.moved, 0);
		if (!ok && !bad.length) {
			toast(
				same === 1
					? 'No changes: album already has these tags'
					: `No changes: ${albumsOf(same)} already have these tags`,
				'info'
			);
			return;
		}
		const parts = [];
		if (ok) parts.push(`Saved ${albumsOf(ok)}`);
		if (moved)
			parts.push(
				`moved ${count(moved)} ${moved === 1 ? 'file' : 'files'} to match the folder structure`
			);
		if (same) parts.push(`${count(same)} unchanged`);
		if (bad.length)
			parts.push(
				`${ok ? count(bad.length) : albumsOf(bad.length)} ${bad.length === 1 ? 'needs' : 'need'} attention`
			);
		const text = parts.join(' · ');
		toast(
			text.charAt(0).toUpperCase() + text.slice(1),
			bad.length ? 'error' : 'success',
			// Kept until dismissed: it's the only way to the albums that need a look.
			bad.length ? 0 : 10000,
			// Show stays: the list it opens may be read while another edit is open, to come back to.
			bad.length ? { label: 'Show', run: () => (problems = bad), keep: true } : undefined,
			undoAction(items.map((i) => i.save))
		);
	}

	/** Select the albums listed whose saves failed, those still in the Library, to try again. */
	async function selectProblems() {
		const ids = (problems ?? []).filter((i) => i.status === 'failed').map((i) => i.album.id);
		problems = null;
		if (view !== 'library') {
			await setView('library');
			// Going to the Library ends any selection first (see `browsing`).
			await tick();
		}
		const here = new Set(library.map((a) => a.id));
		selected.clear();
		anchor = null;
		for (const id of ids) if (here.has(id)) selected.add(id);
		selecting = true;
	}

	/** Undo the last save of Library album `album`, as shown, once confirmed. */
	async function undoSave(album: Detail) {
		const save = album.undo_save;
		if (!save || leavingHere.has(album.id)) return;
		const when = new Date(save.saved_at * 1000).toLocaleString(undefined, {
			dateStyle: 'medium',
			timeStyle: 'short'
		});
		const asked = save.wrote
			? `Undo the save of “${album.title}” from ${when}? Every file it changed, in this album or another, goes back to the tags, embedded art, and name it had before.`
			: `Undo moving the files of “${album.title}” on ${when}? They go back to where they were.`;
		if (confirm(asked)) await undoSaves([save.id]);
	}

	/**
	 * Undo the import of Library album `album`, as shown, once confirmed: its files are
	 * deleted, and the Inbox album they were copied from shows again.
	 */
	async function undoImport(album: Detail) {
		const asked = `Undo import of “${album.title}”? This deletes the Library files (including any edits made there) and restores the album in the Inbox.`;
		// Once: a second click while the first waits (behind a scan, say) would be refused.
		if (leavingHere.has(album.id) || !confirm(asked)) return;
		leavingHere.add(album.id);
		const working = toast(`Undoing import of “${album.title}”…`, 'progress', 0);
		try {
			const r = await api.undoImport(album.id, album.version);
			if (openId === album.id) await close();
			await loadAlbums();
			dataGeneration++;
			customTagVersion++;
			toast(
				`Undid import of “${album.title}”: ${r.files} ${r.files === 1 ? 'file' : 'files'} removed from the Library`,
				'success',
				7000,
				{ label: 'Show', run: () => showIn('inbox', r.inbox_id) }
			);
		} catch (e) {
			toast(e instanceof ApiError ? e.message : "Couldn't undo import", 'error', 8000);
			// It may have been undone in part; refused as changed, the sheet shows it as it is.
			inboxChanged();
			if (e instanceof ApiError && e.status === 409)
				enqueue({ kind: 'notice', id: album.id, previous: null });
		} finally {
			leavingHere.delete(album.id);
			dismiss(working);
		}
	}

	/** Delete the albums selected in the grid of `album` (one of them), in its order. */
	function deleteSelected(album: Album) {
		const grid = album.collection === 'library' ? library : albums;
		void deleteAlbums(sorted(grid, activeSort).filter((a) => selected.has(a.id)));
	}

	/**
	 * Delete albums, without asking: their files go to the trash folder Inbox
	 * setup names, or are deleted outright without one.
	 */
	async function deleteAlbums(list: Album[]) {
		// Once: a second click while the first waits (behind a scan, say) would find them gone.
		list = list.filter((a) => !leavingHere.has(a.id));
		if (!list.length) return;
		const ids = list.map((a) => a.id);
		const title = (id: string) => `“${list.find((a) => a.id === id)?.title ?? id}”`;
		const many = (n: number) => `${count(n)} ${n === 1 ? 'album' : 'albums'}`;
		const working = toast(
			`Deleting ${list.length === 1 ? title(ids[0]) : many(list.length)}…`,
			'progress',
			0
		);
		for (const id of ids) leavingHere.add(id);
		try {
			const r = await api.deleteAlbums(ids);
			// The sheet of an album deleted closes first, so history stays tidy;
			// one only partly deleted shows what's left.
			if (openId && r.deleted.some((d) => d.album_id === openId)) await close();
			else if (openId && r.failed.some((f) => f.album_id === openId))
				enqueue({ kind: 'notice', id: openId, previous: null });
			await inboxChanged();
			devices.readSyncAll();
			const n = r.deleted.length;
			if (n) {
				const what = n === 1 ? title(r.deleted[0].album_id) : many(n);
				const trashed = r.deleted.every((d) => d.trashed);
				toast(trashed ? `Moved ${what} to trash` : `Deleted ${what}`, 'success', 5000);
			}
			const [first, ...rest] = r.failed;
			if (first)
				toast(
					rest.length
						? `Failed to delete ${many(r.failed.length)}. ${title(first.album_id)}: ${first.error}`
						: `Failed to delete ${title(first.album_id)}: ${first.error}`,
					'error',
					8000
				);
		} catch (e) {
			toast(
				e instanceof ApiError
					? e.message
					: `Failed to delete ${list.length === 1 ? 'album' : 'albums'}`,
				'error',
				8000
			);
			// Some files may have gone all the same.
			inboxChanged();
			if (openId && ids.includes(openId)) enqueue({ kind: 'notice', id: openId, previous: null });
		} finally {
			for (const id of ids) leavingHere.delete(id);
			dismiss(working);
		}
	}

	let shows = 0;
	const showInLibrary = (id: string) => showIn('library', id);
	async function showIn(where: 'inbox' | 'library', id: string) {
		const mine = ++shows;
		await setView(where);
		const seen = openings;
		// Just imported (or back), the list may not have it yet; if another
		// view or album is opened or closed meanwhile (Back and Forward too),
		// that stays.
		if (!byId.get(id)) {
			await loadAlbums();
			if (mine !== shows || view !== where || openings !== seen) return;
		}
		await tick();
		const album = byId.get(id);
		if (album) open(album);
		else toast(`Album is no longer in the ${where === 'inbox' ? 'Inbox' : 'Library'}.`, 'error');
	}

	// Uploads: files and folders dropped on the Inbox, or picked with Upload.
	/** Uploads go into the Inbox, so they're dropped on it, with nothing open over it. */
	let canDrop = $derived(view === 'inbox' && !sheetAlbum && !importing && !overlay);
	/** Files are being dragged over the window. */
	let dragging = $state(false);
	/** dragenter and dragleave come for each element crossed, so they're counted. */
	let dragDepth = 0;
	/** Ends `dragging` if dragover stops without a dragleave (which browsers sometimes skip). */
	let dragTimer: ReturnType<typeof setTimeout> | undefined;
	const carriesFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files');
	function dragEnded() {
		clearTimeout(dragTimer);
		dragDepth = 0;
		dragging = false;
	}
	function ondragenter(e: DragEvent) {
		if (!carriesFiles(e)) return;
		e.preventDefault();
		dragDepth++;
		dragging = true;
	}
	function ondragover(e: DragEvent) {
		if (!carriesFiles(e)) return;
		dragging = true;
		clearTimeout(dragTimer);
		dragTimer = setTimeout(dragEnded, 1000);
		// An element took it for itself: the import dialog's album art takes an image.
		if (e.defaultPrevented) return;
		// Taken everywhere else, so files dropped outside the Inbox don't open
		// in the page's place.
		e.preventDefault();
		e.dataTransfer!.dropEffect = canDrop ? 'copy' : 'none';
	}
	function ondragleave(e: DragEvent) {
		if (!carriesFiles(e)) return;
		dragDepth = Math.max(0, dragDepth - 1);
		if (!dragDepth) dragEnded();
	}
	function ondrop(e: DragEvent) {
		dragEnded();
		if (!carriesFiles(e) || e.defaultPrevented) return;
		e.preventDefault();
		if (!canDrop) return;
		// Only to be had while the drop is handled.
		const entries = [...e.dataTransfer!.items]
			.filter((item) => item.kind === 'file')
			.map((item) => item.webkitGetAsEntry())
			.filter((entry) => entry !== null);
		startUploads(() => uploads.drop(entries));
	}

	/** Start uploads, and say what couldn't be uploaded. */
	async function startUploads(start: () => Promise<Picked[]>) {
		let empty: Picked[];
		try {
			empty = await start();
		} catch (e) {
			const message = e instanceof Error ? e.message : "Couldn't start upload.";
			const fix =
				e instanceof UploadsUnavailable
					? { label: 'Inbox setup', run: () => setView('inbox-setup') }
					: undefined;
			toast(message, 'error', 8000, fix);
			return;
		}
		for (const p of empty)
			toast(
				`${p.folder ? `Nothing to upload in “${p.folder}”` : 'No supported files selected'}. Only audio files, images, cue sheets, and rip logs are supported.`,
				'info',
				7000
			);
	}

	/** Open an album an upload became. */
	async function showUploaded(id: string) {
		await setView('inbox');
		await tick();
		const album = byId.get(id);
		if (album) open(album);
		else toast("That album isn't in the Inbox anymore.", 'info');
	}

	async function rescan() {
		await api.rescan().catch(() => toast('Rescan failed to start', 'error'));
		// The folder may have been mounted (or unmounted) since the page loaded.
		inboxSetup.refresh();
		setTimeout(poll, 300);
	}

	/** The key went to an element matching `selector` (the target may be the window). */
	function within(e: KeyboardEvent, selector: string) {
		return e.target instanceof Element && !!e.target.closest(selector);
	}
	const typing = (e: KeyboardEvent) =>
		within(e, 'input, textarea, [role=combobox], [contenteditable]');
	function onkeydown(e: KeyboardEvent) {
		// The login view is up: keys are its own, and Escape mustn't close the
		// album (and its unsaved edits) under it.
		if (session.state === 'out') return;
		// Edit tags of several albums, or its problems, is up: keys are its own.
		if (tagDialog || problems) return;
		if (e.key === 'Escape' && openId) {
			e.preventDefault();
			close();
		} else if (e.key === 'Escape' && narrow && drawerOpen) {
			drawerOpen = false;
		} else if (e.key === 'Escape' && batch && !batch.ended) {
			stopBatch();
		} else if (
			batch &&
			!batch.ended &&
			e.altKey &&
			(e.key === 'ArrowLeft' || e.key === 'ArrowRight')
		) {
			// Its dialog moves on its own keys; while one waits for its plan, the batch does.
			e.preventDefault();
			jumpBatch(batch.index + (e.key === 'ArrowRight' ? 1 : -1));
		} else if (e.key === 'Escape' && selecting && gridShown && !overlay && !typing(e)) {
			stopSelecting();
		} else if (
			selecting &&
			gridShown &&
			!overlay &&
			// Not the albums behind an album sheet or import dialog.
			!sheetAlbum &&
			!importing &&
			(e.ctrlKey || e.metaKey) &&
			e.key.toLowerCase() === 'a' &&
			!typing(e)
		) {
			e.preventDefault();
			for (const a of visible) selected.add(a.id);
		} else if (e.key === 'Escape' && isSetup(view) && !typing(e)) {
			setView(browsing);
		} else if (typing(e) || e.ctrlKey || e.metaKey || e.altKey) {
			return;
		} else if (e.key === '/') {
			e.preventDefault();
			search?.focus();
		} else if (e.key === ' ' && !within(e, 'button, [role=slider]')) {
			e.preventDefault();
			player.toggle();
		}
	}

	function clearFilters() {
		filters[browsing] = {};
	}

	/**
	 * What the page needs from the daemon. A setup already loaded (by its
	 * screen, say) is read again, keeping unsaved edits.
	 */
	function loadAll() {
		return Promise.all([
			poll(),
			appearance.refresh(),
			// Whether the sidebar shows its Sync section, and the devices it lists.
			syncSetup.refresh(),
			devices.load(),
			// Whether an Inbox folder is set, for the empty Inbox's message.
			inboxSetup.refresh(),
			// Tag labels for attention badges.
			setup.refresh(),
			loadAlbums()
		]);
	}

	// Signed back in after the session ended: whatever was asked for meanwhile failed.
	$effect(() => {
		if (session.generation > 0)
			untrack(() => {
				loadAll();
				uploads.reconnected();
			});
	});

	let listening: Listening | undefined;
	// Signed out, the stream would only be refused: it waits, and catches up
	// once signed back in.
	$effect(() => {
		const out = session.state === 'out';
		untrack(() => (out ? listening?.pause() : listening?.resume()));
	});

	onMount(() => {
		// Listen first, then read: see onfirst.
		listening = listen(notices, onlive, onfirst);
		findApp();
		const wait = setTimeout(() => startReads(), OPEN_WAIT_MS);
		startReads = () => {
			if (readsStarted) return;
			readsStarted = true;
			clearTimeout(wait);
			loadAll();
		};
		const mq = matchMedia(NARROW);
		const onchange = () => {
			narrow = mq.matches;
			drawerOpen = false;
		};
		mq.addEventListener('change', onchange);
		return () => {
			clearTimeout(wait);
			listening?.stop();
			clearTimeout(pollTimer);
			mq.removeEventListener('change', onchange);
		};
	});
</script>

<svelte:window {onkeydown} {ondragenter} {ondragover} {ondragleave} {ondrop} />

<!-- The page under an open album: inert, and blurred (see .behind). -->
<div class={['page', { behind: !!sheetAlbum }]} inert={!!sheetAlbum || overlay}>
	<TopBar
		bind:query
		bind:search
		{view}
		counts={{ inbox: loaded ? albums.length : null, library: loaded ? library.length : null }}
		scan={status?.scan ?? null}
		shown={visible.length}
		total={source.length}
		sidebarOpen={!collapsed}
		{filtered}
		onview={setView}
		ontogglesidebar={toggleSidebar}
		onrescan={rescan}
	>
		{#snippet actions()}
			{#if view === 'inbox'}
				<UploadButton onpick={(files) => startUploads(() => uploads.pick(files))} />
			{/if}
			{#if gridShown}
				<button
					class={['icon-btn select-btn', { on: selecting }]}
					onclick={() => (selecting ? stopSelecting() : (selecting = true))}
					aria-pressed={selecting}
					aria-label="Select albums"
					title={view === 'inbox' ? 'Select albums to import' : 'Select albums to edit'}
				>
					<ListChecks size={18} />
				</button>
			{/if}
		{/snippet}
		{#snippet sorts()}
			<SortMenu
				sorts={appearance.sorts.saved}
				active={activeSort}
				label={(id) => appearance.label(id)}
				onsort={(id) => (sort = id)}
				disabled={isSetup(view)}
			/>
		{/snippet}
	</TopBar>

	<div class="shell">
		<Sidebar
			kinds={filterKinds}
			label={(id) => appearance.label(id)}
			albums={searched}
			bind:filters={filters[browsing]}
			{collapsed}
			{view}
			sync={syncSetup.loaded && syncSetup.savedEnabled}
			dirty={{
				'inbox-setup': inboxSetup.changes > 0,
				'library-setup': setup.changes > 0,
				'custom-tags-setup': setup.changes > 0,
				appearance: appearance.changes > 0,
				'sync-setup': syncSetup.changes > 0
			}}
			onview={setView}
		/>

		<main bind:contentRect={mainBox}>
			{#key view}
				<div class="view" in:fly={{ x: 28 * direction, duration: 420, easing: cubicOut }}>
					{#if view === 'library-setup'}
						<LibrarySetup
							{query}
							back={setupBack}
							scanning={status?.scan.running ?? false}
							generation={dataGeneration}
							oncustomtags={() => setView('custom-tags-setup')}
						/>
					{:else if view === 'appearance'}
						<AppearanceSetup
							{query}
							back={setupBack}
							onsaved={loadAlbums}
							{gridWidth}
							albums={previewAlbums}
						/>
					{:else if view === 'custom-tags-setup'}
						<CustomTagsSetup back={setupBack} />
					{:else if view === 'inbox-setup'}
						<InboxSetup
							back={setupBack}
							onchanged={inboxChanged}
							onrescan={() => setTimeout(poll, 300)}
						/>
					{:else if view === 'sync-setup'}
						<SyncSetup back={setupBack} />
					{:else if !loaded || !appearance.settled}
						<div class="grid" aria-busy="true" style:--cover-min="{ghostWidth}px">
							{#each { length: 18 } as _, i (i)}
								<div class="ghost" style:--i={i}><span></span><b></b><b></b></div>
							{/each}
						</div>
					{:else if view === 'library' && library.length === 0}
						<div class="empty">
							<div class="fan" aria-hidden="true">
								<span></span><span></span><span><LibraryBig size={30} strokeWidth={1.4} /></span>
							</div>
							<h2>Your library is empty</h2>
							<p>Import albums from the Inbox to organize and manage them here.</p>
							<div class="empty-actions">
								<button class="btn primary" onclick={() => setView('library-setup')}>
									<Settings2 size={16} /> Set up rules
								</button>
								<button class="btn" onclick={() => setView('inbox')}>
									<Inbox size={16} /> Browse Inbox
								</button>
							</div>
						</div>
					{:else if source.length === 0}
						<div class="empty">
							<span class="empty-icon"><Disc3 size={44} strokeWidth={1.2} /></span>
							{#if status?.scan.running}
								<h2>Scanning for music…</h2>
								<p>Albums appear in the Inbox as their tags are read.</p>
							{:else if inboxSetup.loaded && !inboxSetup.saved.folder}
								<h2>No Inbox folder set</h2>
								<p>Choose a folder for coversync to scan for new music.</p>
								<div class="empty-actions">
									<button class="btn primary" onclick={() => setView('inbox-setup')}>
										<FolderCog size={16} /> Choose a folder
									</button>
								</div>
							{:else if inboxSetup.folderStatus && !inboxSetup.folderStatus.exists}
								<h2>Inbox folder not found</h2>
								<p>
									<code>{inboxSetup.saved.folder}</code> is unavailable. Mount it and rescan, or choose
									another folder.
								</p>
								<div class="empty-actions">
									<button class="btn primary" onclick={rescan}>
										<RefreshCw size={16} /> Rescan
									</button>
									<button class="btn" onclick={() => setView('inbox-setup')}>
										<FolderCog size={16} /> Inbox setup
									</button>
								</div>
							{:else}
								<h2>Inbox is empty</h2>
								<p>
									No audio files were found in the Inbox folder. Drop album folders here to upload
									them.
								</p>
								<div class="empty-actions">
									<button class="btn primary" onclick={() => setView('inbox-setup')}>
										<FolderCog size={16} /> Inbox setup
									</button>
									<button class="btn" onclick={rescan}>
										<RefreshCw size={16} /> Rescan
									</button>
								</div>
							{/if}
						</div>
					{:else if visible.length === 0 && filtered}
						<div class="empty">
							<h2>No albums match these filters</h2>
							<p>
								{query.trim()
									? `No albums with these filters match “${query}”.`
									: 'Try removing some filters.'}
							</p>
							<div class="empty-actions">
								<button class="btn" onclick={clearFilters}>
									<FilterX size={16} /> Clear filters
								</button>
							</div>
						</div>
					{:else if visible.length === 0}
						<div class="empty">
							<h2>Nothing matches “{query}”</h2>
							<p>Try an artist, album title, genre, or year.</p>
						</div>
					{:else}
						<AlbumGrid
							albums={visible}
							size={appearance.savedCoverSize}
							onopen={open}
							onplay={playAlbum}
							onmenu={(a, x, y) => (menu = { album: a, x, y })}
							flag={attentionView ? attentionFlag : undefined}
							{selecting}
							{selected}
							onselect={select}
							busy={view === 'library' ? (a) => tagSaves.status(a.id) : undefined}
						/>
						<!-- Keeps the last row clear of the selection bar. -->
						{#if selecting}<div class="select-space"></div>{/if}
					{/if}
				</div>
			{/key}
		</main>
	</div>
</div>

<!-- The problems list can open over anything here and after it: until it closes, keys reach only it and the toasts. -->
<div inert={!!problems}>
	{#if narrow && drawerOpen}
		<button
			class="scrim"
			aria-label="Close sidebar"
			onclick={() => (drawerOpen = false)}
			transition:fade={{ duration: 260 }}
		></button>
	{/if}

	{#if sheetAlbum}
		<AlbumDetail
			bind:this={sheet}
			album={sheetAlbum}
			detail={sheetDetail}
			onclose={close}
			{onsaved}
			{customTagValues}
			onimport={sheetAlbum.collection === 'inbox'
				? (edits) => startImport(sheetAlbum!, edits)
				: undefined}
			onundoimport={sheetDetail?.undo_import ? () => undoImport(sheetDetail!) : undefined}
			onundosave={sheetDetail?.undo_save ? () => undoSave(sheetDetail!) : undefined}
			changed={holding?.changed ?? false}
			onreload={reloadHeld}
			{ondraft}
			kept={holding?.kept ?? null}
			{onrefused}
			{ondiscard}
		/>
	{/if}

	<!-- Not while a batch is up: an album opened under it would have an Import of its own. -->
	<PlayerBar onopen={batchShown ? undefined : (id) => byId.get(id) && open(byId.get(id)!)} />
	{#if menu}
		<!-- Keyed so a right-click on another card places a fresh menu. -->
		{#key menu}
			<ContextMenu
				x={menu.x}
				y={menu.y}
				title={menu.album.title}
				items={menuItems}
				onclose={() => (menu = null)}
			/>
		{/key}
	{/if}

	{#if importing}
		<ImportDialog
			album={importing.album}
			plan={importing.plan}
			baseEdits={importing.edits}
			label={(id) => setup.label(id)}
			albumKinds={setup.albumKinds}
			collections={setup.saved.collections}
			customTags={setup.saved.customTags}
			{customTagValues}
			notEditable={setup.notEditable}
			coreKinds={setup.kinds.filter((k) => k.group === 'core').map((k) => k.id)}
			kindOrder={setup.kinds.map((k) => k.id)}
			onclose={() => (importing = null)}
			onimport={(edits, art, suggested, mbArt) =>
				runImport(importing!.album, edits, importing!.plan.autofilled, art, suggested, mbArt)}
		/>
	{/if}

	{#if selecting && gridShown && !sheetAlbum && !overlay}
		<SelectionBar
			selected={selected.size}
			hidden={selectedHidden}
			shown={visible.length}
			allShown={visible.every((a) => selected.has(a.id))}
			onclose={stopSelecting}
			onall={() => visible.forEach((a) => selected.add(a.id))}
			onclear={() => selected.clear()}
		>
			{#if view === 'inbox'}
				<button class="btn primary" onclick={importSelected} disabled={!selected.size}>
					<FolderInput size={15} /> Import{selected.size ? ` ${count(selected.size)}` : ''}…
				</button>
			{:else}
				<button
					class="btn wide-only"
					onclick={openCollectionMenu}
					disabled={!selected.size}
					aria-haspopup="menu"
					aria-expanded={!!collectionMenu}
					title="Move selected albums to a collection"
				>
					<FolderTree size={15} /> Collection <ChevronDown size={14} />
				</button>
				<button class="btn primary" onclick={editSelected} disabled={!selected.size}>
					<Tags size={15} /> Edit tags…
				</button>
			{/if}
		</SelectionBar>
	{/if}
	{#if collectionMenu && selected.size}
		<ContextMenu
			x={collectionMenu.x}
			y={collectionMenu.y}
			title="Move {count(selected.size)} {selected.size === 1 ? 'album' : 'albums'} to"
			items={collectionItems}
			anchor={collectionButton}
			onclose={() => (collectionMenu = null)}
		/>
	{/if}
	<!-- One dialog per opening: one opened while the last still closes is new, not that one reused. -->
	{#each tagDialog ? [tagDialog] : [] as d (d)}
		<TagBatchDialog
			albums={d.albums}
			collections={setup.saved.collections}
			customTags={setup.saved.customTags.filter((c) => c.scope === 'album')}
			{customTagValues}
			suggestions={tagSuggestions}
			{needed}
			moves={inStructure}
			onsave={saveTags}
			onclose={() => (tagDialog = null)}
		/>
	{/each}
</div>
{#each problems ? [problems] : [] as items (items)}
	<TagBatchProblems
		{items}
		onselect={items.some((i) => i.status === 'failed') &&
		!tagDialog &&
		!sheetAlbum &&
		!importing &&
		!batchShown
			? selectProblems
			: undefined}
		ondone={() => (problems = null)}
	/>
{/each}

<div inert={!!problems}>
	{#if batch}
		{const b = $derived(batch)}
		<!-- Each album's dialog stays once shown, hidden while another is, with what was done in it. -->
		{#each b.items as item, i (item.album.id)}
			{#if item.opened && item.plan && (item.status !== 'imported' || (i === b.index && !b.ended))}
				<ImportDialog
					hidden={b.ended || i !== b.index}
					album={item.album}
					plan={item.plan}
					label={(id) => setup.label(id)}
					albumKinds={setup.albumKinds}
					collections={setup.saved.collections}
					customTags={setup.saved.customTags}
					{customTagValues}
					notEditable={setup.notEditable}
					coreKinds={setup.kinds.filter((k) => k.group === 'core').map((k) => k.id)}
					kindOrder={setup.kinds.map((k) => k.id)}
					onclose={stopBatch}
					onimport={(edits, art, _suggested, mbArt) => batchImport(b, item, edits, art, mbArt)}
					batch={{
						batch: b,
						item,
						onjump: jumpBatch,
						onskip: skipBatchItem,
						onstop: stopBatch
					}}
				/>
			{/if}
		{/each}
		<!-- While the album's dialog waits for its plan: the strip, Skip and Stop. -->
		{#if !b.ended && !b.current.opened}
			<BatchBar
				batch={b}
				onjump={jumpBatch}
				onskip={skipBatchItem}
				onstop={stopBatch}
				label={(id) => setup.label(id)}
			/>
		{/if}
		{#if b.ended && !b.dismissed}
			<BatchSummary
				batch={b}
				onretry={retryBatchItem}
				onshow={(item) => {
					closeSummary();
					if (item.libraryId) showInLibrary(item.libraryId);
				}}
				onlibrary={() => {
					closeSummary();
					setView('library');
				}}
				ondone={closeSummary}
			/>
		{/if}
	{/if}

	{#if dragging && canDrop}
		<div class="drop" transition:fade={{ duration: 140 }} aria-hidden="true">
			<div class="drop-box">
				<span class="drop-icon"><Upload size={34} strokeWidth={1.6} /></span>
				<h2>Drop to upload to Inbox</h2>
				<p>Subfolders (such as CD1 and CD2) are preserved.</p>
			</div>
		</div>
	{/if}

	<UploadsPanel onshow={batchShown ? undefined : showUploaded} />
</div>
<Toasts />

<style>
	/* Frosted behind an open album's sheet. A filter on the page rather than a
	   backdrop-filter on the sheet, which Firefox draws at full strength the
	   whole time the cover moves, and WebKitGTK draws again on every frame,
	   while the sheet scrolls. */
	.page.behind {
		filter: blur(18px) saturate(1.2);
	}
	/* While the cover moves the blur comes and goes with the sheet (see app.css). */
	:global(:root:active-view-transition) .page {
		transition: filter 280ms var(--ease-out);
	}
	/* Not captured on its own while it's blurred (Firefox, see TopBar): its snapshot would lose the blur. */
	.page.behind > :global(header) {
		view-transition-name: none;
	}
	.shell {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
	}
	main {
		/* Its own column even when the sidebar is a drawer, out of the grid's flow;
		   the auto column would shrink it to nothing, as the album grid has no
		   intrinsic width. */
		grid-column: 2;
		min-width: 0;
		/* Clear of the player while it's showing (--dock). */
		padding: 28px 28px calc(var(--dock, 0px) + 56px);
	}
	.scrim {
		position: fixed;
		inset: 0;
		z-index: 25;
		background: rgb(0 0 0 / 0.45);
		backdrop-filter: blur(2px);
	}
	/* Over the Inbox while files are dragged over it. Events pass through to the window. */
	/* Select in the top bar, while albums are being selected. */
	.select-btn.on {
		color: var(--accent);
		background: color-mix(in oklab, var(--accent) 16%, transparent);
	}
	.select-space {
		height: 84px;
	}
	.drop {
		position: fixed;
		inset: var(--topbar-h) 0 var(--dock, 0px) 0;
		z-index: 40;
		display: grid;
		padding: 20px;
		background: color-mix(in oklab, var(--bg) 80%, transparent);
		backdrop-filter: blur(10px);
		pointer-events: none;
	}
	.drop-box {
		display: grid;
		place-content: center;
		justify-items: center;
		gap: 6px;
		padding: 24px;
		border-radius: 22px;
		border: 2px dashed color-mix(in oklab, var(--accent) 70%, transparent);
		background: color-mix(in oklab, var(--accent) 8%, transparent);
		text-align: center;
	}
	.drop-icon {
		display: grid;
		place-items: center;
		width: 72px;
		height: 72px;
		margin-bottom: 10px;
		border-radius: 999px;
		color: var(--accent);
		background: color-mix(in oklab, var(--accent) 16%, transparent);
	}
	.drop-box h2 {
		margin: 0;
		font-size: 22px;
		letter-spacing: -0.02em;
	}
	.drop-box p {
		margin: 0;
		color: var(--text-2);
	}
	@media (max-width: 900px) {
		/* The top bar takes two rows there. */
		.drop {
			inset: 0 0 var(--dock, 0px) 0;
		}
	}
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(var(--cover-min), 1fr));
		gap: 30px 22px;
		max-width: 1800px;
		margin: 0 auto;
	}
	.ghost {
		display: grid;
		gap: 8px;
		animation: fade-in 400ms both;
		animation-delay: calc(var(--i) * 30ms);
	}
	.ghost span,
	.ghost b {
		border-radius: var(--radius);
		background: linear-gradient(
				90deg,
				var(--surface) 0%,
				var(--surface-hover) 50%,
				var(--surface) 100%
			)
			0 0 / 200% 100%;
		animation: shimmer 1.4s linear infinite;
	}
	.ghost span {
		aspect-ratio: 1;
	}
	.ghost b {
		height: 12px;
		width: 80%;
		border-radius: 6px;
	}
	.ghost b:last-child {
		width: 55%;
	}
	@keyframes shimmer {
		to {
			background-position: -200% 0;
		}
	}
	@keyframes fade-in {
		from {
			opacity: 0;
		}
	}
	.empty {
		display: grid;
		justify-items: center;
		gap: 6px;
		padding: 18vh 24px;
		text-align: center;
		animation: fade-in 500ms both;
	}
	.empty h2 {
		margin: 8px 0 0;
		font-size: 22px;
		letter-spacing: -0.02em;
	}
	.empty p {
		margin: 0;
		max-width: 560px;
		color: var(--text-2);
	}
	.empty code {
		font-size: 13px;
		color: var(--text);
		overflow-wrap: anywhere;
	}
	.empty-actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: center;
		gap: 10px;
		margin-top: 18px;
	}
	/* Three empty sleeves fanning out: the library waiting to be filled. */
	.fan {
		position: relative;
		width: 96px;
		height: 96px;
		margin-bottom: 22px;
	}
	.fan span {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		border-radius: 18px;
		border: 1.5px dashed var(--border-strong);
		background: var(--bg-raised);
		color: var(--text-3);
		animation: fan-out 900ms var(--ease-spring) 120ms both;
	}
	.fan span:nth-child(1) {
		--to: translateX(-40px) rotate(-12deg) scale(0.88);
		opacity: 0.8;
	}
	.fan span:nth-child(2) {
		--to: translateX(40px) rotate(12deg) scale(0.88);
		opacity: 0.8;
	}
	.fan span:nth-child(3) {
		--to: translateY(-2px);
		border-style: solid;
		border-color: color-mix(in oklab, var(--accent) 45%, transparent);
		color: var(--accent);
		box-shadow: 0 18px 40px -16px color-mix(in oklab, var(--accent) 50%, transparent);
		animation:
			fan-out 900ms var(--ease-spring) 120ms both,
			float 4s ease-in-out 1.1s infinite alternate;
	}
	@keyframes fan-out {
		from {
			transform: none;
		}
		to {
			transform: var(--to);
		}
	}
	@keyframes float {
		from {
			transform: var(--to);
		}
		to {
			transform: translateY(-8px);
		}
	}
	.empty-icon {
		color: var(--text-3);
		animation: spin 6s linear infinite;
	}
	@keyframes spin {
		to {
			rotate: 360deg;
		}
	}
	@media (max-width: 600px) {
		main {
			padding: 18px 16px calc(var(--dock, 0px) + 64px);
		}
		.grid {
			gap: 22px 14px;
		}
	}
</style>
