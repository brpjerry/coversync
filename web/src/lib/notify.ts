// The desktop's notifications, for what finishes while the window is in the
// background. Only in the desktop app, which leaves out those sent while its
// window has the focus. A browser sends and asks nothing.

import { desktopApp } from './desktop.svelte';

/** Another with the same `tag` takes this one's place. Clicking it brings the app's window up. */
export async function notify(title: string, body: string, tag: string) {
	// The app answers at once: there is no prompt.
	if (!desktopApp.has('notify') || (await Notification.requestPermission()) !== 'granted') return;
	const shown = new Notification(title, { body, tag });
	shown.onclick = () => shown.close();
}
