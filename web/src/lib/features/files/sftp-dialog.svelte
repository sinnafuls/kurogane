<!-- How to reach this server over SFTP, and the person's password for it. -->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { FilesApi } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { SftpAccess } from '#lib/features/sftp/access.svelte.js';
	import CopyField from '#lib/features/sftp/copy-field.svelte';
	import { fullTime } from './format.js';

	interface Props {
		open: boolean;
		api: FilesApi;
		onFailure: (failure: Failure) => void;
	}

	let { open = $bindable(false), api, onFailure }: Props = $props();

	let section = $state<HTMLElement | null>(null);

	const access = new SftpAccess({
		api: () => api,
		onFailure: (failure) => onFailure(failure),
		focus: async (selector) => {
			await tick();
			section?.querySelector<HTMLElement>(selector)?.focus();
		}
	});

	$effect(() => {
		const shown = open;
		untrack(() => {
			access.reset();
			if (shown) void access.load();
		});
	});
</script>

<Dialog.Root
	bind:open={
		() => open,
		(value) => {
			if (value || !access.making) open = value;
		}
	}
>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto">
		<Dialog.Header>
			<Dialog.Title>SFTP details</Dialog.Title>
			<Dialog.Description>
				Connect with any SFTP program. Your account password does not work here.
			</Dialog.Description>
		</Dialog.Header>

		{#if access.message}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{access.message}</Alert.Description>
			</Alert.Root>
		{/if}

		{#if !access.details}
			{#if access.message}
				<Button variant="secondary" onclick={() => access.load()}>Retry</Button>
			{:else}
				<div class="flex flex-col gap-3" aria-busy="true">
					<span class="sr-only">Loading the SFTP details</span>
					{#each [0, 1, 2, 3] as row (row)}<Skeleton class="h-9" />{/each}
				</div>
			{/if}
		{:else}
			{#if access.details.port === null}
				<p class="text-[13px] text-warning">This server's node offers no SFTP at the moment.</p>
			{/if}
			<dl class="flex flex-col gap-2.5">
				{#each access.rows as row (row.label)}
					{#if row.value !== null}
						<div class="flex flex-col gap-1">
							<dt class="text-xs text-text-secondary">{row.label}</dt>
							<dd><CopyField label={row.label} value={row.value} /></dd>
						</div>
					{/if}
				{/each}
			</dl>

			<div bind:this={section} class="flex flex-col gap-2 border-t border-border pt-3">
				<h3 class="text-xs text-text-secondary">Password</h3>
				{#if access.password}
					<CopyField label="Password" value={access.password} />
					<p class="text-xs text-warning" role="status">Copy it now. It is not shown again.</p>
				{:else}
					<p class="text-[13px]">
						{access.details.password_created_at
							? `Made ${fullTime.format(Date.parse(access.details.password_created_at))}. It cannot be shown again.`
							: 'You have no password for this server.'}
					</p>
				{/if}
				{#if access.confirming}
					<p class="text-[13px] text-text-secondary" role="alert">
						{access.confirming === 'replace'
							? 'The old password stops working'
							: 'SFTP sign-in stops working'}
						and open SFTP sessions end.
					</p>
					<div class="flex flex-wrap gap-2">
						<Button
							variant="destructive"
							loading={access.pending}
							onclick={() => (access.confirming === 'replace' ? access.make() : access.remove())}
						>
							{access.confirming === 'replace' ? 'Replace password' : 'Delete password'}
						</Button>
						<Button
							variant="outline"
							data-focus="cancel"
							disabled={access.pending}
							onclick={() => access.cancel()}
						>
							Cancel
						</Button>
					</div>
				{:else if access.details.password_created_at}
					<div class="flex flex-wrap gap-2">
						<Button variant="secondary" data-focus="replace" onclick={() => access.ask('replace')}>
							Replace password
						</Button>
						<Button variant="ghost" data-focus="delete" onclick={() => access.ask('delete')}>
							Delete password
						</Button>
					</div>
				{:else}
					<div>
						<Button data-focus="make" loading={access.pending} onclick={() => access.make()}>
							Make password
						</Button>
					</div>
				{/if}
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>
