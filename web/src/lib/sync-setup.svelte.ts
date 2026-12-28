// Sync setup's one saved setting: whether devices may pair over plain http.
// The devices themselves are in devices.svelte.ts.

import { api, type PairingSetup, type PairingSetupResponse } from './api';
import { SetupStore } from './setup-store.svelte';
import { toast } from './toast.svelte';

class SyncSetupStore extends SetupStore<PairingSetupResponse, PairingSetup> {
	constructor() {
		super({ allow_http: false });
	}

	protected fetch() {
		return api.pairingSetup();
	}

	protected async send(settings: PairingSetup) {
		const r = await api.savePairingSetup(settings);
		toast('Sync setup saved', 'success');
		return r;
	}

	protected take(r: PairingSetupResponse) {
		return r.setup;
	}
}

export const syncSetup = new SyncSetupStore();
