<!--
	Makes an API key in two steps: what it may do, then the key itself. The key is shown once
	and is kept only while the dialog is open.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { AccountApi, ApiKey, CreateApiKey, KeyScope } from '#lib/api/accounts.js';
	import type { Permission, Server } from '#lib/api/panel.js';
	import PasswordField from '#lib/components/app/password-field.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import * as RadioGroup from '#lib/components/ui/radio-group/index.js';
	import * as Select from '#lib/components/ui/select/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import PermissionPicker from '#lib/features/permissions/permission-picker.svelte';
	import { ALL, FOR_MEMBERS } from '#lib/features/permissions/permissions.js';
	import CopyField from '#lib/features/sftp/copy-field.svelte';

	interface Props {
		open: boolean;
		api: Pick<AccountApi, 'createApiKey' | 'servers'>;
		/** Only an admin can make a key with admin access. */
		isAdmin: boolean;
		onCreated: (key: ApiKey) => void;
	}

	let { open = $bindable(false), api, isAdmin, onCreated }: Props = $props();

	const uid = $props.id();
	const MAX_ADDRESSES = 20;
	const MAX_SERVERS = 100;
	const DAY = 86_400_000;

	const lifetimes = [
		{ value: 'never', label: 'Never', days: 0 },
		{ value: '30', label: 'In 30 days', days: 30 },
		{ value: '90', label: 'In 90 days', days: 90 },
		{ value: '365', label: 'In 1 year', days: 365 }
	];

	type FieldName =
		'name' | 'permissions' | 'servers' | 'admin' | 'addresses' | 'expiry' | 'password';
	const none = (): Record<FieldName, string> => ({
		name: '',
		permissions: '',
		servers: '',
		admin: '',
		addresses: '',
		expiry: '',
		password: ''
	});

	let name = $state('');
	let permissions = $state<Permission[]>([]);
	let scopes = $state<KeyScope[]>([]);
	let scope = $state('all');
	let chosen = $state<string[]>([]);
	let admin = $state(false);
	let addresses = $state('');
	let lifetime = $state('never');
	let password = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state(none());
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let servers = $state.raw<Pick<Server, 'id' | 'name'>[]>();
	let serversFailed = $state('');
	let key = $state<string>();
	let keyName = $state('');

	let form = $state<HTMLFormElement | null>(null);
	let nameInput = $state<HTMLInputElement | null>(null);
	let passwordInput = $state<HTMLInputElement | null>(null);
	let keyHeading = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function loadServers() {
		request?.abort();
		const own = (request = new AbortController());
		servers = undefined;
		serversFailed = '';
		const result = await api.servers(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) servers = result.data;
		else serversFailed = result.message;
	}

	// Opening starts afresh; closing forgets the password and the key.
	$effect(() => {
		const opened = open;
		untrack(() => {
			name = '';
			permissions = [];
			scopes = [];
			scope = 'all';
			chosen = [];
			admin = false;
			addresses = '';
			lifetime = 'never';
			password = '';
			pending = false;
			message = '';
			fields = none();
			key = undefined;
			request?.abort();
			if (opened) void loadServers();
		});
	});

	// Deleting a server is for keys with admin access only.
	const offered = $derived(admin ? ALL : FOR_MEMBERS);

	function setAdmin(on: boolean) {
		admin = on;
		fields.admin = '';
		if (!on) permissions = permissions.filter((permission) => permission !== 'server.delete');
	}

	const ownScopes: { value: KeyScope; label: string }[] = [
		{ value: 'servers.create', label: 'Create servers of my own, within my budget' },
		{ value: 'servers.resize', label: 'Resize my own servers, within my budget' }
	];

	function toggleScope(value: KeyScope, on: boolean) {
		scopes = on ? [...scopes, value] : scopes.filter((other) => other !== value);
	}

	function toggleServer(id: string, on: boolean) {
		chosen = on ? [...chosen, id] : chosen.filter((other) => other !== id);
		fields.servers = '';
	}

	async function fail(text: string, known: Partial<Record<FieldName, string>>) {
		pending = false;
		message = text;
		fields = { ...none(), ...known };
		attempt += 1;
		await tick();
		if (known.name) nameInput?.focus();
		else if (known.password && Object.keys(known).length === 1) passwordInput?.focus();
		else form?.querySelector<HTMLElement>('[aria-invalid="true"], [data-invalid]')?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const allowed = addresses.split(/[\s,]+/).filter(Boolean);
		const known: Partial<Record<FieldName, string>> = {};
		if (!name.trim()) known.name = 'Give the key a name.';
		if (scope === 'some' && chosen.length === 0) known.servers = 'Choose at least one server.';
		if (scope === 'some' && chosen.length > MAX_SERVERS) {
			known.servers = `A key takes at most ${MAX_SERVERS} servers. Choose fewer, or every server.`;
		}
		if (allowed.length > MAX_ADDRESSES) {
			known.addresses = `A key takes at most ${MAX_ADDRESSES} addresses or ranges.`;
		}
		if (!password) known.password = 'Enter your password.';
		if (Object.keys(known).length > 0) {
			await fail('', known);
			return;
		}

		const days = lifetimes.find((option) => option.value === lifetime)?.days ?? 0;
		const body: CreateApiKey = {
			password,
			name: name.trim(),
			permissions,
			scopes,
			server_ids: scope === 'some' ? chosen : null,
			admin,
			allowed_ips: allowed,
			expires_at: days > 0 ? new Date(Date.now() + days * DAY).toISOString() : null
		};

		pending = true;
		const result = await api.createApiKey(body);
		if (!open) return;
		password = '';
		if (result.ok) {
			pending = false;
			message = '';
			keyName = result.data.api_key.name;
			key = result.data.key;
			onCreated(result.data.api_key);
			await tick();
			keyHeading?.focus();
			return;
		}

		const refused: Partial<Record<FieldName, string>> = {};
		const from = result.fields;
		if (from.name) refused.name = from.name;
		if (from.permissions) refused.permissions = from.permissions;
		if (from.server_ids) refused.servers = from.server_ids;
		if (from.admin) refused.admin = from.admin;
		if (from.allowed_ips) refused.addresses = from.allowed_ips;
		if (from.expires_at) refused.expiry = from.expires_at;
		if (from.password) refused.password = 'That password is not right.';
		if (Object.keys(refused).length > 0) await fail('', refused);
		else if (result.code === 'conflict') {
			await fail('You have as many keys as an account can hold. Revoke one first.', {});
		} else await fail(result.message, {});
	}

	const choice = 'flex min-h-7 items-center gap-2.5 text-[13px] pointer-coarse:min-h-11';
	const legend = 'text-[13px] font-medium';
</script>

<Dialog.Root bind:open>
	<!-- A stray click must not throw away a key that cannot be shown again. -->
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[560px]"
		interactOutsideBehavior="ignore"
	>
		{#if key}
			<Dialog.Header>
				<Dialog.Title bind:ref={keyHeading} tabindex={-1} class="wrap-anywhere outline-none">
					Copy your key
				</Dialog.Title>
				<Dialog.Description>
					This is the only time the whole key is shown. Keep it where you keep passwords.
				</Dialog.Description>
			</Dialog.Header>
			<div class="flex flex-col gap-1.5">
				<p class="text-xs text-text-secondary wrap-anywhere"><UntrustedText text={keyName} /></p>
				<CopyField label="API key" value={key} />
			</div>
			<p class="text-[13px] text-text-secondary">
				Send it as <code class="font-mono text-xs text-text">Authorization: Bearer</code> followed by
				the key.
			</p>
			<Dialog.Footer>
				<Button onclick={() => (open = false)}>Done</Button>
			</Dialog.Footer>
		{:else}
			<Dialog.Header>
				<Dialog.Title>New API key</Dialog.Title>
				<Dialog.Description>
					A key acts as you, with no more than you tick here. It never signs in to this website.
				</Dialog.Description>
			</Dialog.Header>

			<form bind:this={form} novalidate onsubmit={submit} class="flex flex-col gap-5">
				{#if message}
					{#key attempt}
						<Alert.Root variant="destructive">
							<Alert.Description class="text-text">{message}</Alert.Description>
						</Alert.Root>
					{/key}
				{/if}

				<Field.Field>
					<Field.Label for="{uid}-name">Name</Field.Label>
					<Input
						bind:ref={nameInput}
						bind:value={name}
						oninput={() => (fields.name = '')}
						id="{uid}-name"
						name="name"
						maxlength={64}
						autocomplete="off"
						placeholder="Discord status bot"
						aria-required="true"
						aria-invalid={fields.name ? 'true' : undefined}
						aria-describedby={fields.name ? `${uid}-name-error` : undefined}
					/>
					{#if fields.name}
						<Field.Error id="{uid}-name-error">{fields.name}</Field.Error>
					{/if}
				</Field.Field>

				<fieldset class="flex flex-col gap-2">
					<legend class="{legend} mb-2">Permissions</legend>
					<PermissionPicker bind:value={permissions} {offered} />
					{#if fields.permissions}
						<Field.Error>{fields.permissions}</Field.Error>
					{/if}
				</fieldset>

				<fieldset class="flex flex-col">
					<legend class="{legend} mb-2">Your budget</legend>
					{#each ownScopes as option (option.value)}
						<label for="{uid}-{option.value}" class={choice}>
							<Checkbox
								id="{uid}-{option.value}"
								checked={scopes.includes(option.value)}
								onCheckedChange={(on) => toggleScope(option.value, on === true)}
							/>
							{option.label}
						</label>
					{/each}
				</fieldset>

				<fieldset class="flex flex-col">
					<legend id="{uid}-scope" class="{legend} mb-2">Servers</legend>
					<RadioGroup.Root bind:value={scope} aria-labelledby="{uid}-scope" class="gap-0">
						<label for="{uid}-scope-all" class={choice}>
							<RadioGroup.Item id="{uid}-scope-all" value="all" />
							Every server I can use, also ones added later
						</label>
						<label for="{uid}-scope-some" class={choice}>
							<RadioGroup.Item id="{uid}-scope-some" value="some" />
							Only the servers I choose
						</label>
					</RadioGroup.Root>
					{#if scope === 'some'}
						<div
							class="mt-2 ml-[26px] flex max-h-44 flex-col overflow-y-auto rounded-md border border-border px-3 py-1.5"
							role="group"
							aria-label="Servers the key may use"
						>
							{#if serversFailed}
								<p class="py-1 text-[13px] text-text-secondary" role="alert">
									Could not load your servers. {serversFailed}
								</p>
								<div class="pb-1">
									<Button variant="secondary" size="sm" onclick={loadServers}>Retry</Button>
								</div>
							{:else if !servers}
								<span class="sr-only" role="status">Loading your servers</span>
								<Skeleton class="my-1.5 h-4 w-40" />
								<Skeleton class="my-1.5 h-4 w-28" />
							{:else if servers.length === 0}
								<p class="py-1 text-[13px] text-text-secondary">You have no servers yet.</p>
							{:else}
								{#each servers as server (server.id)}
									<label for="{uid}-server-{server.id}" class={choice}>
										<Checkbox
											id="{uid}-server-{server.id}"
											checked={chosen.includes(server.id)}
											aria-invalid={fields.servers ? 'true' : undefined}
											onCheckedChange={(on) => toggleServer(server.id, on === true)}
										/>
										<span class="min-w-0 truncate"><UntrustedText text={server.name} /></span>
									</label>
								{/each}
							{/if}
						</div>
					{/if}
					{#if fields.servers}
						<Field.Error class="mt-2">{fields.servers}</Field.Error>
					{/if}
				</fieldset>

				{#if isAdmin}
					<div class="flex flex-col gap-1.5">
						<div class="flex items-center justify-between gap-4">
							<label for="{uid}-admin" class={legend}>Admin access</label>
							<Switch
								id="{uid}-admin"
								checked={admin}
								onCheckedChange={setAdmin}
								aria-describedby="{uid}-admin-hint"
								aria-invalid={fields.admin ? 'true' : undefined}
							/>
						</div>
						<p id="{uid}-admin-hint" class="text-xs leading-4 text-text-secondary">
							{#if scope === 'some'}
								The key acts as an admin on the servers you choose and on nothing else: it cannot
								manage nodes or templates, or create servers. It can delete one of those servers if
								it has that permission.
							{:else}
								The key can also manage nodes and templates, create servers, use servers you are not
								a member of, and delete the ones it has that permission for. It can never manage
								users, invites or the sign-in rules.
							{/if}
						</p>
						{#if fields.admin}
							<Field.Error>{fields.admin}</Field.Error>
						{/if}
					</div>
				{/if}

				<Field.Field>
					<Field.Label for="{uid}-addresses">Allowed addresses</Field.Label>
					<Textarea
						bind:value={addresses}
						oninput={() => (fields.addresses = '')}
						id="{uid}-addresses"
						name="allowed_ips"
						rows={2}
						autocomplete="off"
						autocapitalize="none"
						spellcheck={false}
						placeholder="198.51.100.7&#10;2001:db8::/32"
						class="min-h-[58px] font-mono text-xs pointer-coarse:text-base"
						aria-invalid={fields.addresses ? 'true' : undefined}
						aria-describedby="{uid}-addresses-hint{fields.addresses
							? ` ${uid}-addresses-error`
							: ''}"
					/>
					<Field.Description id="{uid}-addresses-hint">
						IP addresses or CIDR ranges, one on each line. Leave empty to allow the key from
						anywhere.
					</Field.Description>
					{#if fields.addresses}
						<Field.Error id="{uid}-addresses-error">{fields.addresses}</Field.Error>
					{/if}
				</Field.Field>

				<Field.Field class="max-w-[220px]">
					<Field.Label for="{uid}-expiry">Expires</Field.Label>
					<Select.Root
						type="single"
						bind:value={lifetime}
						onValueChange={() => (fields.expiry = '')}
					>
						<Select.Trigger
							id="{uid}-expiry"
							class="w-full"
							aria-invalid={fields.expiry ? 'true' : undefined}
							aria-describedby={fields.expiry ? `${uid}-expiry-error` : undefined}
						>
							{lifetimes.find((option) => option.value === lifetime)?.label}
						</Select.Trigger>
						<Select.Content>
							{#each lifetimes as option (option.value)}
								<Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>
							{/each}
						</Select.Content>
					</Select.Root>
					{#if fields.expiry}
						<Field.Error id="{uid}-expiry-error">{fields.expiry}</Field.Error>
					{/if}
				</Field.Field>

				<div class="border-t border-border pt-4">
					<PasswordField
						id="{uid}-password"
						label="Your password"
						description="Making a key asks for your account password."
						bind:value={password}
						bind:error={fields.password}
						bind:ref={passwordInput}
					/>
				</div>

				<Dialog.Footer>
					<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
					<Button type="submit" loading={pending}>Create key</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
