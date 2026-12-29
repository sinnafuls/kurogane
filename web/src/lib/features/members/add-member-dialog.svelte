<!--
	Gives someone who already has an account access to this server. The panel does not say who
	has an account: a name nobody has is refused, and after a few misses it stops answering.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { Member, MembersApi } from '#lib/api/accounts.js';
	import type { Permission } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import PermissionPicker from '#lib/features/permissions/permission-picker.svelte';
	import { FOR_MEMBERS } from '#lib/features/permissions/permissions.js';

	interface Props {
		open: boolean;
		api: Pick<MembersApi, 'add'>;
		/** Why the person who is adding cannot give a permission. */
		locked: (permission: Permission) => string | undefined;
		onAdded: (member: Member) => void;
	}

	let { open = $bindable(false), api, locked, onAdded }: Props = $props();

	const uid = $props.id();

	let login = $state('');
	let permissions = $state<Permission[]>([]);
	let pending = $state(false);
	let message = $state('');
	let loginError = $state('');
	let permissionsError = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let loginInput = $state<HTMLInputElement | null>(null);

	// Opening starts afresh.
	$effect(() => {
		void open;
		untrack(() => {
			login = '';
			permissions = [];
			pending = false;
			message = '';
			loginError = '';
			permissionsError = '';
		});
	});

	async function fail(text: string, onLogin = '', onPermissions = '') {
		pending = false;
		message = text;
		loginError = onLogin;
		permissionsError = onPermissions;
		attempt += 1;
		await tick();
		if (onLogin || !onPermissions) loginInput?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const who = login.trim();
		if (!who || permissions.length === 0) {
			await fail(
				'',
				who ? '' : 'Enter their username or email address.',
				permissions.length > 0 ? '' : 'Tick at least one permission.'
			);
			return;
		}

		pending = true;
		const result = await api.add(who, permissions);
		if (!open) return;
		if (result.ok) {
			open = false;
			onAdded(result.data);
			return;
		}
		if (result.fields.login) {
			await fail('', 'Nobody has this username or email address. It has to match exactly.');
		} else if (result.fields.permissions) await fail('', '', result.fields.permissions);
		else if (result.code === 'conflict') {
			await fail('', 'They own this server or are a member already.');
		} else await fail(result.message);
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[560px]">
		<Dialog.Header>
			<Dialog.Title>Add member</Dialog.Title>
			<Dialog.Description>
				They need an account on this panel already. They get this server only, with what you tick.
			</Dialog.Description>
		</Dialog.Header>

		<form novalidate onsubmit={submit} class="flex flex-col gap-5">
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}

			<Field.Field>
				<Field.Label for="{uid}-login">Username or email</Field.Label>
				<Input
					bind:ref={loginInput}
					bind:value={login}
					oninput={() => (loginError = '')}
					id="{uid}-login"
					name="login"
					maxlength={254}
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					aria-required="true"
					aria-invalid={loginError ? 'true' : undefined}
					aria-describedby="{uid}-login-hint{loginError ? ` ${uid}-login-error` : ''}"
				/>
				<Field.Description id="{uid}-login-hint">
					The whole name or address, exactly as they have it.
				</Field.Description>
				{#if loginError}
					<Field.Error id="{uid}-login-error">{loginError}</Field.Error>
				{/if}
			</Field.Field>

			<fieldset class="flex flex-col gap-2">
				<legend class="mb-2 text-[13px] font-medium">Permissions</legend>
				<PermissionPicker bind:value={permissions} offered={FOR_MEMBERS} {locked} />
				{#if permissionsError && permissions.length === 0}
					<Field.Error>{permissionsError}</Field.Error>
				{/if}
			</fieldset>

			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button type="submit" loading={pending}>Add member</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
