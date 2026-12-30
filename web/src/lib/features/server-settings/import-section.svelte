<!--
	Replacing a server's files with those of a directory on another host, over SFTP. The host
	key is confirmed before the password is sent, and the password is kept only until then.
-->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import type { Server } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { stamp } from '#lib/features/audit/describe.js';
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import type { SettingsApi } from './api.js';
	import { under, type JobWatch } from './job-watch.svelte.js';
	import SettingsSection from './settings-section.svelte';

	interface Props {
		api: SettingsApi;
		server: Server;
		/** The server's newest job, which the page follows. */
		watch: JobWatch;
	}

	let { api, server, watch }: Props = $props();

	const uid = $props.id();

	const job = $derived(watch.job?.kind === 'import' ? watch.job : undefined);
	const ended = $derived(
		job?.finished_at ? stamp(Date.parse(job.finished_at), Date.now()) : undefined
	);
	/** Why nothing can be imported now. */
	const why = $derived(
		openChange(server.id)
			? 'Files cannot be imported while a change is under way.'
			: ['offline', 'crashed', 'install_failed'].includes(server.status.state)
				? undefined
				: 'Stop the server first. Files can be imported while it is off.'
	);

	let host = $state('');
	let port = $state('22');
	let username = $state('');
	let password = $state('');
	let directory = $state('/');
	let errors = $state<Record<string, string>>({});
	let problem = $state('');
	let pending = $state(false);

	/** The host that was asked for its key, and what it answered. */
	let checked = $state.raw<{ host: string; port: number; fingerprint: string }>();
	let confirming = $state(false);
	let confirmed = $state(false);
	let typed = $state('');
	let confirmErrors = $state<Record<string, string>>({});

	async function check(event: SubmitEvent) {
		event.preventDefault();
		if (pending || why) return;
		problem = '';
		errors = {};
		const number = Number(port.trim());
		if (!host.trim()) errors.host = 'Enter a name or an address.';
		if (!(/^\d+$/.test(port.trim()) && number >= 1 && number <= 65535)) {
			errors.port = 'A port from 1 to 65535.';
		}
		if (!username) errors.username = 'Enter the username.';
		if (!directory.startsWith('/')) errors.directory = 'A path that begins with a slash.';
		if (Object.keys(errors).length > 0) return;
		pending = true;
		const asked = { host: host.trim(), port: number };
		const result = await api.checkImport(asked.host, asked.port);
		pending = false;
		if (result.ok) {
			checked = { ...asked, fingerprint: result.data.fingerprint };
			confirmed = false;
			typed = '';
			confirming = true;
		} else if (Object.keys(result.fields).length > 0) errors = result.fields;
		else if (result.code !== 'unauthenticated') problem = result.message;
	}

	async function start() {
		if (!checked) return undefined;
		confirmErrors = {};
		if (!confirmed) confirmErrors.fingerprint = 'Confirm that this is the key of your server.';
		if (typed.trim() !== server.name) confirmErrors.name = 'That is not the name of this server.';
		if (Object.keys(confirmErrors).length > 0) return undefined;
		const sent = api.importFiles({
			...checked,
			username,
			password,
			directory,
			name: typed.trim()
		});
		password = '';
		const result = await sent;
		if (result.ok) watch.started(result.data.job);
		else errors = result.fields;
		return result;
	}

	async function cancel() {
		pending = true;
		const result = await api.cancelImport();
		pending = false;
		if (!result.ok && result.code !== 'unauthenticated') toast.error(result.message);
	}
</script>

<SettingsSection
	title="Import files over SFTP"
	description="Replaces all of this server's files with those of a directory on another host."
>
	{#if job && under(job)}
		<div class="flex flex-col gap-2 text-[13px]" role="status">
			<p id="{uid}-progress">Importing files, {job.progress ?? 0}% done.</p>
			<Progress value={job.progress ?? 0} aria-labelledby="{uid}-progress" />
			<p class="text-text-secondary">
				Nothing of this server changes until everything has arrived.
			</p>
			{#if watch.connection !== 'open'}
				<p class="text-warning">Reconnecting. The progress may be out of date.</p>
			{/if}
		</div>
		<div>
			<Button variant="secondary" loading={pending} onclick={cancel}>Cancel the import</Button>
		</div>
	{:else}
		{#if job?.status === 'failed'}
			<Alert.Root variant="destructive">
				<Alert.Title>The last import failed{ended ? ` on ${ended}` : ''}.</Alert.Title>
				<Alert.Description class="wrap-anywhere">
					<UntrustedText text={job.error ?? 'No reason was given.'} />
				</Alert.Description>
			</Alert.Root>
		{:else if job}
			<p class="text-[13px] text-text-secondary">
				Files were last imported{ended ? ` on ${ended}` : ''}.
			</p>
		{/if}
		{#if problem}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text wrap-anywhere">
					<UntrustedText text={problem} />
				</Alert.Description>
			</Alert.Root>
		{/if}
		<form novalidate onsubmit={check} class="flex flex-col items-start gap-3">
			<div class="grid w-full gap-3 sm:grid-cols-2">
				<TextField label="Host" mono bind:value={host} error={errors.host} />
				<TextField label="Port" type="number" mono bind:value={port} error={errors.port} />
				<TextField label="Username" mono bind:value={username} error={errors.username} />
				<TextField
					label="Password"
					type="password"
					mono
					bind:value={password}
					error={errors.password}
					maxlength={1024}
				/>
			</div>
			<TextField
				label="Directory"
				mono
				bind:value={directory}
				error={errors.directory}
				hint="The folder on that host whose contents become this server's files."
			/>
			{#if why}
				<p id="{uid}-why" class="text-[13px] text-text-secondary">{why}</p>
			{/if}
			<Button
				type="submit"
				variant="secondary"
				loading={pending}
				disabled={why !== undefined}
				aria-describedby={why ? `${uid}-why` : undefined}
			>
				Check host key
			</Button>
		</form>
	{/if}
</SettingsSection>

<FormDialog
	bind:open={confirming}
	bind:errors={confirmErrors}
	title="Replace all files of {visibleText(server.name)}?"
	description="Every file of this server is replaced by what is in that directory. This cannot be undone."
	action="Replace files"
	destructive
	submit={start}
>
	<div class="flex flex-col gap-1 text-[13px]">
		<p>{visibleText(checked?.host ?? '')} shows this host key:</p>
		<p class="rounded-md border border-border bg-well px-3 py-2 font-mono break-all">
			{visibleText(checked?.fingerprint ?? '')}
		</p>
	</div>
	<div class="flex flex-col gap-1">
		<label class="flex items-center gap-2 text-[13px] pointer-coarse:min-h-11">
			<Checkbox
				bind:checked={confirmed}
				aria-invalid={confirmErrors.fingerprint ? 'true' : undefined}
			/>
			This is the key of my server
		</label>
		{#if confirmErrors.fingerprint}
			<p class="text-[13px] text-danger">{confirmErrors.fingerprint}</p>
		{/if}
	</div>
	<TextField
		label="Type {visibleText(server.name)} to confirm"
		mono
		bind:value={typed}
		error={confirmErrors.name}
	/>
</FormDialog>
