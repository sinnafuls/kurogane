<!--
	A server that is being filled with the copy of another: how far it is, and for those who may
	delete it, calling it off, which deletes it.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import LoaderCircleIcon from '@lucide/svelte/icons/loader-circle';
	import { toast } from 'svelte-sonner';
	import { getServer, request, type Job } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import type { ConsoleServer } from './types.js';

	interface Props {
		server: ConsoleServer;
		progress: number | null;
	}

	let { server, progress }: Props = $props();

	const uid = $props.id();
	let mayCancel = $state(false);
	let cancelling = $state(false);

	$effect(() => {
		const id = server.id;
		void getServer(id).then((result) => {
			mayCancel = result.ok && result.data.permissions.includes('server.delete');
		});
	});
</script>

<Alert.Root>
	<LoaderCircleIcon class="animate-spin motion-reduce:animate-none" aria-hidden="true" />
	<Alert.Title id="{uid}-title">Copying files into this server, {progress ?? 0}% done</Alert.Title>
	<Alert.Description>
		<div class="flex w-full flex-col items-start gap-2.5 pt-1">
			<Progress value={progress ?? 0} aria-labelledby="{uid}-title" />
			It is not started when the copy is done.
			{#if mayCancel}
				<Button variant="secondary" size="sm" onclick={() => (cancelling = true)}>
					Cancel the copy
				</Button>
			{/if}
		</div>
	</Alert.Description>
</Alert.Root>

<ConfirmDialog
	bind:open={cancelling}
	title="Cancel the copy?"
	description="{server.name} is deleted. The server it is copied from stays as it is."
	action="Cancel the copy"
	run={() =>
		request<{ job: Job }>('DELETE', `/servers/${encodeURIComponent(server.id)}`, {
			body: { name: server.name }
		})}
	onDone={() => {
		toast('The copy was cancelled');
		void goto(resolve('/(app)'));
	}}
/>
