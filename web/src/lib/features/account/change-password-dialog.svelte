<!-- Changes the account password. It ends every other session of the account. -->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { AccountApi } from '#lib/api/accounts.js';
	import { PASSWORD_HINT, passwordProblem } from '#lib/auth/password.js';
	import PasswordField from '#lib/components/app/password-field.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';

	interface Props {
		open: boolean;
		api: Pick<AccountApi, 'changePassword'>;
		username: string;
		onChanged: () => void;
	}

	let { open = $bindable(false), api, username, onChanged }: Props = $props();

	const uid = $props.id();
	type FieldName = 'current' | 'password' | 'repeat';

	let current = $state('');
	let password = $state('');
	let repeat = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Record<FieldName, string>>({ current: '', password: '', repeat: '' });
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let inputs = $state<Record<FieldName, HTMLInputElement | null>>({
		current: null,
		password: null,
		repeat: null
	});

	// Opening starts afresh; closing forgets what was typed.
	$effect(() => {
		void open;
		untrack(() => {
			current = '';
			password = '';
			repeat = '';
			pending = false;
			message = '';
			fields = { current: '', password: '', repeat: '' };
		});
	});

	async function fail(text: string, known: Partial<Record<FieldName, string>>) {
		pending = false;
		message = text;
		fields = { current: '', password: '', repeat: '', ...known };
		attempt += 1;
		await tick();
		const first = (['current', 'password', 'repeat'] as const).find((name) => known[name]);
		if (first) inputs[first]?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const known: Partial<Record<FieldName, string>> = {};
		if (!current) known.current = 'Enter your current password.';
		if (!password) known.password = 'Choose a new password.';
		else if (passwordProblem(password)) known.password = passwordProblem(password);
		else if (password === current) known.password = 'Choose a password you do not use now.';
		else if (repeat !== password) known.repeat = 'The two passwords are not the same.';
		if (Object.keys(known).length > 0) {
			await fail('', known);
			return;
		}

		pending = true;
		const result = await api.changePassword(current, password);
		if (!open) return;
		if (result.ok) {
			open = false;
			toast('Password changed. Your other sessions were signed out. Your API keys still work.');
			onChanged();
			return;
		}

		const refused: Partial<Record<FieldName, string>> = {};
		if (result.fields.password) refused.current = 'That password is not right.';
		if (result.fields.new_password) refused.password = result.fields.new_password;
		await fail(Object.keys(refused).length > 0 ? '' : result.message, refused);
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto">
		<Dialog.Header>
			<Dialog.Title>Change password</Dialog.Title>
			<Dialog.Description>
				Every other session of your account is signed out. API keys and SFTP passwords stay as they
				are: to stop a key, revoke it under API keys on this page.
			</Dialog.Description>
		</Dialog.Header>

		<form novalidate onsubmit={submit} class="flex flex-col gap-4">
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}

			<!-- Tells a password manager which account the new password belongs to. -->
			<input
				type="text"
				name="username"
				autocomplete="username"
				value={username}
				readonly
				tabindex="-1"
				aria-hidden="true"
				class="hidden"
			/>

			<PasswordField
				id="{uid}-current"
				label="Current password"
				name="current"
				bind:value={current}
				bind:error={fields.current}
				bind:ref={inputs.current}
			/>
			<PasswordField
				id="{uid}-new"
				label="New password"
				description={PASSWORD_HINT}
				name="new"
				autocomplete="new-password"
				bind:value={password}
				bind:error={fields.password}
				bind:ref={inputs.password}
			/>
			<PasswordField
				id="{uid}-repeat"
				label="New password again"
				name="repeat"
				autocomplete="new-password"
				bind:value={repeat}
				bind:error={fields.repeat}
				bind:ref={inputs.repeat}
			/>

			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button type="submit" loading={pending}>Change password</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
