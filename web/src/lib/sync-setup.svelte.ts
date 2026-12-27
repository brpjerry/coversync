// Sync setup's one saved setting: whether devices may pair over plain http.
// The devices themselves are in devices.svelte.ts.

import { api, type PairingSetupResponse } from './api';
import { OldSetupStore } from './old-setup-store.svelte';
import { toast } from './toast.svelte';

class SyncSetupStore extends OldSetupStore<PairingSetupResponse> {
	/** As last saved on the daemon. */
	savedAllowHttp = $state(false);
	/** Being edited. */
	allowHttp = $state(false);

	changes = $derived(Number(this.allowHttp !== this.savedAllowHttp));

	protected fetch() {
		return api.pairingSetup();
	}

	/** Left as it was saved, it follows the saved setup; edited, it stays. */
	protected take(r: PairingSetupResponse, first: boolean) {
		const saved = r.setup.allow_http;
		if (first || !this.changes) this.allowHttp = saved;
		this.savedAllowHttp = saved;
	}

	revert() {
		this.allowHttp = this.savedAllowHttp;
	}

	save(): Promise<void> {
		const allowHttp = this.allowHttp;
		return this.write(async () => {
			const r = await api.savePairingSetup({ allow_http: allowHttp });
			// Changed meanwhile, it stays as it was set.
			if (this.allowHttp === allowHttp) this.allowHttp = r.setup.allow_http;
			this.savedAllowHttp = r.setup.allow_http;
			toast('Sync setup saved', 'success');
		});
	}
}

export const syncSetup = new SyncSetupStore();
