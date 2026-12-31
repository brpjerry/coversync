// The album grid's layout, shared with the Appearance screen's cover size
// preview so it shows the cards exactly as the grid will.

/** The grid stops widening here and centres instead. */
export const GRID_MAX_WIDTH = 1800;
/** Below this grid width cards and gaps shrink to suit a phone. */
const NARROW = 560;
/** Phones show covers this much of the chosen size. */
const NARROW_SCALE = 0.8;

export interface GridLayout {
	colGap: number;
	rowGap: number;
	/** The chosen cover size as applied at this width. */
	minWidth: number;
	cols: number;
	/** Each card's width: the minimum, stretched so the row fills the grid. */
	cellWidth: number;
}

/** Lay out cards at least `size` px wide across a grid `width` px wide. */
export function gridLayout(width: number, size: number): GridLayout {
	const narrow = width < NARROW;
	const colGap = narrow ? 14 : 22;
	const rowGap = narrow ? 22 : 30;
	const minWidth = Math.round(narrow ? size * NARROW_SCALE : size);
	const cols = Math.max(1, Math.floor((width + colGap) / (minWidth + colGap)));
	const cellWidth = Math.max(0, (width - colGap * (cols - 1)) / cols);
	return { colGap, rowGap, minWidth, cols, cellWidth };
}

/** Rows of the grid, `first` to `last`; none if `last` is the smaller. */
export interface Rows {
	first: number;
	last: number;
}

export const sameRows = (a: Rows, b: Rows) => a.first === b.first && a.last === b.last;

/**
 * The rows `built` so far and those `seen` on screen; only the latter if there's a gap between the
 * two, as after a jump down the list.
 */
export function withSeen(built: Rows, seen: Rows): Rows {
	if (built.last < seen.first || built.first > seen.last) return seen;
	return {
		first: Math.min(built.first, seen.first),
		last: Math.max(built.last, seen.last)
	};
}

/**
 * The rows to have after `built`, on the way to `spare` more than are `seen` on each side, of
 * `count`. They come one per side and frame, and only in a frame that had none to build for the
 * screen, so a slow computer can keep up with a fast scroll. Without `grow`, none come but the seen.
 */
export function nextRows(built: Rows, seen: Rows, spare: number, count: number, grow = true): Rows {
	const { first, last } = withSeen(built, seen);
	const more = grow && sameRows({ first, last }, built) ? 1 : 0;
	return {
		first: Math.max(0, seen.first - spare, first - more),
		last: Math.min(count - 1, seen.last + spare, last + more)
	};
}
