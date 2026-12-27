// How the app's own pages reach the app: each command is a POST to the pages' own origin, which a
// server's pages can't reach (../src/bridge.rs).

/** Runs the app's command `cmd`; throws the app's `Problem` (crates/coversync-desktop-core). */
export async function invoke(cmd, args = {}) {
	const response = await fetch('/__bridge', { method: 'POST', body: JSON.stringify({ cmd, args }) });
	const { ok, value, error } = await response.json();
	if (!ok) throw error;
	return value;
}
