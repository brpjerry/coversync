// "Are you sure?" in the app's own dialog (see Ask.svelte), one question at a time.

export interface Question {
	title: string;
	text: string;
	/** What the button that says yes reads. */
	action: string;
	/** Yes loses something: its button is red. */
	danger?: boolean;
	/** Whether what it asks about is still there. Once it isn't, the answer is no. */
	still?: () => boolean;
}

class Asking {
	/** The question on screen, with what ends it. */
	question = $state.raw<(Question & { answer: (yes: boolean) => void }) | null>(null);
}
export const asking = new Asking();

/**
 * Ask, and wait for the answer. It's no while another question is up. An Escape that
 * asks needs preventDefault(), or the browser closes the new dialog with it.
 */
export function ask(question: Question): Promise<boolean> {
	if (asking.question) return Promise.resolve(false);
	return new Promise((resolve) => {
		const asked = {
			...question,
			answer(yes: boolean) {
				if (asking.question === asked) asking.question = null;
				resolve(yes);
			}
		};
		asking.question = asked;
	});
}

export const discardTagEdits = () =>
	ask({
		title: 'Discard tag changes?',
		text: "They haven't been saved.",
		action: 'Discard',
		danger: true
	});
