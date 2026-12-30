<!-- Asks for another email address. It changes once the link sent there is used. -->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { AccountApi } from '#lib/api/accounts.js';
	import PasswordField from '#lib/components/app/password-field.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props {
		open: boolean;
		api: Pick<AccountApi, 'changeEmail'>;
		onSent: () => void;
	}

	let { open = $bindable(false), api, onSent }: Props = $props();

	const uid = $props.id();
	type FieldName = 'email' | 'password';

	let email = $state('');
	let password = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Record<FieldName, string>>({ email: '', password: '' });
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let inputs = $state<Record<FieldName, HTMLInputElement | null>>({
		email: null,
		password: null
	});

	// Opening starts afresh; closing forgets what was typed.
	$effect(() => {
		void open;
		untrack(() => {
			email = '';
			password = '';
			pending = false;
			message = '';
			fields = { email: '', password: '' };
		});
	});

	async function fail(text: string, known: Partial<Record<FieldName, string>>) {
		pending = false;
		message = text;
		fields = { email: '', password: '', ...known };
		attempt += 1;
		await tick();
		const first = (['email', 'password'] as const).find((name) => known[name]);
		if (first) inputs[first]?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const address = email.trim();
		const known: Partial<Record<FieldName, string>> = {};
		if (!address) known.email = 'Enter the new address.';
		if (!password) known.password = 'Enter your current password.';
		if (Object.keys(known).length > 0) {
			await fail('', known);
			return;
		}

		pending = true;
		const result = await api.changeEmail(address, password);
		if (!open) return;
		if (result.ok) {
			open = false;
			toast('A letter is on its way to the new address.');
			onSent();
			return;
		}

		const refused: Partial<Record<FieldName, string>> = {};
		if (result.fields.email) refused.email = result.fields.email;
		if (result.fields.password) refused.password = 'That password is not right.';
		await fail(Object.keys(refused).length > 0 ? '' : result.message, refused);
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto">
		<Dialog.Header>
			<Dialog.Title>Change email address</Dialog.Title>
			<Dialog.Description>
				A link goes to the new address. Your address changes once you use it, within one day.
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

			<Field.Field>
				<Field.Label for="{uid}-email">New address</Field.Label>
				<Input
					bind:ref={inputs.email}
					bind:value={email}
					oninput={() => (fields.email = '')}
					id="{uid}-email"
					name="email"
					type="email"
					autocomplete="email"
					autocapitalize="none"
					spellcheck={false}
					maxlength={254}
					aria-required="true"
					aria-invalid={fields.email ? 'true' : undefined}
					aria-describedby={fields.email ? `${uid}-email-error` : undefined}
				/>
				{#if fields.email}
					<Field.Error id="{uid}-email-error">{fields.email}</Field.Error>
				{/if}
			</Field.Field>
			<PasswordField
				id="{uid}-password"
				label="Current password"
				bind:value={password}
				bind:error={fields.password}
				bind:ref={inputs.password}
			/>

			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button type="submit" loading={pending}>Send the link</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
