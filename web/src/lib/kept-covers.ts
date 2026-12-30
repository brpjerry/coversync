// Covers the grid has shown, held here so that the browser keeps them in
// memory: a card scrolled out of view is removed, and its cover would go with
// it and fade in again when the card comes back.

/** Some 30 screens of them. */
const LIMIT = 500;

const kept = new Map<string, HTMLImageElement>();

/** Keep the loaded cover at `url`. Says whether it was kept already. */
export function keepCover(url: string): boolean {
	const had = kept.get(url);
	const img = had ?? new Image();
	if (!had) img.src = url;
	// To the end: those shown longest ago go first.
	kept.delete(url);
	kept.set(url, img);
	if (kept.size > LIMIT) kept.delete(kept.keys().next().value!);
	return !!had;
}
