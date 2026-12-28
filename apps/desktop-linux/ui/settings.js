// The app's settings page: what's kept on this computer, not on the server. The window shows it
// over the page it was opened from, which stays as it is. So far it holds the sync settings:
// whether the sync agent runs, and the folder the copy of the Library is kept in.

// The app's commands (see bridge.js).
import { invoke } from './bridge.js';

const $ = (id) => document.getElementById(id);
const notice = $('notice');
const failed = $('failed');
const folder = $('folder');
const chooseButton = $('choose');
const server = $('server');
const toggle = $('toggle');
const status = $('status');
const busy = $('busy');

/** How often the agent's status is read while the page is up. */
const REFRESH_MS = 2000;
/**
 * How long the controls stay still after the page comes up. A server's page can open it at any
 * moment (that's its one command): a click meant for that page mustn't land on a switch here.
 */
const SETTLE_MS = 600;

// Whether a command is under way. A read of the settings that's answered meanwhile isn't shown.
let working = false;

/** A server's address without its scheme, as people say it. */
const plain = (url) => url.replace(/^https?:\/\//, '').replace(/\/$/, '');

/**
 * Shows `overview`, the app's `Overview` (crates/coversync-desktop-core/src/sync.rs).
 * Everything is set as text: nothing here is markup.
 */
function show(overview) {
	folder.textContent = overview.folder ?? 'Not chosen';
	const elsewhere =
		overview.on && overview.syncs_with && overview.server && overview.syncs_with !== overview.server;
	server.textContent = elsewhere
		? `Currently syncing with ${plain(overview.syncs_with)}. Enabling here switches to ${plain(overview.server)}.`
		: overview.server
			? plain(overview.server)
			: overview.syncs_with
				? plain(overview.syncs_with)
				: 'No server connected';
	// On, for this page, is on with the server the window shows.
	const on = overview.on && !elsewhere;
	toggle.setAttribute('aria-checked', String(on));

	// What stands in the way of turning it on, most basic first.
	let blocked = null;
	if (!overview.installed)
		blocked = "The sync agent isn't installed. Install the coversync-agent package.";
	else if (overview.unpaired)
		blocked =
			"The server rejected this device's token and sync has stopped. Pair again from Add device in the server's Sync setup, then re-enable sync.";
	else if (!on && overview.server && !overview.paired)
		blocked =
			"This device isn't paired with the server. Pair it from Add device in the server's Sync setup.";
	notice.hidden = blocked === null;
	notice.textContent = blocked ?? '';

	const ready =
		overview.installed &&
		(on || (overview.server && overview.paired && overview.folder));
	toggle.disabled = !ready;
	chooseButton.disabled = false;
	if (on && overview.running) status.textContent = overview.status || 'Starting.';
	else if (on)
		status.textContent = overview.unpaired ? '' : 'Sync is enabled, but the agent is not running.';
	else if (elsewhere) status.textContent = overview.status;
	else if (!overview.server) status.textContent = 'Connect to a server to enable sync.';
	else if (!overview.folder) status.textContent = 'Choose a folder to enable sync.';
	else status.textContent = 'Sync is off.';
}

/**
 * Says in `box` what went wrong: `problem` is the app's `Problem`. What was asked for has a box of
 * its own, `failed`, which stays until something else is asked for. The other, `notice`, is
 * replaced by the next read of the settings that works.
 */
function fail(box, problem) {
	box.hidden = false;
	box.textContent = [problem.title, problem.message].filter(Boolean).join(': ');
}

/** Reads the settings and shows them. */
async function read() {
	try {
		const overview = await invoke('settings');
		if (!working) show(overview);
	} catch (problem) {
		if (!working) fail(notice, problem);
	}
}

/** Runs a command that answers with the overview, keeping the controls still meanwhile. */
async function run(cmd, args, doing) {
	working = true;
	failed.hidden = true;
	toggle.disabled = chooseButton.disabled = true;
	busy.hidden = false;
	busy.textContent = doing;
	let overview = null;
	try {
		overview = await invoke(cmd, args);
	} catch (problem) {
		fail(failed, problem);
	}
	working = false;
	busy.hidden = true;
	if (overview) show(overview);
	else read();
}

toggle.addEventListener('click', () => {
	const on = toggle.getAttribute('aria-checked') !== 'true';
	run('sync_turn', { on }, on ? 'Enabling sync…' : 'Disabling sync…');
});
chooseButton.addEventListener('click', () => run('sync_choose_folder', {}, 'Choosing folder…'));
$('close').addEventListener('click', () => invoke('close_settings'));

// What there is to see shows at once; only the controls wait.
setTimeout(() => (document.querySelector('main').inert = false), SETTLE_MS);
read();
setInterval(read, REFRESH_MS);
