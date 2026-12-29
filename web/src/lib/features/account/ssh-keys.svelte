<!-- The person's SSH keys, which sign in to SFTP on every server they may use it on. -->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { SshKey, SshKeysApi } from '#lib/api/accounts.js';
	import type { Failure } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import { ago, longDate } from '#lib/time.js';

	let { api }: { api: SshKeysApi } = $props();

	const uid = $props.id();

	let keys = $state.raw<SshKey[]>();
	let failure = $state.raw<Failure>();
	let now = $state(Date.now());

	let adding = $state(false);
	let name = $state('');
	let publicKey = $state('');
	let password = $state('');
	let errors = $state<Record<string, string>>({});
	let removing = $state.raw<SshKey>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		now = Date.now();
		if (result.ok) keys = result.data;
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	function open() {
		name = '';
		publicKey = '';
		password = '';
		adding = true;
	}

	async function add() {
		const wrong: Record<string, string> = {};
		if (!name.trim()) wrong.name = 'Fill this in.';
		if (!publicKey.trim()) wrong.public_key = 'Paste the public key.';
		if (!password) wrong.password = 'Enter your password.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.add({
			name: name.trim(),
			public_key: publicKey.trim(),
			password
		});
		if (result.ok) {
			password = '';
			keys = [...(keys ?? []), result.data];
			toast('SSH key added');
		}
		return result;
	}

	const used = (key: SshKey) =>
		key.last_used_at ? `Used ${ago(Date.parse(key.last_used_at), now)}` : 'Never used';
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
		<div class="flex min-w-0 flex-col gap-0.5">
			<h2
				bind:this={heading}
				id="{uid}-title"
				tabindex="-1"
				class="text-[15px] leading-[22px] font-semibold outline-none"
			>
				SSH keys
			</h2>
			<p class="text-[13px] text-text-secondary">
				Sign in to SFTP with a key instead of a password, on every server you may use it on.
			</p>
		</div>
		<Button disabled={!keys} onclick={open}>
			<PlusIcon aria-hidden="true" />Add SSH key
		</Button>
	</div>
	<div class={!keys ? 'border-t border-border p-4' : undefined}>
		<LoadState what="SSH keys" {failure} loading={!keys} onRetry={load}>
			{#if keys?.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No SSH keys yet.
				</p>
			{:else}
				<ul>
					{#each keys ?? [] as key (key.id)}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
								<span class="font-medium wrap-anywhere"><UntrustedText text={key.name} /></span>
								<span class="font-mono text-xs break-all text-text-secondary">
									{key.fingerprint}
								</span>
								<span class="text-[13px] text-text-secondary">
									Added {longDate(Date.parse(key.created_at), now)}. {used(key)}.
								</span>
							</div>
							<Button
								variant="destructive"
								onclick={() => {
									removing = key;
									confirming = true;
								}}
							>
								Delete<span class="sr-only"> {visibleText(key.name)}</span>
							</Button>
						</li>
					{/each}
				</ul>
			{/if}
		</LoadState>
	</div>
</section>

<FormDialog
	bind:open={adding}
	bind:errors
	title="Add SSH key"
	description="The public key only: the file that ends in .pub. Ed25519 and ECDSA keys work, RSA keys do not."
	action="Add key"
	submit={add}
	class="sm:max-w-[560px]"
>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />
	<Field.Field>
		<Field.Label for="{uid}-key">Public key</Field.Label>
		<Textarea
			id="{uid}-key"
			bind:value={publicKey}
			rows={3}
			class="font-mono text-xs break-all"
			placeholder="ssh-ed25519 AAAA…"
			autocomplete="off"
			autocapitalize="none"
			autocorrect="off"
			spellcheck={false}
			aria-invalid={errors.public_key ? 'true' : undefined}
			aria-describedby={errors.public_key ? `${uid}-key-error` : undefined}
		/>
		{#if errors.public_key}
			<Field.Error id="{uid}-key-error">{errors.public_key}</Field.Error>
		{/if}
	</Field.Field>
	<TextField
		label="Your password"
		type="password"
		autocomplete="current-password"
		bind:value={password}
		error={errors.password}
	/>
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="It stops signing in, and sessions it opened close within seconds."
	action="Delete key"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		keys = keys?.filter((other) => other.id !== removing?.id);
		toast('SSH key deleted');
	}}
	focusAfter={() => heading}
/>
