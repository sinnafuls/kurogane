<!--
	Moving a server to another node, for admins. The move is a job of the server, which the
	console socket tells about: also the one under way when the page is opened.
-->
<script lang="ts">
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { consoleSocketUrl, getServer, type Job, type Node, type Server } from '#lib/api/panel.js';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import { stamp } from '#lib/features/audit/describe.js';
	import { ConsoleSocket } from '#lib/features/console/console-socket.js';
	import type { Connection } from '#lib/features/console/types.js';
	import type { SettingsApi } from './api.js';
	import SettingsSection from './settings-section.svelte';

	interface Props {
		api: SettingsApi;
		server: Server;
		onChanged: () => void;
	}

	let { api, server, onChanged }: Props = $props();

	const uid = $props.id();

	let job = $state.raw<Job>();
	let connection = $state<Connection>('connecting');
	let nodes = $state.raw<Node[]>();
	let unlisted = $state('');

	let chosen = $state('');
	let port = $state('');
	let errors = $state<Record<string, string>>({});
	let pending = $state(false);

	const under = (job: Job) => job.status === 'pending' || job.status === 'running';
	// The newest job of the server, when it is a move.
	const move = $derived(job?.kind === 'move' ? job : undefined);
	// It may be long ago: the socket tells of the last job each time it opens.
	const ended = $derived(
		move?.finished_at ? stamp(Date.parse(move.finished_at), Date.now()) : undefined
	);
	const others = $derived(nodes?.filter((node) => node.id !== server.node.id) ?? []);
	const changing = $derived(openChange(server.id) !== undefined);
	const off = $derived(['offline', 'crashed', 'install_failed'].includes(server.status.state));

	function heard(next: Job) {
		const ended = job?.id === next.id && under(job) && !under(next);
		job = next;
		// The server's node and address are others after a move.
		if (ended) onChanged();
	}

	async function loadNodes() {
		unlisted = '';
		const result = await api.nodes();
		if (result.ok) nodes = result.data.items;
		else unlisted = result.message;
	}

	onMount(() => {
		void loadNodes();
		const socket = new ConsoleSocket(() => consoleSocketUrl(server.id), {
			job: heard,
			connection: (state) => (connection = state),
			entries: () => {},
			state: () => {},
			stats: () => {},
			refused: () => {},
			unopened: async () => {
				const result = await getServer(server.id);
				return result.ok || !['unauthenticated', 'forbidden', 'not_found'].includes(result.code);
			},
			// The server is asked for again, which says why.
			ended: () => onChanged()
		});
		socket.start();
		return () => socket.stop();
	});

	async function start(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		const typed = port.trim();
		errors = {};
		if (!chosen) errors.node_id = 'Choose a node.';
		if (typed && !(/^\d+$/.test(typed) && Number(typed) >= 1 && Number(typed) <= 65535)) {
			errors.port = 'A port from 1 to 65535.';
		}
		if (Object.keys(errors).length > 0) return;
		pending = true;
		const result = await api.move(chosen, typed ? Number(typed) : undefined);
		pending = false;
		if (result.ok) {
			// The socket may have said more of it already.
			if (job?.id !== result.data.job.id) job = result.data.job;
			chosen = '';
			port = '';
		} else if (Object.keys(result.fields).length > 0) errors = result.fields;
		else if (result.code === 'port_taken') errors = { port: result.message };
		else if (result.code !== 'unauthenticated') toast.error(result.message);
	}

	async function cancel() {
		pending = true;
		const result = await api.cancelMove();
		pending = false;
		if (!result.ok && result.code !== 'unauthenticated') toast.error(result.message);
	}
</script>

<SettingsSection
	title="Move to another node"
	description="Takes the files and the backups on this node's disk to another node."
>
	{#if move && under(move)}
		<div class="flex flex-col gap-2 text-[13px]" role="status">
			<p id="{uid}-progress">Moving the server, {move.progress ?? 0}% done.</p>
			<Progress value={move.progress ?? 0} aria-labelledby="{uid}-progress" />
			<p class="text-text-secondary">
				It cannot be started or changed until this has finished. It stays on {visibleText(
					server.node.name
				)} until everything has arrived.
			</p>
			{#if connection !== 'open'}
				<p class="text-warning">Reconnecting. The progress may be out of date.</p>
			{/if}
		</div>
		<div>
			<Button variant="secondary" loading={pending} onclick={cancel}>Cancel the move</Button>
		</div>
	{:else}
		{#if move?.status === 'failed'}
			<Alert.Root variant="destructive">
				<Alert.Title class="wrap-anywhere">
					The last move failed{ended ? ` on ${ended}` : ''}. The server is still on {visibleText(
						server.node.name
					)}.
				</Alert.Title>
				<Alert.Description class="wrap-anywhere">
					<UntrustedText text={move.error ?? 'No reason was given.'} />
				</Alert.Description>
			</Alert.Root>
		{:else if move}
			<p class="text-[13px] text-text-secondary">
				The server was last moved{ended ? ` on ${ended}` : ''}. It is on {visibleText(
					server.node.name
				)}.
			</p>
		{/if}
		{#if unlisted}
			<div class="flex flex-col items-start gap-2 text-[13px]" role="alert">
				<p>Could not load the nodes. {unlisted}</p>
				<Button variant="secondary" onclick={() => void loadNodes()}>Retry</Button>
			</div>
		{:else if nodes && others.length === 0}
			<p class="text-[13px] text-text-secondary">There is no other node to move to.</p>
		{:else}
			<form novalidate onsubmit={start} class="flex flex-col items-start gap-3">
				<div class="grid w-full gap-3 sm:grid-cols-2">
					<SelectField label="New node" bind:value={chosen} error={errors.node_id}>
						<option value="">Choose a node</option>
						{#each others as node (node.id)}
							<option value={node.id} disabled={node.state !== 'online'}>
								{visibleText(node.name)}{node.state === 'online' ? '' : ' (not connected)'}
							</option>
						{/each}
					</SelectField>
					<TextField
						label="Primary port (optional)"
						type="number"
						mono
						bind:value={port}
						error={errors.port}
						hint="Ports keep their numbers where those are free."
					/>
				</div>
				{#if changing}
					<p id="{uid}-why" class="text-[13px] text-text-secondary">
						It cannot be moved while a change is under way.
					</p>
				{:else if !off}
					<p id="{uid}-why" class="text-[13px] text-text-secondary">
						Stop the server first. It can be moved while it is off.
					</p>
				{/if}
				<Button
					type="submit"
					loading={pending}
					disabled={!off || changing}
					aria-describedby={off && !changing ? undefined : `${uid}-why`}
				>
					Move server
				</Button>
			</form>
		{/if}
	{/if}
</SettingsSection>
