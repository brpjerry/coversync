// Undoing tag saves and moves to fit the folder structure, from the toast
// that says what they did or an album's page.

import { api, ApiError } from './api';
import { count } from './format';
import { dismiss, toast, type ToastAction } from './toast.svelte';

/** A toast's Undo, for these saves; none when there's nothing to undo. */
export function undoAction(saves: (number | null | undefined)[]): ToastAction | undefined {
	const ids = saves.filter((id) => id != null);
	if (ids.length) return { label: 'Undo', run: () => void undoSaves(ids) };
}

/**
 * Undo these saves, and say how it went. The albums' pages follow by the
 * daemon's notices, as for changes made elsewhere.
 */
export async function undoSaves(saves: number[]): Promise<void> {
	const files = (n: number) => `${count(n)} ${n === 1 ? 'file' : 'files'}`;
	const working = toast('Undoing…', 'progress', 0);
	try {
		const { undone, failed } = await api.undoSaves(saves);
		const sum = (pick: (u: (typeof undone)[number]) => number) =>
			undone.reduce((n, u) => n + pick(u), 0);
		const [written, moved] = [sum((u) => u.files_written), sum((u) => u.files_moved)];
		const parts = [];
		if (written) parts.push(`restored tags in ${files(written)}`);
		if (moved) parts.push(`moved ${files(moved)} back`);
		if (parts.length) toast(`Undone: ${parts.join(' and ')}`, 'success', 5000);
		const problems = [...undone.flatMap((u) => u.warning ?? []), ...failed.map((f) => f.error)];
		if (problems.length)
			toast(
				problems.length === 1
					? problems[0]
					: `${count(problems.length)} albums weren't fully undone. The first: ${problems[0]}`,
				'error',
				12000
			);
	} catch (e) {
		// Once begun, the undo goes on without its request, which a proxy on the
		// way may give up on, too.
		const answered = e instanceof ApiError && e.status !== 502 && e.status !== 504;
		toast(answered ? e.message : 'Lost the connection. The undo may still finish.', 'error', 8000);
	} finally {
		dismiss(working);
	}
}
