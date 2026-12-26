// Sync setup: whether sync is on, which shows the sidebar's Sync section, and
// whether devices may pair over plain http. Loaded at start-up because the
// sidebar needs it.

import { api, type PairingSetupResponse, type SyncSetupResponse } from './api';
import { SetupStore } from './setup-store.svelte';
import { toast } from './toast.svelte';

/** Sync setup's two halves, read together. */
interface SyncAndPairing {
	sync: SyncSetupResponse;
	pairing: PairingSetupResponse;
}

class SyncSetupStore extends SetupStore<SyncAndPairing> {
	/** As last saved on the daemon. */
	savedEnabled = $state(true);
	/** Being edited. */
	enabled = $state(true);

	savedAllowHttp = $state(false);
	allowHttp = $state(false);

	changes = $derived(
		Number(this.enabled !== this.savedEnabled) + Number(this.allowHttp !== this.savedAllowHttp)
	);

	protected async fetch() {
		const [sync, pairing] = await Promise.all([api.syncSetup(), api.pairingSetup()]);
		return { sync, pairing };
	}

	/** A field left as it was saved follows the saved setup; an edited one stays. */
	protected take(r: SyncAndPairing, first: boolean) {
		if (first || this.enabled === this.savedEnabled) this.enabled = r.sync.setup.enabled;
		this.savedEnabled = r.sync.setup.enabled;
		const allowHttp = r.pairing.setup.allow_http;
		if (first || this.allowHttp === this.savedAllowHttp) this.allowHttp = allowHttp;
		this.savedAllowHttp = allowHttp;
	}

	revert() {
		this.enabled = this.savedEnabled;
		this.allowHttp = this.savedAllowHttp;
	}

	/**
	 * Save what changed, as it was on screen at the click (changes made while
	 * saving stay, unsaved); returns whether all of it was saved.
	 */
	save() {
		const enabled = this.enabled;
		const allowHttp = this.allowHttp;
		return this.write(async () => {
			let ok = true;
			if (enabled !== this.savedEnabled) {
				try {
					const r = await api.saveSyncSetup({ enabled });
					if (this.enabled === enabled) this.enabled = r.setup.enabled;
					this.savedEnabled = r.setup.enabled;
				} catch (e) {
					ok = false;
					toast((e as Error).message, 'error', 6000);
				}
			}
			if (allowHttp !== this.savedAllowHttp) {
				try {
					const r = await api.savePairingSetup({ allow_http: allowHttp });
					// Changed meanwhile, it stays as it was set.
					if (this.allowHttp === allowHttp) this.allowHttp = r.setup.allow_http;
					this.savedAllowHttp = r.setup.allow_http;
				} catch (e) {
					ok = false;
					toast((e as Error).message, 'error', 6000);
				}
			}
			if (ok) toast('Sync setup saved', 'success');
			return ok;
		});
	}
}

export const syncSetup = new SyncSetupStore();
