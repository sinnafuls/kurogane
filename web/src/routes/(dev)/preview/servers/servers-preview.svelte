<!--
	The server list of designs 01 and 27, fed with sample data. Loaded only under `vite dev`.
	`?state=loading|empty|error|node-offline` shows the other states.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import HardDriveIcon from '@lucide/svelte/icons/hard-drive';
	import PlugIcon from '@lucide/svelte/icons/plug';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
	import ServerIcon from '@lucide/svelte/icons/server';
	import UsersIcon from '@lucide/svelte/icons/users';
	import { onDestroy } from 'svelte';
	import { toast } from 'svelte-sonner';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { NavGroup } from '#lib/components/app/app-shell.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import ServerList from '#lib/features/servers/server-list.svelte';
	import type { PowerAction, ServerSummary } from '#lib/features/servers/types.js';
	import type { ServerState } from '#lib/types/server.js';
	import { fleet, servers as sample, viewer } from './sample.js';

	const here = resolve('/(dev)/preview/servers');
	const OFFLINE_NODE = 'home-lab';

	const variants = [
		{ state: null, label: 'Ready' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'empty', label: 'Empty' },
		{ state: 'error', label: 'Error' },
		{ state: 'node-offline', label: 'Node offline' }
	];

	const variant = $derived(page.url.searchParams.get('state'));

	let servers = $state.raw<ServerSummary[]>(sample);
	let list = $state<ReturnType<typeof ServerList>>();

	const shown = $derived.by(() => {
		if (variant === 'empty') return [];
		if (variant !== 'node-offline') return servers;
		return servers.map((server): ServerSummary => {
			if (server.node !== OFFLINE_NODE) return server;
			return {
				...server,
				state: 'unknown',
				problem: undefined,
				cpuPercent: null,
				cpuHistory: [],
				memoryBytes: null
			};
		});
	});

	// Servers on a node that cannot be reached have no readings to add up.
	const usage = $derived.by(() => {
		const lost = sample.filter((server) => server.node === OFFLINE_NODE);
		if (variant !== 'node-offline') return fleet;
		return {
			...fleet,
			cpuCoresUsed: lost.reduce((sum, s) => sum - (s.cpuPercent ?? 0) / 100, fleet.cpuCoresUsed),
			memoryUsedBytes: lost.reduce((sum, s) => sum - (s.memoryBytes ?? 0), fleet.memoryUsedBytes)
		};
	});

	const status = $derived(
		variant === 'loading' ? 'loading' : variant === 'error' ? 'error' : 'ready'
	);

	// The sidebar of design 01. Only Servers leads anywhere in this preview.
	const nav: NavGroup[] = [
		{ items: [{ label: 'Servers', href: here, icon: ServerIcon, current: true }] },
		{
			label: 'Admin',
			items: [
				{ label: 'Nodes', href: `${here}#nodes`, icon: HardDriveIcon },
				{ label: 'Templates', href: `${here}#templates`, icon: BoxesIcon },
				{ label: 'Integrations', href: `${here}#integrations`, icon: PlugIcon },
				{ label: 'Users', href: `${here}#users`, icon: UsersIcon },
				{ label: 'Audit log', href: `${here}#audit-log`, icon: ScrollTextIcon }
			]
		}
	];

	const timers = new Set<ReturnType<typeof setTimeout>>();
	onDestroy(() => timers.forEach(clearTimeout));

	function change(id: string, patch: Partial<ServerSummary>) {
		servers = servers.map((server) => (server.id === id ? { ...server, ...patch } : server));
	}

	function later(run: () => void) {
		const timer = setTimeout(() => {
			timers.delete(timer);
			run();
		}, 1500);
		timers.add(timer);
	}

	/** Changes the sample state only; nothing is sent anywhere. */
	function power(server: ServerSummary, action: PowerAction) {
		if (action === 'stop') {
			change(server.id, { state: 'stopping' });
			later(() =>
				change(server.id, { state: 'offline', cpuPercent: null, cpuHistory: [], memoryBytes: null })
			);
			return;
		}
		const settled: ServerState = 'running';
		const idle = server.cpuPercent === null;
		change(server.id, {
			state: 'starting',
			problem: undefined,
			cpuPercent: idle ? 12 : server.cpuPercent,
			cpuHistory: idle ? [2, 4, 9, 22, 38, 41, 33, 24, 18, 15, 13, 12] : server.cpuHistory,
			memoryBytes: server.memoryBytes ?? server.memoryLimitBytes / 4
		});
		later(() => change(server.id, { state: settled }));
	}

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	<title>Servers · Kurogane</title>
</svelte:head>

<AppShell
	user={viewer}
	navLabel="Main"
	{nav}
	breadcrumbs={[{ label: 'Servers' }]}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => list?.focusFilter()}
>
	<ServerList
		bind:this={list}
		{status}
		servers={shown}
		fleet={usage}
		serverHref={(server) => `${here}/${server.id}`}
		offlineNodes={variant === 'node-offline' ? [OFFLINE_NODE] : []}
		emptyDescription="Create a server to see it here."
		onRetry={() => goto(here)}
		onPower={power}
	>
		{#snippet actions()}
			<Button variant="secondary" class="max-md:hidden" onclick={() => notInPreview('Selecting')}>
				Select
			</Button>
			<Button onclick={() => notInPreview('Creating a server')}>
				<PlusIcon aria-hidden="true" />
				<span>New<span class="max-md:hidden">&nbsp;server</span></span>
			</Button>
		{/snippet}
	</ServerList>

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
		<a href={resolve('/(dev)/design')} class="underline underline-offset-4 hover:text-text">
			Design system
		</a>
	</footer>
</AppShell>
