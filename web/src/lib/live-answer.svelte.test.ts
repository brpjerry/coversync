// @vitest-environment jsdom
import { flushSync } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LiveAnswer } from './live-answer.svelte';
import { session } from './session.svelte';

vi.mock('./session.svelte', () => ({
	session: new (class {
		generation = $state(0);
	})()
}));

let typed = $state('');
/** What was asked, each answered when the test says. */
let asked: { text: string; answer: (a: string) => void; fail: (e: Error) => void }[];
let live: LiveAnswer<string>;
let stop: () => void;

beforeEach(() => {
	vi.useFakeTimers();
	typed = '';
	asked = [];
	stop = $effect.root(() => {
		live = new LiveAnswer(() => {
			const text = typed;
			return text
				? () => new Promise((answer, fail) => asked.push({ text, answer, fail }))
				: undefined;
		});
	});
	flushSync();
});
afterEach(() => {
	stop();
	vi.useRealTimers();
});

async function type(text: string) {
	typed = text;
	flushSync();
	await vi.advanceTimersByTimeAsync(300);
}
/** Let promise callbacks run. */
const settle = () => vi.advanceTimersByTimeAsync(0);

// Bugs caught: 0, False positives: 0
it('asks once typing pauses, and only about something', async () => {
	expect(live.busy).toBe(false);
	typed = 'a';
	flushSync();
	expect(live.busy).toBe(true);
	await vi.advanceTimersByTimeAsync(200);
	await type('ab');
	expect(asked.map((a) => a.text)).toEqual(['ab']);
	asked[0].answer('AB');
	await settle();
	expect(live).toMatchObject({ value: 'AB', busy: false });
	await type('');
	expect(live.busy).toBe(false);
	expect(asked).toHaveLength(1);
});

// Bugs caught: 0, False positives: 0
it('does not replace a newer answer with a slow older one', async () => {
	await type('old');
	await type('new');
	asked[1].answer('NEW');
	await settle();
	asked[0].answer('OLD');
	await settle();
	expect(live).toMatchObject({ value: 'NEW', error: null, busy: false });

	await type('older');
	await type('');
	asked[2].fail(new Error('Down'));
	await settle();
	expect(live).toMatchObject({ value: 'NEW', error: null, busy: false });
});

// Bugs caught: 0, False positives: 0
it('keeps the last answer after an error, and asks again after signing in', async () => {
	await type('a');
	asked[0].answer('A');
	await settle();
	await type('b');
	asked[1].fail(new Error('Signed out'));
	await settle();
	expect(live).toMatchObject({ value: 'A', error: 'Signed out', busy: false });

	session.generation++;
	flushSync();
	expect(live).toMatchObject({ value: 'A', error: null, busy: true });
	await vi.advanceTimersByTimeAsync(300);
	expect(asked[2].text).toBe('b');
});
