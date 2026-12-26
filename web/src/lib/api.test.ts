import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, serverAddress } from './api';

const LOST = 'Lost connection to coversyncd.';
const answer = (how: () => Promise<Response>) => vi.stubGlobal('fetch', vi.fn(how));
const json = (status: number, body: string) =>
	Promise.resolve(new Response(body, { status, headers: { 'content-type': 'application/json' } }));

describe('a request that fails', () => {
	afterEach(() => vi.unstubAllGlobals());

	/** Screens show an error's own message, so it can't be a browser's or an empty one. */
	// Bugs caught: 0, False positives: 0
	it('says the connection was lost when no answer came', async () => {
		answer(() => Promise.reject(new TypeError('Failed to fetch')));
		await expect(api.status()).rejects.toMatchObject({ message: LOST, status: 0, answered: false });
		await expect(serverAddress()).rejects.toMatchObject({ message: LOST });
		// The connection dropped part way through the answer.
		answer(() => json(200, '{"phase":'));
		await expect(api.status()).rejects.toMatchObject({ message: LOST, answered: false });
		// A proxy that got none; over HTTP/2 there's no status text either.
		for (const status of [502, 504]) {
			answer(() => json(status, ''));
			await expect(api.status()).rejects.toMatchObject({ message: LOST, status, answered: false });
		}
	});

	// Bugs caught: 0, False positives: 0
	it("shows coversyncd's own words, and always some", async () => {
		answer(() => json(409, '{"error":"A scan is running."}'));
		await expect(api.status()).rejects.toMatchObject({
			message: 'A scan is running.',
			status: 409,
			answered: true
		});
		// The desktop app's proxy says why it can't reach the server.
		answer(() => json(502, '{"error":"The connection was refused."}'));
		await expect(api.status()).rejects.toMatchObject({
			message: 'The connection was refused.',
			answered: false
		});
		answer(() => json(503, ''));
		await expect(api.status()).rejects.toMatchObject({ message: /503/, answered: true });
	});
});
