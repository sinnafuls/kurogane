<!-- Connecting to a Pterodactyl panel. The key and the password are only ever in these fields. -->
<script lang="ts">
	import type { MigrationsApi } from '#lib/api/admin.js';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';

	let { api, onConnected }: { api: MigrationsApi; onConnected: () => void } = $props();

	const uid = $props.id();

	let url = $state('');
	let key = $state('');
	let password = $state('');
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let pending = $state(false);
	let formElement = $state<HTMLFormElement | null>(null);

	const plain = $derived(/^\s*http:/i.test(url));

	async function connect(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		const wrong: Record<string, string> = {};
		if (!url.trim()) wrong.url = 'Fill this in.';
		if (!key.trim()) wrong.api_key = 'Fill this in.';
		if (!password) wrong.password = 'Fill this in.';
		errors = wrong;
		message = '';
		if (Object.keys(wrong).length === 0) {
			pending = true;
			const result = await api.connect({ url: url.trim(), api_key: key.trim(), password });
			pending = false;
			key = '';
			password = '';
			if (result.ok) {
				url = '';
				onConnected();
				return;
			}
			errors = result.fields;
			message = Object.keys(result.fields).length > 0 ? '' : result.message;
			attempt += 1;
		}
		queueMicrotask(() => formElement?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
	}
</script>

<section aria-labelledby="{uid}-title" class="flex max-w-[560px] flex-col gap-4">
	<div class="flex flex-col gap-1">
		<h2 id="{uid}-title" class="text-sm font-semibold">Connect to a Pterodactyl panel</h2>
		<p class="text-[13px] leading-5 text-text-secondary">
			The key and the password are not stored. Both are gone after 24 hours or a restart of this
			panel. The other panel is only read.
		</p>
	</div>
	<form bind:this={formElement} novalidate onsubmit={connect} class="flex flex-col gap-4">
		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text wrap-anywhere">
						<UntrustedText text={message} />
					</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}
		<TextField
			label="Address of the panel"
			mono
			bind:value={url}
			error={errors.url}
			hint="Such as https://panel.example.com."
		/>
		{#if plain}
			<p class="text-[13px] text-warning" role="status">
				With http the key and the password cross the network unencrypted.
			</p>
		{/if}
		<TextField
			label="Account API key"
			type="password"
			mono
			bind:value={key}
			error={errors.api_key}
			hint="An administrator's account key, which starts with ptlc_."
		/>
		<TextField
			label="That administrator's password"
			type="password"
			bind:value={password}
			error={errors.password}
			hint="SFTP needs it to read the files."
		/>
		<div>
			<Button type="submit" loading={pending}>Connect</Button>
		</div>
		{#if pending}
			<p class="text-[13px] text-text-secondary" role="status">
				Reading the other panel. This can take a while.
			</p>
		{/if}
	</form>
</section>
