<!-- Shares one log on mclo.gs, after saying who can read it there and what is hidden. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import type { GameApi, SharedLog } from '#lib/api/game.js';
	import { copyText } from '#lib/clipboard.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';

	interface Props {
		open: boolean;
		api: Pick<GameApi, 'share'>;
		path: string;
	}

	let { open = $bindable(false), api, path }: Props = $props();

	let pending = $state(false);
	let message = $state('');
	let shared = $state.raw<SharedLog>();

	$effect(() => {
		if (!open) return;
		untrack(() => {
			pending = false;
			message = '';
			shared = undefined;
		});
	});

	async function share() {
		pending = true;
		message = '';
		const asked = path;
		const result = await api.share(asked);
		if (!open || asked !== path) return;
		pending = false;
		if (result.ok) shared = result.data;
		else message = result.message;
	}

	async function copy(url: string) {
		await copyText(url, 'Address');
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[480px]">
		<Dialog.Header>
			<Dialog.Title class="pr-8 wrap-anywhere">
				{shared ? 'Log shared' : `Share ${visibleText(path)}?`}
			</Dialog.Title>
			<Dialog.Description>
				{#if shared}
					{shared.hidden === 1 ? '1 value was' : `${shared.hidden} values were`} hidden.
				{:else}
					The log goes to mclo.gs, where anyone with the address can read it for 90 days. Before it
					is sent, IP addresses, home directories, access and session tokens, email addresses, and
					the server’s hidden variables and database passwords are hidden. Other private things in
					it are not.
				{/if}
			</Dialog.Description>
		</Dialog.Header>
		{#if message}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
			</Alert.Root>
		{/if}
		{#if shared}
			{#if shared.url.startsWith('https://')}
				<a
					class="font-mono text-sm break-all underline"
					href={shared.url}
					target="_blank"
					rel="external noreferrer"
				>
					{shared.url}
				</a>
			{:else}
				<p class="font-mono text-sm break-all">{shared.url}</p>
			{/if}
		{/if}
		<Dialog.Footer>
			<Button variant="outline" onclick={() => (open = false)}>
				{shared ? 'Close' : 'Cancel'}
			</Button>
			{#if shared}
				<Button onclick={() => void copy(shared?.url ?? '')}>Copy address</Button>
			{:else}
				<Button loading={pending} onclick={share}>Share log</Button>
			{/if}
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
