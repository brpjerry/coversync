// The desktop app around the page, when there is one. How the page finds it
// and asks it for things is told in crates/coversync-proxy/src/app.rs.
//
// The app lists the features it offers (apps/desktop-linux/src/app.rs). The UI
// uses one only when it's listed: an older app lists fewer, and a newer one
// may list some this UI doesn't know.

import { hello } from './api';

/** The features this UI knows how to use. */
export type AppFeature = 'notify' | 'settings' | 'theme';

/** The version of the app's interface this UI speaks. */
const VERSION = '1';
const COMMANDS = `/__coversync-app/v${VERSION}/`;

/** Only once `hello` has said the app is there: in a browser the path would reach the server. */
async function command<T>(name: string, args: Record<string, unknown> = {}): Promise<T> {
	const res = await fetch(COMMANDS + name, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify(args),
		cache: 'no-store'
	});
	if (!res.ok) throw new Error(`${name}: ${res.status}`);
	return res.json();
}

class DesktopApp {
	#features = $state<ReadonlySet<string>>(new Set());
	#asking: Promise<void> | undefined;
	/** The theme the app keeps, once one has been picked. */
	theme: string | null = null;

	/** False in a browser, and until the app has answered. */
	has(feature: AppFeature) {
		return this.#features.has(feature);
	}

	/**
	 * Find the app and ask what it offers, once: later calls get the same answer,
	 * or ask again if there was none (the server was down).
	 */
	detect(): Promise<void> {
		this.#asking ??= this.#ask().catch(() => {
			this.#asking = undefined;
		});
		return this.#asking;
	}

	/**
	 * Show the app's own settings over this page (where this computer's copy of
	 * the Library is kept, say). Only in an app that lists `settings`.
	 */
	async openSettings(): Promise<void> {
		await command('open-settings');
	}

	/** Give the app the theme to keep, and to draw its own menus and pages in. Only in an app that lists `theme`. */
	async setTheme(theme: string): Promise<void> {
		this.theme = theme;
		await command('set-theme', { theme });
	}

	async #ask() {
		const { app } = await hello();
		const speaks = app?.split(',').some((version) => version.trim() === VERSION);
		if (!speaks) return;
		const answer = await command<{ features?: unknown; theme?: string | null }>('capabilities');
		const features = Array.isArray(answer.features) ? answer.features : [];
		this.theme = answer.theme ?? null;
		this.#features = new Set(features.filter((feature) => typeof feature === 'string'));
	}
}

export const desktopApp = new DesktopApp();
