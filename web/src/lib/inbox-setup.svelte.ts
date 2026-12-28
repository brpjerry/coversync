// Inbox setup: which folder is scanned, where uploads go, how files are
// ingested (autofill, smart suggestions), and which are hidden.

import {
	api,
	type Autofill,
	type FolderStatus,
	type HiddenStats,
	type InboxSetup,
	type InboxSetupResponse
} from './api';
import { SetupStore } from './setup-store.svelte';
import { toast } from './toast.svelte';

type Settings = Omit<InboxSetup, 'folder' | 'uploads' | 'trash' | 'trash_days'> & {
	folder: string;
	/** '' means Uploads in the Inbox folder. */
	uploads: string;
	/** Where deleted albums go; '' deletes them outright. */
	trash: string;
	/** null while the field is empty. */
	trash_days: number | null;
	/** A new AcoustID key to save; '' leaves the saved one be. */
	key: string;
	/** The saved key goes on the next save, unless there's a new one. */
	remove_key: boolean;
};

class InboxSetupStore extends SetupStore<InboxSetupResponse, Settings> {
	unhiding = $state(false);
	/** The saved AcoustID key's last characters; null if none is saved. */
	keyHint = $state<string | null>(null);
	/** The installed fpcalc's version, null if it's missing. */
	fpcalc = $state<string | null>(null);
	/** The saved folder as the daemon sees it. */
	folderStatus = $state<FolderStatus | null>(null);
	hidden = $state<HiddenStats>({ files: 0, albums: 0 });

	constructor() {
		super({
			ingest: 'copy',
			folder: '',
			uploads: '',
			autofill: {} as Autofill, // The daemon says which there are.
			suggestions: { enabled: false, prefer_english: false, family_name_first: false },
			keep_added: false,
			trash: '',
			trash_days: 30,
			key: '',
			remove_key: false
		});
	}

	protected clean(s: Settings) {
		const key = s.key.trim();
		return {
			...s,
			folder: s.folder.trim(),
			uploads: s.uploads.trim(),
			trash: s.trash.trim(),
			key,
			remove_key: s.remove_key && !key
		};
	}

	protected fetch() {
		return api.inboxSetup();
	}

	protected async send({ key, remove_key, ...setup }: Settings) {
		const r = await api.saveInboxSetup(
			{
				...setup,
				folder: setup.folder || null,
				uploads: setup.uploads || null,
				trash: setup.trash || null,
				// Whole, for the daemon to read; it says itself which it takes.
				trash_days: Math.max(0, Math.round(setup.trash_days ?? 0))
			},
			key || (remove_key ? '' : undefined)
		);
		toast('Inbox setup saved', 'success');
		return r;
	}

	protected take(r: InboxSetupResponse) {
		this.folderStatus = r.folder;
		this.hidden = r.hidden;
		this.keyHint = r.suggest.key_hint;
		this.fpcalc = r.suggest.fpcalc;
		return {
			...r.setup,
			folder: r.setup.folder ?? '',
			uploads: r.setup.uploads ?? '',
			trash: r.setup.trash ?? '',
			key: '',
			remove_key: false
		};
	}

	/** Returns how many files came back, or null if it failed. */
	async unhideAll(): Promise<number | null> {
		this.unhiding = true;
		try {
			const r = await api.unhideAll();
			this.hidden = r.hidden;
			return r.unhidden;
		} catch (e) {
			toast((e as Error).message, 'error', 6000);
			return null;
		} finally {
			this.unhiding = false;
		}
	}
}

export const inboxSetup = new InboxSetupStore();
