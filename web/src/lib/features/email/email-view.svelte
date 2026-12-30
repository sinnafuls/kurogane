<!-- How the panel sends email, for admins. -->
<script lang="ts">
	import { branding } from '#lib/branding.svelte.js';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { EmailApi, EmailSettings } from '#lib/api/admin.js';
	import type { Failure } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';

	let { api }: { api: EmailApi } = $props();

	const empty = {
		host: '',
		port: '587',
		security: 'starttls',
		username: '',
		password: '',
		from_address: '',
		from_name: branding.name
	};

	let settings = $state.raw<EmailSettings>();
	let failure = $state.raw<Failure>();
	let form = $state({ ...empty });
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let saving = $state(false);
	let testing = $state(false);
	let tested = $state.raw<{ ok: boolean; text: string }>();
	let confirming = $state(false);
	let formElement = $state<HTMLFormElement | null>(null);

	let request: AbortController | undefined;

	function show(next: EmailSettings) {
		settings = next;
		form = next.host
			? {
					host: next.host,
					port: String(next.port ?? ''),
					security: next.security ?? 'starttls',
					username: next.username ?? '',
					password: '',
					from_address: next.from_address ?? '',
					from_name: next.from_name ?? ''
				}
			: { ...empty };
	}

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.get(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) show(result.data);
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	const signsIn = $derived(form.security !== 'off');
	const moved = $derived(
		!!settings?.host &&
			(form.host.trim() !== settings.host ||
				form.port.trim() !== String(settings.port) ||
				form.security !== settings.security ||
				form.username.trim() !== (settings.username ?? ''))
	);

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		const port = Number(form.port.trim());
		const username = signsIn ? form.username.trim() : '';
		const wrong: Record<string, string> = {};
		for (const field of ['host', 'from_address', 'from_name'] as const) {
			if (!form[field].trim()) wrong[field] = 'Fill this in.';
		}
		if (!Number.isInteger(port) || port < 1 || port > 65535) wrong.port = 'A port from 1 to 65535.';
		if (username && !form.password && (moved || !settings?.password_set)) {
			wrong.password = moved ? 'Enter it again for these settings.' : 'Enter the password.';
		}
		errors = wrong;
		message = '';
		if (Object.keys(wrong).length === 0) {
			saving = true;
			const result = await api.set({
				host: form.host.trim(),
				port,
				security: form.security,
				username: username || null,
				password: username && form.password ? form.password : undefined,
				from_address: form.from_address.trim(),
				from_name: form.from_name.trim()
			});
			saving = false;
			if (result.ok) {
				tested = undefined;
				show(result.data);
				toast('Email settings saved');
				return;
			}
			errors = result.fields;
			message = result.message;
			attempt += 1;
		}
		queueMicrotask(() => formElement?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
	}

	async function test() {
		testing = true;
		tested = undefined;
		const result = await api.test();
		testing = false;
		tested = !result.ok
			? { ok: false, text: result.message }
			: result.data.ok
				? { ok: true, text: 'The test letter was handed to the mail server.' }
				: { ok: false, text: result.data.problem ?? 'It did not work.' };
	}
</script>

<PageHeader
	title="Email"
	description="The mail server that invites and password reset links are sent through."
/>

<LoadState what="email settings" {failure} loading={!settings} onRetry={load}>
	<p class="text-[13px] text-text-secondary">
		{settings?.enabled ? 'Email is on.' : 'Email is off. Links are copied and sent by hand.'}
	</p>
	<form
		bind:this={formElement}
		novalidate
		onsubmit={save}
		class="flex max-w-[560px] flex-col gap-4"
	>
		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}
		<div class="grid gap-4 sm:grid-cols-[1fr_7rem]">
			<TextField label="Mail server" mono bind:value={form.host} error={errors.host} />
			<TextField label="Port" type="number" bind:value={form.port} error={errors.port} />
		</div>
		<SelectField label="Security" bind:value={form.security} error={errors.security}>
			<option value="tls">TLS</option>
			<option value="starttls">STARTTLS</option>
			<option value="off">Off, no encryption and no sign-in</option>
		</SelectField>
		<div class="grid gap-4 sm:grid-cols-2">
			<TextField
				label="Username (optional)"
				mono
				bind:value={form.username}
				error={errors.username}
				disabled={!signsIn}
			/>
			<TextField
				label="Password"
				type="password"
				bind:value={form.password}
				error={errors.password}
				disabled={!signsIn}
				hint={!settings?.password_set
					? 'Stored encrypted, never shown.'
					: moved
						? 'Enter it again.'
						: 'Set. Empty keeps it.'}
			/>
		</div>
		<div class="grid gap-4 sm:grid-cols-2">
			<TextField
				label="Sender address"
				mono
				bind:value={form.from_address}
				error={errors.from_address}
			/>
			<TextField label="Sender name" bind:value={form.from_name} error={errors.from_name} />
		</div>
		<div class="flex flex-wrap gap-2">
			<Button type="submit" loading={saving}>Save</Button>
			{#if settings?.enabled}
				<Button variant="secondary" loading={testing} onclick={test}>Send a test letter</Button>
				<Button variant="destructive" onclick={() => (confirming = true)}>Turn email off</Button>
			{/if}
		</div>
		<p
			role="status"
			class={['text-[13px] wrap-anywhere', tested?.ok ? 'text-running' : 'text-danger']}
		>
			{#if testing}
				<span class="text-text-secondary">Sending…</span>
			{:else if tested}
				<UntrustedText text={tested.text} />
			{/if}
		</p>
		{#if settings?.enabled}
			<p class="text-[13px] text-text-secondary">
				The test letter goes to the address of your own account, with the saved settings.
			</p>
		{/if}
	</form>
</LoadState>

<ConfirmDialog
	bind:open={confirming}
	title="Turn email off?"
	description="The panel stops sending email and forgets these settings and the password."
	action="Turn off"
	run={() => api.remove()}
	onDone={() => {
		tested = undefined;
		errors = {};
		message = '';
		show({ enabled: false });
		toast('Email turned off');
	}}
/>
