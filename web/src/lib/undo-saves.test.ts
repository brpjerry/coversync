import { afterEach, expect, it, vi } from 'vitest';

const shown: string[] = [];
vi.mock('./toast.svelte', () => ({ toast: (text: string) => shown.push(text), dismiss: () => {} }));

const { undoSaves } = await import('./undo-saves');

afterEach(() => vi.unstubAllGlobals());

/** Once begun, an undo goes on without its request. */
// Bugs caught: 0, False positives: 0
it('says an undo that lost its connection may still finish', async () => {
	const answers = [
		() => Promise.reject(new TypeError('Failed to fetch')),
		() => Promise.resolve(new Response('', { status: 504 })),
		() => Promise.resolve(new Response('{"error":"Nothing to undo."}', { status: 404 }))
	];
	const said = [/may still finish/, /may still finish/, /^Nothing to undo\.$/];
	for (const [i, answer] of answers.entries()) {
		vi.stubGlobal('fetch', answer);
		shown.length = 0;
		await undoSaves([1]);
		expect(shown.at(-1)).toMatch(said[i]);
	}
});
