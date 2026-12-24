<script lang="ts">
	import { untrack } from 'svelte';
	import { cubicOut } from 'svelte/easing';
	import { Tween } from 'svelte/motion';
	import { fly, slide } from 'svelte/transition';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import HardDrive from '@lucide/svelte/icons/hard-drive';
	import FolderTree from '@lucide/svelte/icons/folder-tree';
	import FolderField from './FolderField.svelte';
	import Listbox from './Listbox.svelte';
	import StructureField from './StructureField.svelte';
	import ShowAll from './ShowAll.svelte';
	import Tags from '@lucide/svelte/icons/tags';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import Eraser from '@lucide/svelte/icons/eraser';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import ImageIcon from '@lucide/svelte/icons/image';
	import FileImage from '@lucide/svelte/icons/file-image';
	import FileMusic from '@lucide/svelte/icons/file-music';
	import Combine from '@lucide/svelte/icons/combine';
	import X from '@lucide/svelte/icons/x';
	import Replace from '@lucide/svelte/icons/replace';
	import Plus from '@lucide/svelte/icons/plus';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
	import FolderSync from '@lucide/svelte/icons/folder-sync';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Toggle from './Toggle.svelte';
	import type { ArtPlacement, TagKind } from '#lib/api.ts';
	import { count, fold } from '#lib/format.ts';
	import { setup } from '#lib/setup.svelte.ts';
	import SetupPane, { type Back } from './SetupPane.svelte';
	import SaveBar from './SaveBar.svelte';

	interface Props {
		/** Filter text from the top bar's search field. */
		query: string;
		scanning: boolean;
		/** Bumped when an Inbox scan finishes, to refresh coverage. */
		generation: number;
		back: Back;
		oncustomtags?: () => void;
	}
	let { query, scanning, generation, back, oncustomtags }: Props = $props();

	setup.load();
	$effect(() => {
		generation;
		setup.version;
		untrack(() => setup.loadCoverage());
	});

	let coverage = $derived(new Map(setup.coverage?.kinds.map((k, i) => [k.id, { ...k, i }]) ?? []));
	let albumSets = $derived(
		Object.values(setup.coverage?.album_kinds ?? {}).map((kinds) => new Set(kinds))
	);
	/** Inbox albums whose every track has every required tag (after autofill). */
	let meeting = $derived.by(() => {
		if (!setup.coverage) return null;
		const required = [...setup.required].map((id) => coverage.get(id)?.i ?? -1);
		return albumSets.filter((s) => required.every((i) => s.has(i))).length;
	});
	const shown = new Tween(0, { duration: 600, easing: cubicOut });
	$effect(() => {
		if (meeting !== null) shown.target = meeting;
	});
	let ratio = $derived(setup.coverage?.albums ? (meeting ?? 0) / setup.coverage.albums : 0);

	function share(kind: TagKind) {
		const c = coverage.get(kind.id);
		const total = setup.coverage?.tracks ?? 0;
		return c && total ? c.tracks / total : 0;
	}
	function shareLabel(p: number) {
		if (p === 0) return 'none';
		if (p < 0.01) return '<1%';
		return `${Math.round(p * 100)}%`;
	}
	function shareTitle(kind: TagKind) {
		const c = coverage.get(kind.id);
		if (!c || !setup.coverage) return undefined;
		return `${count(c.tracks)} of ${count(setup.coverage.tracks)} Inbox tracks · complete on ${count(c.albums)} albums`;
	}

	let terms = $derived(fold(query).split(/\s+/).filter(Boolean));
	let groups = $derived(
		setup.groups
			.map((g) => ({
				...g,
				kinds: setup.kinds.filter(
					(k) => k.group === g.id && terms.every((t) => fold(`${k.label} ${k.id}`).includes(t))
				)
			}))
			.filter((g) => g.kinds.length)
	);

	/** Custom tags sit in their own panel right below Core, above "Show all tags". */
	let customGroup = $derived(groups.find((g) => g.id === 'custom'));
	/** Everything other than Core and Custom sits behind "Show all tags". */
	let otherGroups = $derived(groups.filter((g) => g.id !== 'core' && g.id !== 'custom'));
	/** Required tags outside Core and Custom, flagged on the closed "Show all tags". */
	let hiddenRequired = $derived(
		setup.kinds.filter(
			(k) => k.group !== 'core' && k.group !== 'custom' && setup.required.has(k.id)
		).length
	);

	// Core, Custom, and any group with required tags start open; after that, the user decides.
	let open = $state<Record<string, boolean>>({});
	let seeded = false;
	$effect(() => {
		if (!setup.loaded) return;
		if (!seeded) {
			seeded = true;
			for (const g of setup.groups)
				open[g.id] =
					g.id === 'core' ||
					g.id === 'custom' ||
					setup.kinds.some((k) => k.group === g.id && setup.required.has(k.id));
		} else if (setup.groups.some((g) => g.id === 'custom') && open['custom'] === undefined) {
			open['custom'] = true;
		}
	});
	const isOpen = (id: string) => terms.length > 0 || !!open[id];

	/** The cover file name as it will be saved (the daemon trims the same way). */
	let artName = $derived(
		setup.art.file_name
			.trim()
			.replace(/(?:\.(?:jpe?g|png|webp)\s*)+$/i, '')
			.trimEnd() || 'cover'
	);
	let artNameBad = $derived(
		/[/\\:*?"<>|]/.test(artName) ||
			artName.startsWith('.') ||
			// Names Windows keeps for devices, as the server refuses them.
			/^(con|prn|aux|nul|conin\$|conout\$|(com|lpt)[0-9¹²³])\s*(\.|$)/i.test(artName)
	);
	/** Offered beside the separator field. */
	const SEPARATORS = [';', '; ', '/', ' / '];
	const joinedExample = (separator: string) => `Rock${separator}Pop`;
	let separatorBad = $derived(!setup.separator.trim() || [...setup.separator].length > 8);
	/** Offered beside the phrases names are split at. */
	const PHRASES = ['feat.', 'ft.', 'featuring', '(CV', 'vs.', 'with', 'x', '×', '&', ','];
	/** Shown for the phrases they need, with | for the separator. */
	const PHRASE_EXAMPLES = [
		['feat.', 'Ado feat. Eve', 'Ado|Eve'],
		['(CV', 'Rin (CV. Riho)', 'Rin|Riho']
	];
	let phrase = $state('');
	/** As the daemon tells phrases apart: full-width ASCII and ASCII case aside. */
	const phraseKey = (p: string) =>
		p
			.trim()
			.replace(/[\uFF01-\uFF5E]/g, (c) => String.fromCharCode(c.charCodeAt(0) - 0xfee0))
			.replace(/\u3000/g, ' ')
			.replace(/[A-Z]/g, (c) => c.toLowerCase());
	const hasPhrase = (p: string) => setup.splitAt.some((q) => phraseKey(q) === phraseKey(p));
	let phraseBad = $derived([...phrase.trim()].length > 32);
	let phraseExamples = $derived(
		PHRASE_EXAMPLES.filter(([p]) => hasPhrase(p)).map(([, from, to]) => ({
			from,
			to: to.replace('|', () => setup.separator)
		}))
	);
	function addPhrase(p: string) {
		const t = p.trim();
		if (!t || [...t].length > 32) return;
		if (!hasPhrase(t)) setup.splitAt = [...setup.splitAt, t];
		phrase = '';
	}
	const removePhrase = (p: string) => (setup.splitAt = setup.splitAt.filter((q) => q !== p));
	const placements: { id: ArtPlacement; label: string; file: boolean; embedded: boolean }[] = [
		{ id: 'file', label: 'Cover file', file: true, embedded: false },
		{ id: 'embedded', label: 'Embedded', file: false, embedded: true },
		{ id: 'both', label: 'Both', file: true, embedded: true }
	];
	function placementText(id: ArtPlacement) {
		if (id === 'file')
			return `${artName}.jpg beside the tracks. Existing folder art is renamed; embedded-only art is extracted.`;
		if (id === 'embedded')
			return 'Embedded in every audio file. Tracks without art receive the album cover; no image file is created.';
		return `${artName}.jpg beside the tracks, plus embedded in every audio file.`;
	}
	let withoutArt = $derived(
		setup.coverage
			? setup.coverage.without_art
				? `${count(setup.coverage.without_art)} of ${count(setup.coverage.albums)} Inbox albums have no art.`
				: 'All Inbox albums have art.'
			: ''
	);

	// Moving every album to fit the folder structure (see setup.moveAll): asked first.
	let confirmingMove = $state(false);
	/** Why albums can't be moved now, if they can't: only to the saved folder, structure and separator. */
	let moveBlocked = $derived.by(() => {
		if (setup.saving) return 'Wait for Library setup to be saved';
		if (!setup.saved.folder) return 'Choose a Library folder first';
		if (setup.folder.trim() !== setup.saved.folder) return 'Save the new Library folder first';
		if (setup.structure.trim() !== setup.saved.structure) return 'Save the new structure first';
		if (setup.separator !== setup.saved.separator) return 'Save the new separator first';
		return null;
	});
	async function moveAll() {
		await setup.moveAll();
		confirmingMove = false;
	}

	function groupState(kinds: TagKind[]) {
		const on = kinds.filter((k) => setup.required.has(k.id)).length;
		return { on, all: on === kinds.length, some: on > 0 && on < kinds.length };
	}

	let hidePatternsAtDefault = $derived(
		setup.hideTracks.patterns.length === setup.hideTrackDefaults.length &&
			setup.hideTracks.patterns.every((p, i) => p === setup.hideTrackDefaults[i])
	);
</script>

<SetupPane {back} title="Library setup">
	{#if setup.failed}
		<div class="notice" role="alert">
			<TriangleAlert size={18} /> Couldn't load Library setup from coversyncd.
			<button class="btn sm" onclick={() => setup.load()}>Retry</button>
		</div>
	{:else if !setup.loaded}
		<div class="card skeleton" aria-busy="true"><span></span><span></span><span></span></div>
	{:else}
		<section class="card" aria-labelledby="location-title" in:fly={{ y: 12, duration: 420 }}>
			<header class="card-head">
				<span class="card-icon"><HardDrive size={20} /></span>
				<div>
					<h2 id="location-title">Library folder</h2>
					<p>
						Imported albums are saved here, with rules and index stored inside
						<code>.coversync</code> so the folder stays portable. Cannot be inside the Inbox folder.
					</p>
				</div>
			</header>
			<div class="card-body">
				<FolderField
					id="library-folder"
					label="Folder"
					placeholder="/data/Library"
					purpose="library"
					saved={setup.saved.folder}
					bind:value={setup.folder}
				/>
				{#if setup.libraryProblem && setup.folder.trim() === setup.saved.folder}
					<p class="db-problem" role="alert">
						<TriangleAlert size={15} />
						<span>
							coversync can't store the library database in this folder ({setup.libraryProblem}).
							The library is indexed for this session only and imports are disabled.
						</span>
					</p>
				{/if}
			</div>
		</section>

		<section
			class="card"
			aria-labelledby="structure-title"
			in:fly={{ y: 12, duration: 420, delay: 60 }}
		>
			<header class="card-head">
				<span class="card-icon"><FolderTree size={20} /></span>
				<div>
					<h2 id="structure-title">Folder structure</h2>
					<p>
						Path template inside the Library folder. Use <code>/</code> for folders and
						<code>{'{variables}'}</code> for tags; file extensions are added automatically.
					</p>
				</div>
			</header>
			<div class="card-body">
				<StructureField
					bind:value={setup.structure}
					separator={setup.separator}
					folder={setup.folder}
					suggestions={setup.suggestions}
					variables={setup.variables}
					collections={setup.collections
						.map((name) => name.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, ''))
						.filter(Boolean)}
					label={(id) => setup.label(id)}
				/>
				<div class="restructure">
					<p>
						Existing albums stay in their current folders until their tags are saved. Move all
						albums to match the saved structure.
					</p>
					{#if confirmingMove && !setup.moving}
						<div class="confirm" in:fly={{ x: 12, duration: 220 }}>
							<span>Move all albums that don't match?</span>
							<button class="btn sm" onclick={() => (confirmingMove = false)}>Cancel</button>
							<button
								class="btn sm primary"
								onclick={moveAll}
								disabled={!!moveBlocked}
								title={moveBlocked ?? undefined}
							>
								Move files
							</button>
						</div>
					{:else}
						<button
							class="btn"
							onclick={() => (confirmingMove = true)}
							disabled={!!moveBlocked || setup.moving}
							title={moveBlocked ?? undefined}
						>
							{#if setup.moving}<span class="spin"><LoaderCircle size={16} /></span> Moving files…
							{:else}<FolderSync size={16} /> Move files to match{/if}
						</button>
					{/if}
				</div>
				{#if setup.unmoved.length}
					<div class="unmoved" transition:slide={{ duration: 200 }}>
						<p>
							{count(setup.unmoved.length)}
							{setup.unmoved.length === 1 ? 'album' : 'albums'} couldn't be moved:
						</p>
						<ul>
							{#each setup.unmoved as u (u)}
								<li><b>{u.title}</b> <span class="dir">{u.dir}</span> {u.error}</li>
							{/each}
						</ul>
					</div>
				{/if}
			</div>
		</section>

		<section
			class="card"
			aria-labelledby="separator-title"
			in:fly={{ y: 12, duration: 420, delay: 90 }}
		>
			<header class="card-head">
				<span class="card-icon"><Combine size={20} /></span>
				<div>
					<h2 id="separator-title">Multiple values</h2>
					<p>
						Separator used to join multi-value MusicBrainz tags (such as artists, genres, or release
						types) and split artist names for filtering.
					</p>
				</div>
			</header>
			<div class="card-body art-name">
				<label class={['name-field', { bad: separatorBad }]}>
					<span class="name-label">Separator</span>
					<span class="name-input separator-input">
						<input
							bind:value={setup.separator}
							placeholder=";"
							spellcheck="false"
							autocomplete="off"
							aria-describedby="separator-hint"
						/>
					</span>
				</label>
				<div class="name-suggestions" role="group" aria-label="Common separators">
					{#each SEPARATORS as s (s)}
						<button
							class={['suggestion joined', { on: setup.separator === s }]}
							onclick={() => (setup.separator = s)}
						>
							{joinedExample(s)}
						</button>
					{/each}
				</div>
				<p class={['name-hint', { bad: separatorBad }]} id="separator-hint">
					{#if separatorBad}
						Separator must include a non-space character and be at most 8 characters.
					{:else}
						Example: <code class="joined">{joinedExample(setup.separator)}</code>. Existing file
						tags are unchanged.
					{/if}
				</p>
				<div class="phrases-field">
					<span class="name-label" id="split-title">Split names at</span>
					<ul class="phrases" aria-labelledby="split-title">
						{#each setup.splitAt as p (p)}
							<li class="phrase" transition:fly={{ y: -4, duration: 160 }}>
								<span class="joined">{p}</span>
								<button
									class="phrase-remove"
									aria-label={`Don't split at ${p}`}
									onclick={() => removePhrase(p)}
								>
									<X size={13} />
								</button>
							</li>
						{/each}
						<li class={['phrase-new', { bad: phraseBad }]}>
							<span class="name-input">
								<input
									bind:value={phrase}
									placeholder="Add…"
									spellcheck="false"
									autocomplete="off"
									aria-label="Add a phrase to split names at"
									aria-describedby="split-hint"
									onkeydown={(e) => {
										if (e.key === 'Enter' && !e.isComposing) {
											e.preventDefault();
											addPhrase(phrase);
										}
									}}
									onblur={() => addPhrase(phrase)}
								/>
							</span>
						</li>
					</ul>
				</div>
				{#if PHRASES.some((p) => !hasPhrase(p))}
					<div class="name-suggestions" role="group" aria-label="Common phrases">
						{#each PHRASES.filter((p) => !hasPhrase(p)) as p (p)}
							<button class="suggestion joined" onclick={() => addPhrase(p)}>+ {p}</button>
						{/each}
					</div>
				{/if}
				<p class={['name-hint', { bad: phraseBad }]} id="split-hint">
					{#if phraseBad}
						Phrases can be at most 32 characters.
					{:else if setup.splitAt.length}
						In artist, album artist, and other person tags, these phrases are replaced with the
						separator on import and in MusicBrainz suggestions{#if phraseExamples.length}
							(e.g. {#each phraseExamples as ex, i (ex.from)}{i ? ', ' : ''}<code class="joined">
									{ex.from}
								</code>
								→ <code class="joined">{ex.to}</code>{/each}){/if}. Trailing colons or periods are
						included. Sidebar filters list each name separately.
					{:else}
						Names are not split.
					{/if}
				</p>
			</div>
		</section>

		<section
			class="card"
			aria-labelledby="subs-title"
			in:fly={{ y: 12, duration: 420, delay: 105 }}
		>
			<header class="card-head">
				<span class="card-icon"><Replace size={20} /></span>
				<div>
					<h2 id="subs-title">Substitutions</h2>
					<p>
						Regular expressions applied to tags in order on import and in MusicBrainz suggestions,
						after name splitting. Manual edits in the import dialog are not modified.
					</p>
				</div>
			</header>
			<div class="card-body subs">
				{#each setup.substitutions as sub, i}
					<div class="sub" transition:slide={{ duration: 160 }}>
						<span class="name-input sub-input">
							<input
								bind:value={sub.expression}
								placeholder="s/pattern/replacement/g"
								spellcheck="false"
								autocomplete="off"
								aria-label={`Substitution ${i + 1}`}
							/>
						</span>
						<button
							class="phrase-remove"
							aria-label={`Remove substitution ${i + 1}`}
							onclick={() => setup.substitutions.splice(i, 1)}
						>
							<X size={15} />
						</button>
						<ul class="phrases" aria-label={`Tags substitution ${i + 1} changes`}>
							{#each sub.tags as t (t)}
								<li class="phrase tag">
									{setup.label(t)}
									<button
										class="phrase-remove"
										aria-label={`Don't change ${setup.label(t)}`}
										onclick={() => (sub.tags = sub.tags.filter((x) => x !== t))}
									>
										<X size={13} />
									</button>
								</li>
							{/each}
							<li>
								<Listbox
									label={`Add a tag substitution ${i + 1} changes`}
									value=""
									options={[
										{
											value: '',
											label: sub.tags.length ? 'Add a tag…' : 'Choose tags…',
											disabled: true
										},
										...setup.groups.map((g) => ({
											label: g.label,
											options: setup.kinds
												.filter(
													(k) =>
														k.group === g.id &&
														!setup.notEditable.includes(k.id) &&
														!sub.tags.includes(k.id)
												)
												.map((k) => ({ value: k.id, label: k.label }))
										}))
									]}
									onchoose={(id) => {
										// In catalog order, as the daemon saves them.
										sub.tags = setup.kinds
											.map((k) => k.id)
											.filter((k) => k === id || sub.tags.includes(k));
									}}
									invalid={!!sub.expression.trim() && !sub.tags.length}
								/>
							</li>
						</ul>
					</div>
				{/each}
				<div>
					<button
						class="btn sm"
						onclick={() => setup.substitutions.push({ expression: '', tags: [] })}
					>
						<Plus size={14} /> Add substitution
					</button>
				</div>
				<p class="name-hint">
					Uses vim syntax <code>s/pattern/replacement/flags</code> with Perl-style regex (<code>
						(a|b)+
					</code>, <code>\d{'{'}4}</code>, <code>\b</code>). Flags: <code>g</code>
					(all matches), <code>i</code> (case-insensitive). In replacements, <code>&amp;</code> is
					the full match, <code>\1</code>–<code>\9</code> are capture groups, and
					<code>\u</code>/<code>\U…\E</code> or <code>\l</code>/<code>\L…\E</code> change case. Multi-value
					tags are processed per value. Rules that would empty a tag are skipped.
				</p>
			</div>
		</section>

		<section
			class="card"
			aria-labelledby="hide-tracks-title"
			in:fly={{ y: 12, duration: 420, delay: 112 }}
		>
			<header class="card-head">
				<span class="card-icon"><EyeOff size={20} /></span>
				<div>
					<h2 id="hide-tracks-title">Hide tracks</h2>
					<p>
						Hide matching tracks (such as off-vocal or instrumental versions) in the Library and
						exclude them from device sync. Files stay in the Library folder; turning this off shows
						them again.
					</p>
				</div>
			</header>
			<div class="card-body subs">
				<Toggle
					bind:checked={setup.hideTracks.enabled}
					label="Hide matching tracks"
					description="Albums where every track matches stay visible."
				/>
				<div class={['hide-patterns', { dim: !setup.hideTracks.enabled }]}>
					{#each setup.hideTracks.patterns as _, i}
						<div class="sub" transition:slide={{ duration: 160 }}>
							<span class="name-input sub-input">
								<input
									bind:value={setup.hideTracks.patterns[i]}
									placeholder="Regular expression, e.g. \boff[\s-]*vocal\b"
									spellcheck="false"
									autocomplete="off"
									aria-label={`Hide pattern ${i + 1}`}
								/>
							</span>
							<button
								class="phrase-remove"
								aria-label={`Remove hide pattern ${i + 1}`}
								onclick={() => setup.hideTracks.patterns.splice(i, 1)}
							>
								<X size={15} />
							</button>
						</div>
					{/each}
					<div class="hide-actions">
						<button class="btn sm" onclick={() => setup.hideTracks.patterns.push('')}>
							<Plus size={14} /> Add pattern
						</button>
						{#if setup.hideTrackDefaults.length && !hidePatternsAtDefault}
							<button
								class="btn sm"
								onclick={() => (setup.hideTracks.patterns = [...setup.hideTrackDefaults])}
							>
								<RotateCcw size={14} /> Defaults
							</button>
						{/if}
					</div>
				</div>
				<p class="name-hint">
					Case-insensitive regular expressions matched against track titles (e.g.
					<code>\boff[\s-]*vocal\b</code>, <code>\binstrumental\b</code>, <code>karaoke</code>).
					Hidden tracks can still be revealed per album from the album sheet.
				</p>
			</div>
		</section>

		<section
			class="card"
			aria-labelledby="rules-title"
			in:fly={{ y: 12, duration: 420, delay: 120 }}
		>
			<header class="card-head">
				<span class="card-icon"><ShieldCheck size={20} /></span>
				<div>
					<h2 id="rules-title">Rules</h2>
					<p>Requirements files must meet before importing into the Library.</p>
				</div>
			</header>

			<div class="rule card-body">
				<div class="rule-head">
					<span class="rule-icon"><Tags size={17} /></span>
					<div class="rule-text">
						<h3>Require tags</h3>
					</div>
					<div class="rule-actions">
						<button class="btn sm" onclick={() => setup.setAll(setup.essentials, true)}>
							<Sparkles size={14} /> Essentials
						</button>
						<button
							class="btn sm"
							onclick={() => setup.setAll([...setup.required], false)}
							disabled={setup.required.size === 0}
						>
							<Eraser size={14} /> Clear
						</button>
					</div>
				</div>

				<div class="impact" aria-live="polite">
					{#if meeting === null}
						<span class="impact-text muted">Checking Inbox…</span>
					{:else}
						<span class="impact-text">
							<b class="tabular">{count(Math.round(shown.current))}</b>
							of {count(setup.coverage?.albums ?? 0)} Inbox albums
							{setup.required.size
								? 'have all required tags (including autofill)'
								: 'qualify (no tags required)'}
						</span>
						<span class="required tabular">{setup.required.size} required</span>
					{/if}
					<span class="meter"><span style:transform="scaleX({ratio})"></span></span>
					{#if scanning}<span class="impact-note">
							Scanning Inbox; counts will update when finished.
						</span>{/if}
				</div>

				{#snippet tagGroup(g: (typeof groups)[number])}
					{const state = $derived(groupState(g.kinds))}
					<div class={['group', { open: isOpen(g.id) }]}>
						<div class="group-head">
							<button
								class="group-toggle"
								aria-expanded={isOpen(g.id)}
								aria-controls="group-{g.id}"
								onclick={() => (open[g.id] = !isOpen(g.id))}
							>
								<span class="chevron"><ChevronRight size={16} /></span>
								<span class="group-label">{g.label}</span>
								<span class={['group-count tabular', { active: state.on > 0 }]}>
									{state.on ? `${state.on} of ${g.kinds.length}` : g.kinds.length}
								</span>
							</button>
							<label
								class="all"
								title={state.all ? 'Require none in this group' : 'Require all in this group'}
							>
								<input
									type="checkbox"
									checked={state.all}
									{@attach (el: HTMLInputElement) => {
										el.indeterminate = state.some;
									}}
									onchange={(e) =>
										setup.setAll(
											g.kinds.map((k) => k.id),
											e.currentTarget.checked
										)}
									aria-label="Require every {g.label} tag"
								/>
							</label>
						</div>
						{#if isOpen(g.id)}
							<ul
								id="group-{g.id}"
								class="kinds"
								transition:slide={{ duration: 280, easing: cubicOut }}
							>
								{#each g.kinds as k (k.id)}
									{const p = $derived(share(k))}
									<li>
										<label class={['kind', { on: setup.required.has(k.id) }]}>
											<input
												type="checkbox"
												checked={setup.required.has(k.id)}
												onchange={(e) => setup.toggle(k.id, e.currentTarget.checked)}
											/>
											<span class="kind-label">{k.label}</span>
											<span class="share" title={shareTitle(k)}>
												<span class="share-bar"><i style:width="{p * 100}%"></i></span>
												<span class={['share-pct tabular', { none: p === 0 }]}>
													{shareLabel(p)}
												</span>
											</span>
										</label>
									</li>
								{/each}
							</ul>
						{/if}
					</div>
				{/snippet}

				{#each groups.filter((g) => g.id === 'core') as g (g.id)}
					{@render tagGroup(g)}
				{/each}
				{#if customGroup}
					{@render tagGroup(customGroup)}
				{:else if !terms.length}
					<div class="group custom-empty">
						<div class="group-head">
							<div class="group-toggle static">
								<span class="group-label">Custom</span>
								<span class="group-count tabular">0</span>
							</div>
							{#if oncustomtags}
								<button class="btn sm" onclick={oncustomtags}>Add custom tags</button>
							{/if}
						</div>
					</div>
				{/if}
				{#if otherGroups.length}
					<ShowAll
						label="Show all tags"
						count={otherGroups.reduce((n, g) => n + g.kinds.length, 0)}
						badge={hiddenRequired ? `${hiddenRequired} required` : undefined}
						forceOpen={terms.length > 0}
					>
						{#each otherGroups as g (g.id)}
							{@render tagGroup(g)}
						{/each}
					</ShowAll>
				{/if}
				{#if !groups.length}
					<p class="no-match">No tags match “{query}”.</p>
				{/if}
			</div>

			<div class="rule card-body art-rule">
				<div class="rule-head">
					<span class="rule-icon"><ImageIcon size={17} /></span>
					<div class="rule-text">
						<h3>Album art</h3>
					</div>
				</div>

				<Toggle
					bind:checked={setup.art.required}
					label="Require album art"
					description={withoutArt || undefined}
				/>

				<div class="placements" role="radiogroup" aria-label="Where album art goes">
					{#each placements as p (p.id)}
						<label class={['placement', { on: setup.art.placement === p.id }]}>
							<input
								type="radio"
								name="art-placement"
								value={p.id}
								bind:group={setup.art.placement}
							/>
							<span class="glyph" aria-hidden="true">
								<span class="audio">
									<FileMusic size={22} strokeWidth={1.6} />
									{#if p.embedded}<span class="badge">
											<ImageIcon size={11} strokeWidth={2.4} />
										</span>{/if}
								</span>
								{#if p.file}<FileImage size={22} strokeWidth={1.6} />{/if}
							</span>
							<span class="placement-title">{p.label}</span>
							<span class="placement-desc">{placementText(p.id)}</span>
						</label>
					{/each}
				</div>

				{#if setup.art.placement !== 'embedded'}
					<div class="art-name" transition:slide={{ duration: 260, easing: cubicOut }}>
						<label class={['name-field', { bad: artNameBad }]}>
							<span class="name-label">File name</span>
							<span class="name-input">
								<input
									bind:value={setup.art.file_name}
									placeholder="cover"
									spellcheck="false"
									autocomplete="off"
								/>
								<span class="ext">.jpg</span>
							</span>
						</label>
						<div class="name-suggestions" role="group" aria-label="Suggested file names">
							{#each setup.artFileNames as n (n)}
								<button
									class={['suggestion', { on: artName === n }]}
									onclick={() => (setup.art.file_name = n)}
								>
									{n}
								</button>
							{/each}
						</div>
						<p class={['name-hint', { bad: artNameBad }]}>
							{#if artNameBad}
								File names can't contain / \\ : * ? &quot; &lt; &gt; |, start with a dot, or use
								Windows reserved names (such as CON).
							{:else}
								Saved as <code>{artName}.jpg</code> (or <code>.png</code> / <code>.webp</code>
								matching the source format). Other image files are not copied.
							{/if}
						</p>
					</div>
				{/if}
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
	.restructure {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px 16px;
		flex-wrap: wrap;
		margin-top: 16px;
	}
	.restructure p {
		margin: 0;
		flex: 1 1 260px;
		font-size: 13px;
		color: var(--text-2);
	}
	.unmoved {
		margin-top: 12px;
		font-size: 13px;
		color: var(--text-2);
	}
	.unmoved p {
		margin: 0 0 6px;
		color: var(--danger);
	}
	.unmoved ul {
		margin: 0;
		padding-left: 18px;
		max-height: 220px;
		overflow-y: auto;
		display: grid;
		gap: 4px;
	}
	.unmoved .dir {
		font-family: var(--mono, monospace);
		font-size: 12px;
		color: var(--text-3);
		overflow-wrap: anywhere;
	}
	.confirm {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 13.5px;
		color: var(--text-2);
	}
	.spin {
		display: inline-grid;
		animation: spin 900ms linear infinite;
	}
	@keyframes spin {
		to {
			rotate: 360deg;
		}
	}
	.rule {
		display: grid;
		gap: 14px;
	}

	.rule-head {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.rule-icon {
		display: grid;
		place-items: center;
		width: 32px;
		height: 32px;
		border-radius: 10px;
		background: var(--surface-hover);
		color: var(--text-2);
		flex: none;
	}

	.rule-text {
		flex: 1;
		min-width: 0;
	}

	h3 {
		margin: 0;
		font-size: 15px;
	}

	.rule-actions {
		display: flex;
		gap: 8px;
	}

	.art-rule {
		border-top: 1px solid var(--border);
	}
	.placements {
		display: grid;
		grid-template-columns: repeat(3, 1fr);
		gap: 12px;
	}
	.placement {
		position: relative;
		display: grid;
		align-content: start;
		gap: 4px;
		padding: 14px 16px 16px;
		border-radius: 14px;
		border: 1px solid var(--border);
		background: var(--surface);
		cursor: pointer;
		transition:
			border-color 200ms,
			background 200ms,
			box-shadow 260ms,
			transform 200ms var(--ease-out);
	}
	.placement:hover:not(.on) {
		border-color: var(--border-strong);
		transform: translateY(-1px);
	}
	.placement.on {
		border-color: color-mix(in oklab, var(--accent) 60%, transparent);
		background: color-mix(in oklab, var(--accent) 8%, var(--surface));
		box-shadow: 0 0 0 4px color-mix(in oklab, var(--accent) 12%, transparent);
	}
	/* The radio stays native (keyboard and screen readers) but sits in the corner. */
	.placement input {
		position: absolute;
		top: 14px;
		right: 14px;
		appearance: none;
		margin: 0;
		width: 18px;
		height: 18px;
		border-radius: 999px;
		border: 1.5px solid var(--border-strong);
		background: var(--bg);
		cursor: pointer;
		transition:
			border-color 160ms,
			box-shadow 220ms var(--ease-spring);
	}
	.placement input:checked {
		border-color: var(--accent);
		box-shadow: inset 0 0 0 4px var(--bg-raised);
		background: var(--accent);
	}
	.placement input:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}
	.glyph {
		display: flex;
		align-items: center;
		gap: 4px;
		height: 30px;
		margin-bottom: 6px;
		color: var(--text-3);
		transition: color 200ms;
	}
	.on .glyph {
		color: var(--accent);
	}
	.audio {
		position: relative;
		display: grid;
	}
	.badge {
		position: absolute;
		right: -5px;
		bottom: -3px;
		display: grid;
		place-items: center;
		width: 16px;
		height: 16px;
		border-radius: 5px;
		background: var(--accent);
		color: var(--bg-raised);
		transform: scale(0.9);
		transition: transform 260ms var(--ease-spring);
	}
	.on .badge {
		transform: scale(1);
	}
	.placement-title {
		font-weight: 620;
		font-size: 14.5px;
	}
	.placement-desc {
		font-size: 13px;
		color: var(--text-2);
	}

	.art-name {
		display: grid;
		gap: 10px;
	}
	.name-field {
		display: flex;
		align-items: center;
		gap: 12px;
	}
	.name-label {
		font-size: 13.5px;
		font-weight: 560;
		color: var(--text-2);
	}
	.name-input {
		display: flex;
		align-items: center;
		height: 40px;
		padding: 0 12px;
		border-radius: 10px;
		border: 1px solid var(--border);
		background: var(--surface);
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 14px;
		transition:
			border-color 160ms,
			box-shadow 200ms;
	}
	.name-input:focus-within {
		border-color: color-mix(in oklab, var(--accent) 70%, transparent);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--accent) 18%, transparent);
	}
	.bad .name-input {
		border-color: color-mix(in oklab, var(--danger) 60%, transparent);
	}
	.name-input input {
		width: 14ch;
		border: 0;
		outline: 0;
		background: none;
		color: var(--text);
		font: inherit;
		text-align: right;
	}
	.ext {
		color: var(--text-3);
	}
	.name-suggestions {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.suggestion {
		padding: 4px 10px;
		border-radius: 8px;
		border: 1px solid var(--border);
		background: var(--surface);
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 12px;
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
	.db-problem {
		display: flex;
		align-items: flex-start;
		gap: 6px;
		margin: 8px 0 0;
		font-size: 13px;
		color: var(--warn);
	}
	.db-problem :global(svg) {
		flex: none;
		margin-top: 2px;
	}
	.name-hint {
		margin: 0;
		font-size: 13px;
		color: var(--text-3);
	}
	.name-hint.bad {
		color: var(--danger);
	}
	.name-hint code {
		font-size: 12.5px;
		color: var(--text-2);
	}
	.separator-input input {
		width: 8ch;
		text-align: left;
	}
	.phrases-field {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
		margin-top: 6px;
	}
	.phrases {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.phrase {
		display: inline-flex;
		align-items: center;
		gap: 2px;
		height: 30px;
		padding: 0 3px 0 10px;
		border-radius: 8px;
		border: 1px solid color-mix(in oklab, var(--accent) 55%, transparent);
		background: color-mix(in oklab, var(--accent) 10%, var(--surface));
		font-family: ui-monospace, 'SF Mono', 'JetBrains Mono', monospace;
		font-size: 12.5px;
		color: var(--text);
	}
	.phrase-remove {
		display: grid;
		place-items: center;
		width: 22px;
		height: 22px;
		border-radius: 6px;
		color: var(--text-3);
		transition:
			color 160ms,
			background 160ms;
	}
	.phrase-remove:hover {
		color: var(--text);
		background: color-mix(in oklab, var(--text) 8%, transparent);
	}
	.phrase-new .name-input {
		height: 30px;
		padding: 0 10px;
		border-radius: 8px;
		font-size: 12.5px;
	}
	.phrase-new .name-input input {
		width: 9ch;
		text-align: left;
	}
	.subs {
		display: grid;
		gap: 16px;
	}
	.sub {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		gap: 8px;
		align-items: center;
	}
	.sub .phrases {
		--listbox-width: auto;
		--listbox-height: 30px;
		--listbox-padding: 0 8px 0 10px;
		--listbox-radius: 8px;
		--listbox-font-size: 12.5px;
		grid-column: 1 / -1;
	}
	.sub-input input {
		width: 100%;
		text-align: left;
	}
	.hide-patterns {
		display: grid;
		gap: 10px;
		transition: opacity 160ms;
	}
	.hide-patterns.dim {
		opacity: 0.65;
	}
	.hide-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.phrase.tag {
		font-family: inherit;
	}
	/* Spaces in a separator are part of it, so they show. */
	.joined {
		white-space: pre;
	}

	.impact {
		display: grid;
		grid-template-columns: 1fr auto;
		gap: 8px 12px;
		align-items: baseline;
		padding: 14px 16px;
		border-radius: 14px;
		background: var(--surface);
		border: 1px solid var(--border);
	}

	.impact-text {
		font-size: 14px;
		color: var(--text-2);
	}

	.impact-text b {
		font-size: 20px;
		color: var(--text);
		margin-right: 2px;
	}

	.muted {
		color: var(--text-3);
	}

	.required {
		font-size: 12.5px;
		color: var(--text-3);
	}

	.meter {
		grid-column: 1 / -1;
		height: 6px;
		border-radius: 999px;
		background: var(--border);
		overflow: hidden;
	}

	.meter span {
		display: block;
		height: 100%;
		border-radius: inherit;
		background: linear-gradient(
			90deg,
			color-mix(in oklab, var(--accent) 70%, transparent),
			var(--accent)
		);
		transform-origin: left;
		transition: transform 600ms var(--ease-out);
	}

	.impact-note {
		grid-column: 1 / -1;
		font-size: 12.5px;
		color: var(--text-3);
	}

	.group {
		border-radius: 14px;
		border: 1px solid var(--border);
		transition:
			border-color 200ms,
			background 200ms;
	}

	.group.open {
		background: color-mix(in oklab, var(--surface) 50%, transparent);
	}

	.group-head {
		display: flex;
		align-items: center;
		padding-right: 14px;
	}

	.group-toggle {
		flex: 1;
		display: flex;
		align-items: center;
		gap: 8px;
		height: 46px;
		padding: 0 14px;
		text-align: left;
		font-weight: 600;
		font-size: 14px;
	}
	.group-toggle.static {
		cursor: default;
	}

	.chevron {
		display: grid;
		color: var(--text-3);
		transition: transform 280ms var(--ease-out);
	}

	.open .chevron {
		transform: rotate(90deg);
	}

	.group-count {
		margin-left: 4px;
		padding: 1px 8px;
		border-radius: 999px;
		font-size: 11.5px;
		font-weight: 600;
		color: var(--text-3);
		background: var(--surface-hover);
		transition:
			background 200ms,
			color 200ms;
	}

	.group-count.active {
		color: var(--accent);
		background: color-mix(in oklab, var(--accent) 18%, transparent);
	}

	.all {
		display: grid;
		place-items: center;
		width: 32px;
		height: 32px;
		cursor: pointer;
	}

	.kinds {
		list-style: none;
		margin: 0;
		padding: 0 8px 10px;
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 2px 12px;
	}

	.kind {
		display: grid;
		grid-template-columns: 18px 1fr auto;
		align-items: center;
		gap: 12px;
		height: 40px;
		padding: 0 10px;
		border-radius: 10px;
		cursor: pointer;
		transition: background 140ms;
	}

	.kind:hover {
		background: var(--surface-hover);
	}

	.kind-label {
		font-size: 14px;
		color: var(--text-2);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		transition: color 160ms;
	}

	.kind.on .kind-label {
		color: var(--text);
		font-weight: 540;
	}

	.share {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.share-bar {
		width: 44px;
		height: 4px;
		border-radius: 999px;
		background: var(--border);
		overflow: hidden;
	}

	.share-bar i {
		display: block;
		height: 100%;
		border-radius: inherit;
		background: var(--text-3);
		transition:
			width 600ms var(--ease-out),
			background 200ms;
	}

	.kind.on .share-bar i {
		background: var(--accent);
	}

	.share-pct {
		width: 36px;
		text-align: right;
		font-size: 12px;
		color: var(--text-3);
	}

	.share-pct.none {
		opacity: 0.6;
	}

	/* Checkboxes: native inputs, restyled, with a check that draws in. */
	input[type='checkbox'] {
		appearance: none;
		margin: 0;
		width: 18px;
		height: 18px;
		border-radius: 6px;
		border: 1.5px solid var(--border-strong);
		background: var(--bg);
		display: grid;
		place-items: center;
		cursor: pointer;
		transition:
			background 160ms,
			border-color 160ms,
			transform 160ms var(--ease-spring);
	}

	input[type='checkbox']::before {
		content: '';
		width: 10px;
		height: 6px;
		margin-top: -2px;
		border: 2px solid var(--accent-ink);
		border-top: 0;
		border-right: 0;
		transform: rotate(-45deg) scale(0);
		transition: transform 220ms var(--ease-spring);
	}

	input[type='checkbox']:checked,
	input[type='checkbox']:indeterminate {
		background: var(--accent);
		border-color: var(--accent);
	}

	input[type='checkbox']:checked::before {
		transform: rotate(-45deg) scale(1);
	}

	input[type='checkbox']:indeterminate::before {
		width: 8px;
		height: 0;
		margin-top: 0;
		border-left: 0;
		border-bottom: 2px solid var(--accent-ink);
		transform: none;
	}

	input[type='checkbox']:active {
		transform: scale(0.88);
	}

	.no-match {
		margin: 4px 0;
		color: var(--text-3);
	}

	@media (max-width: 760px) {
		.kinds {
			grid-template-columns: 1fr;
		}
		.rule-head {
			flex-wrap: wrap;
		}
		.rule-actions {
			width: 100%;
		}
		.placements {
			grid-template-columns: 1fr;
		}
	}
</style>
