<script lang="ts">
	import { onDestroy } from 'svelte';
	import { fade, fly } from 'svelte/transition';
	import { cubicOut } from 'svelte/easing';
	import X from '@lucide/svelte/icons/x';
	import Smartphone from '@lucide/svelte/icons/smartphone';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Copy from '@lucide/svelte/icons/copy';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import {
		api,
		ApiError,
		type Device,
		type NewPairing,
		type PairingStatus,
		type Scope,
		serverAddress
	} from '#lib/api.ts';
	import { devices, platformName, SCOPES } from '#lib/devices.svelte.ts';
	import { session } from '#lib/session.svelte.ts';
	import { toast } from '#lib/toast.svelte.ts';
	import Listbox from './Listbox.svelte';
	import QrCode from './QrCode.svelte';

	interface Props {
		onclose: () => void;
	}
	let { onclose }: Props = $props();

	let name = $state('');
	let scope = $state<Scope>('manage');
	let replacing = $state(false);
	let replace = $state<number | null>(null);

	let busy = $state(false);
	let error = $state<string | null>(null);
	let pairing = $state<NewPairing | null>(null);
	/** `removed` is this dialog's own: the device it paired was removed here. */
	let status = $state<PairingStatus | { state: 'removed' } | null>(null);

	/** The address devices reach coversync at. */
	let server = $state('');
	let serverUrl = $derived(new URL(server));
	/** Only apps on this computer can reach coversync at this address. */
	let loopback = $derived(['localhost', '127.0.0.1', '[::1]'].includes(serverUrl.hostname));
	/** Devices given this address would pair over plain http, which the server refuses. */
	let insecure = $derived(serverUrl.protocol === 'http:' && !loopback && !pairing?.allow_http);
	let link = $derived(
		pairing ? `coversync://pair?server=${encodeURIComponent(server)}&code=${pairing.code}` : ''
	);
	let shown = $derived(pairing ? `${pairing.code.slice(0, 4)}-${pairing.code.slice(4)}` : '');
	let paired = $derived(status?.state === 'paired' ? status.device : null);

	function pick(id: number | null) {
		replace = id;
		const d = devices.list.find((x) => x.id === id);
		// Keeps what it had, unless changed here.
		if (d) {
			name = d.name;
			scope = d.scope;
		}
	}

	let timer: ReturnType<typeof setTimeout> | undefined;
	let closed = false;

	async function start() {
		if (busy) return;
		busy = true;
		error = null;
		try {
			// The code goes with the server's address, so it has to be known.
			server = await serverAddress();
			pairing = await api.newPairing(name, scope, replacing ? replace : null);
			// Closed meanwhile: nobody would see this code.
			if (closed) return drop();
			status = { state: 'waiting', expires_in: pairing.expires_in };
			timer = setTimeout(poll, 1000, pairing.id);
		} catch (e) {
			error = (e as Error).message;
		} finally {
			busy = false;
		}
	}

	/** Has a device used the code? */
	async function poll(id: string) {
		// Signed out meanwhile: wait for the login view.
		if (session.state !== 'out') {
			try {
				status = await api.pairing(id);
			} catch (e) {
				if (e instanceof ApiError && e.status === 404) status = { state: 'expired' };
			}
		}
		if (closed) return;
		if (status?.state === 'waiting') timer = setTimeout(poll, 1000, id);
		else if (status?.state === 'paired') devices.load();
	}

	/** The code stops working, if unused, and nothing more is asked about it. */
	function drop() {
		closed = true;
		clearTimeout(timer);
		if (pairing) api.closePairing(pairing.id).catch(() => {});
	}

	async function copyLink() {
		try {
			await navigator.clipboard.writeText(link);
			toast('Pairing link copied', 'success');
		} catch {
			toast("Couldn't copy the link. Enter the address and code instead.", 'error');
		}
	}

	async function removePaired() {
		if (!paired || !(await devices.remove(paired.id))) return;
		// Another code is for a new device: this one can't be replaced any more.
		replacing = false;
		replace = null;
		status = { state: 'removed' };
	}

	/** What had focus before the dialog opened (Add device), to give it back. */
	const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
	/** Each step moves focus to a control it has: the one it leaves is gone. */
	const focus = (el: HTMLElement) => el.focus({ preventScroll: true });

	// Leaving the page closes the dialog, so a page restored from the
	// back-forward cache doesn't show a code that no longer works.
	function onpagehide() {
		drop();
		onclose();
	}
	onDestroy(() => {
		drop();
		if (opener?.isConnected) focus(opener);
	});

	const ended: Record<string, string> = {
		expired: 'This code has expired. Codes are valid for 10 minutes.',
		cancelled: 'Canceled because a device sent it over unencrypted HTTP.',
		removed: 'The device was removed.',
		failed: "Couldn't issue device token. Check coversyncd logs for details."
	};
	let endedWhy = $derived(ended[status?.state ?? 'expired']);
	const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
	const describe = (d: Device) =>
		[
			d.platform && platformName(d.platform),
			d.app_version && `app ${d.app_version}`,
			d.hostname,
			d.last_ip
		].filter(Boolean);
</script>

<svelte:window {onpagehide} />

<div
	class="scrim"
	role="presentation"
	onclick={(e) => e.target === e.currentTarget && onclose()}
	onkeydown={(e) => {
		if (e.key !== 'Escape') return;
		// The page's own Escape leaves Sync setup.
		e.stopPropagation();
		onclose();
	}}
	transition:fade={{ duration: 200 }}
>
	<div
		class="dialog"
		role="dialog"
		tabindex="-1"
		aria-modal="true"
		aria-labelledby="add-device-title"
		transition:fly={{ y: 24, duration: 360, easing: cubicOut }}
	>
		<header class="head">
			<span class="card-icon"><Smartphone size={20} /></span>
			<h2 id="add-device-title">Add device</h2>
			<button class="icon-btn close" onclick={onclose} aria-label="Close">
				<X size={19} />
			</button>
		</header>

		{#if !status}
			<form
				class="body form"
				onsubmit={(e) => {
					e.preventDefault();
					start();
				}}
			>
				<label class="field">
					<span class="label">Name</span>
					<input
						class="input"
						{@attach focus}
						bind:value={name}
						placeholder="Pixel 8"
						maxlength="64"
						autocomplete="off"
						spellcheck="false"
					/>
				</label>

				<fieldset class="scopes">
					<legend class="label">Permissions</legend>
					{#each Object.entries(SCOPES) as [id, s] (id)}
						<label class={['choice', { on: scope === id }]}>
							<input type="radio" name="scope" value={id} bind:group={scope} />
							<span class="choice-title">{s.label}</span>
							<span class="choice-desc">{s.description}</span>
						</label>
					{/each}
				</fieldset>

				{#if devices.list.length}
					<div class="replace">
						<label class="check">
							<input
								type="checkbox"
								bind:checked={replacing}
								onchange={() => !replacing && (replace = null)}
							/>
							Replace an existing device
						</label>
						<p class="hint">Keeps the device's sync settings and revokes its old token.</p>
						{#if replacing}
							<div in:fade={{ duration: 150 }}>
								<Listbox
									label="Device to replace"
									value={replace}
									options={[
										{ value: null, label: 'Choose a device', disabled: true },
										...devices.list.map((d) => ({ value: d.id, label: d.name }))
									]}
									onchoose={pick}
								/>
							</div>
						{/if}
					</div>
				{/if}

				{#if error}<p class="error" role="alert"><CircleAlert size={15} /> {error}</p>{/if}

				<footer class="foot">
					<button type="button" class="btn" onclick={onclose}>Cancel</button>
					<button class="btn primary" disabled={!name.trim() || (replacing && replace === null)}>
						{#if busy}<span class="spin"><LoaderCircle size={15} /></span>{/if}
						Show code
					</button>
				</footer>
			</form>
		{:else if status.state === 'waiting'}
			<div class="body code-view" in:fade={{ duration: 200 }}>
				<div class="qr-box">
					<QrCode text={link} label="Pairing QR code for {name}" />
				</div>
				<div class="code-side">
					<p class="label">Pairing code</p>
					<p class="code tabular" aria-label="Pairing code {shown.split('').join(' ')}">
						{shown}
					</p>
					<p class={['expires tabular', { soon: status.expires_in < 60 }]}>
						Expires in {clock(status.expires_in)}
					</p>
					<ul class="steps">
						<li><b>Phone:</b> scan the QR code.</li>
						<li>
							<b>Computer:</b>
							{scope === 'manage'
								? 'enter the server address and code in the desktop app.'
								: 'the desktop app needs a code for Manage and sync.'}
						</li>
					</ul>
					<div class="server">
						<span class="label">Server address</span>
						<code>{server}</code>
					</div>
					<p class="waiting">
						<span class="spin"><LoaderCircle size={14} /></span>
						Waiting for {name} to pair…
					</p>
				</div>
				{#if insecure}
					<div class="warn-box wide" role="note">
						<TriangleAlert size={17} />
						<p>
							Devices can't pair over this <code>http://</code> address. Open coversync over
							<code>https://</code>, or allow HTTP pairing in Sync setup (only for encrypted
							networks).
						</p>
					</div>
				{:else if loopback}
					<div class="warn-box wide" role="note">
						<TriangleAlert size={17} />
						<p>
							This loopback address only works on this computer. To pair another device, open
							coversync using its network or <code>https://</code> address.
						</p>
					</div>
				{/if}
			</div>
			<footer class="foot">
				<button class="btn sm link-btn" onclick={copyLink} {@attach focus}>
					<Copy size={14} /> Copy link
				</button>
				<button class="btn" onclick={onclose}>Cancel</button>
			</footer>
		{:else if status.state === 'paired'}
			<div class="body result" in:fade={{ duration: 200 }}>
				<span class="result-icon"><CircleCheck size={34} strokeWidth={1.6} /></span>
				<h3>{paired?.name ?? name} is paired</h3>
				{#if paired}
					<p class="details">{describe(paired).join(' · ')}</p>
					<p class="not-you">
						Didn't request this?
						<button class="btn sm danger" onclick={removePaired} disabled={devices.busy[paired.id]}>
							Remove
						</button>
					</p>
					{#if replacing}
						<p>This also deletes the sync settings it took over.</p>
					{/if}
				{/if}
				{#if error}<p class="error" role="alert"><CircleAlert size={15} /> {error}</p>{/if}
			</div>
			<footer class="foot">
				<button class="btn primary" onclick={onclose} {@attach focus}>Done</button>
			</footer>
		{:else}
			<div class="body result" in:fade={{ duration: 200 }}>
				<span class="result-icon bad"><CircleAlert size={34} strokeWidth={1.6} /></span>
				<h3>No device paired</h3>
				<p>{endedWhy}</p>
				{#if error}<p class="error" role="alert"><CircleAlert size={15} /> {error}</p>{/if}
			</div>
			<footer class="foot">
				<button class="btn" onclick={onclose}>Close</button>
				<button class="btn primary new-code" onclick={start} {@attach focus}>
					{#if busy}<span class="spin"><LoaderCircle size={15} /></span>{:else}<RefreshCw
							size={15}
						/>{/if} New code
				</button>
			</footer>
		{/if}
	</div>
</div>

<style>
	.scrim {
		position: fixed;
		inset: 0;
		z-index: 45;
		display: grid;
		place-items: center;
		padding: 24px;
		background: rgb(0 0 0 / 0.5);
		backdrop-filter: blur(10px);
	}
	.dialog {
		width: min(620px, 100%);
		max-height: calc(100dvh - 48px);
		display: grid;
		grid-template-rows: auto minmax(0, 1fr) auto;
		border-radius: 24px;
		background: var(--bg-raised);
		border: 1px solid var(--border-strong);
		box-shadow: 0 40px 120px -30px rgb(0 0 0 / 0.75);
		overflow: hidden;
	}
	.head {
		display: flex;
		align-items: center;
		gap: 14px;
		padding: 18px 22px 16px;
		border-bottom: 1px solid var(--border);
	}
	h2 {
		flex: 1;
		margin: 0;
		font-size: 19px;
		letter-spacing: -0.01em;
	}
	.close {
		margin: -4px -6px 0 0;
	}
	.body {
		padding: 20px 22px;
		overflow: auto;
	}
	.form {
		display: grid;
		align-content: start;
		gap: 18px;
		padding-bottom: 0;
	}
	.label {
		display: block;
		margin: 0 0 8px;
		padding: 0;
		font-size: 12.5px;
		font-weight: 550;
		color: var(--text-2);
	}
	.replace {
		--listbox-height: 44px;
		--listbox-padding: 0 12px 0 14px;
		--listbox-radius: 12px;
		--listbox-font-size: 14.5px;
	}
	.field .input {
		height: 44px;
		padding: 0 14px;
		border-radius: 12px;
		font-size: 14.5px;
	}
	.scopes {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 10px;
		margin: 0;
		padding: 0;
		border: 0;
	}
	.scopes legend {
		grid-column: 1 / -1;
	}
	.replace {
		display: grid;
		gap: 8px;
	}
	.check {
		display: flex;
		align-items: center;
		gap: 9px;
		font-weight: 560;
		font-size: 14px;
		cursor: pointer;
	}
	.hint {
		margin: -4px 0 0 27px;
		font-size: 13px;
		color: var(--text-3);
	}
	.wide {
		grid-column: 1 / -1;
	}
	code {
		font-family: var(--mono);
		font-size: 0.92em;
	}
	.error {
		display: flex;
		align-items: center;
		gap: 6px;
		margin: 0;
		font-size: 13.5px;
		color: var(--danger);
	}
	.foot {
		display: flex;
		justify-content: flex-end;
		align-items: center;
		gap: 10px;
		padding: 16px 22px 20px;
	}
	.form .foot {
		margin: 0 -22px;
	}
	.link-btn {
		margin-right: auto;
	}

	.code-view {
		display: grid;
		grid-template-columns: 220px minmax(0, 1fr);
		gap: 18px 24px;
		align-items: start;
	}
	.qr-box {
		padding: 6px;
		border-radius: 18px;
		background: #fff;
		box-shadow: 0 10px 30px -14px rgb(0 0 0 / 0.6);
	}
	.code {
		margin: 0;
		font-family: var(--mono);
		font-size: 34px;
		font-weight: 650;
		letter-spacing: 0.08em;
		color: var(--text);
		user-select: all;
	}
	.expires {
		margin: 2px 0 14px;
		font-size: 13px;
		color: var(--text-3);
	}
	.expires.soon {
		color: var(--warn);
	}
	.steps {
		display: grid;
		gap: 4px;
		margin: 0 0 14px;
		padding: 0;
		list-style: none;
		font-size: 13.5px;
		color: var(--text-2);
	}
	.steps b {
		font-weight: 600;
		color: var(--text);
	}
	.server {
		margin-bottom: 14px;
	}
	.server .label {
		margin-bottom: 4px;
	}
	.server code {
		display: block;
		padding: 8px 10px;
		border-radius: 10px;
		background: var(--surface);
		border: 1px solid var(--border);
		font-size: 13px;
		overflow-wrap: anywhere;
		user-select: all;
	}
	.waiting {
		display: flex;
		align-items: center;
		gap: 7px;
		margin: 0;
		font-size: 13px;
		color: var(--text-3);
	}

	.result {
		display: grid;
		align-content: start;
		justify-items: center;
		gap: 6px;
		padding: 28px 30px 8px;
		text-align: center;
	}
	.result-icon {
		color: var(--success);
	}
	.result-icon.bad {
		color: var(--danger);
	}
	h3 {
		margin: 6px 0 0;
		font-size: 19px;
		letter-spacing: -0.01em;
	}
	.result p {
		margin: 0;
		color: var(--text-2);
		font-size: 14px;
		max-width: 44ch;
	}
	.details {
		font-variant-numeric: tabular-nums;
	}
	.result .error {
		margin-top: 10px;
		color: var(--danger);
	}
	.not-you {
		display: flex;
		align-items: center;
		gap: 10px;
		margin-top: 10px !important;
	}

	@media (max-width: 640px) {
		.scrim {
			padding: 0;
		}
		.dialog {
			max-height: 100dvh;
			height: 100dvh;
			border-radius: 0;
		}
		.scopes,
		.code-view {
			grid-template-columns: 1fr;
		}
		.qr-box {
			width: min(260px, 100%);
			justify-self: center;
		}
	}
</style>
