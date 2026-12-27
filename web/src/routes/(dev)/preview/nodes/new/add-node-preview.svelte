<!--
	The add-node dialog, which no design shows, fed with sample data for the owner to approve.
	Loaded only under `vite dev`. `?state=token|connected|expired|failed` shows the later
	steps; without it the dialog starts at the form. The name `london-01` is taken.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import HardDriveIcon from '@lucide/svelte/icons/hard-drive';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import ServerIcon from '@lucide/svelte/icons/server';
	import { toast } from 'svelte-sonner';
	import type { CreateNode, Enrollment, Node, NodeCreated, Result } from '#lib/api/panel.js';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { NavGroup } from '#lib/components/app/app-shell.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import AddNodeDialog from '#lib/features/nodes/add-node-dialog.svelte';
	import { enrollment, node, viewer } from './sample.js';

	const here = resolve('/(dev)/preview/nodes/new');

	const variants = [
		{ state: null, label: 'Form' },
		{ state: 'token', label: 'Token' },
		{ state: 'connected', label: 'Connected' },
		{ state: 'expired', label: 'Expired' },
		{ state: 'failed', label: 'No token' }
	];

	const variant = $derived(page.url.searchParams.get('state'));
	// The later steps are reached the way a new token for an existing node is.
	const existing = $derived(variant ? node('london-02') : undefined);

	let open = $state(true);

	const nav: NavGroup[] = [
		{ items: [{ label: 'Servers', href: resolve('/(dev)/preview/servers'), icon: ServerIcon }] },
		{
			label: 'Admin',
			items: [{ label: 'Nodes', href: here, icon: HardDriveIcon, current: true }]
		}
	];

	const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}

	/** Answers from sample data only; nothing is sent anywhere. */
	async function create(body: CreateNode): Promise<Result<NodeCreated>> {
		await pause(400);
		if (body.name === 'london-01') {
			return {
				ok: false,
				status: 409,
				code: 'name_taken',
				message: 'Another node already has this name.',
				fields: {}
			};
		}
		return { ok: true, data: { node: node(body.name), enrollment: enrollment() } };
	}

	async function renew(): Promise<Result<Enrollment>> {
		await pause(200);
		if (variant === 'failed') {
			return {
				ok: false,
				status: 0,
				code: 'unreachable',
				message: 'Cannot reach the panel. Check your connection and try again.',
				fields: {}
			};
		}
		return { ok: true, data: enrollment(variant === 'expired' ? -1 : 15) };
	}

	async function watch(): Promise<Result<Node>> {
		const state = variant === 'connected' ? 'online' : 'pending';
		return { ok: true, data: node(existing?.name ?? 'london-02', state) };
	}
</script>

<svelte:head>
	<title>Add node · Kurogane</title>
</svelte:head>

<AppShell
	user={viewer}
	navLabel="Main"
	{nav}
	breadcrumbs={[{ label: 'Admin' }, { label: 'Nodes' }]}
	onSignOut={() => notInPreview('Signing out')}
>
	<PageHeader title="Nodes" description="The machines that run game servers.">
		{#snippet actions()}
			<Button onclick={() => (open = true)}>
				<PlusIcon aria-hidden="true" />
				Add node
			</Button>
		{/snippet}
	</PageHeader>

	{#key variant}
		<AddNodeDialog bind:open node={existing} {create} {renew} {watch} />
	{/key}

	<footer
		class="mt-auto flex flex-wrap gap-x-4 gap-y-1 border-t border-border-subtle pt-4 text-xs text-text-tertiary"
	>
		<span>Preview with sample data.</span>
		<nav aria-label="Preview states" class="flex flex-wrap gap-x-3">
			{#each variants as option (option.label)}
				<a
					href={option.state ? `${here}?state=${option.state}` : here}
					aria-current={variant === option.state ? 'page' : undefined}
					class="underline-offset-4 hover:text-text hover:underline aria-[current=page]:text-text-secondary"
				>
					{option.label}
				</a>
			{/each}
		</nav>
	</footer>
</AppShell>
