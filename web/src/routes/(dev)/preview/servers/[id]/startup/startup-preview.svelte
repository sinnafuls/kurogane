<!--
	The Startup page of design 16 with sample data. Loaded only under `vite dev`.
	`?state=` shows the other states: member, read-only, upgrade, own-command, one-image, many,
	hostile, refused, conflict, node-offline, installing, suspended, loading, error.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import StartupView from '#lib/features/startup/startup-view.svelte';
	import { find, viewer } from '../sample.js';
	import { sampleStartup } from './sample.js';

	let { id }: { id: string } = $props();

	const variants = [
		{ state: null, label: 'Admin' },
		{ state: 'member', label: 'Member' },
		{ state: 'read-only', label: 'Read only' },
		{ state: 'upgrade', label: 'Upgrade ready' },
		{ state: 'own-command', label: 'Own command' },
		{ state: 'one-image', label: 'One image' },
		{ state: 'many', label: 'Many settings' },
		{ state: 'hostile', label: 'Hostile text' },
		{ state: 'refused', label: 'Value refused' },
		{ state: 'conflict', label: 'Save refused' },
		{ state: 'node-offline', label: 'Node offline' },
		{ state: 'installing', label: 'Installing' },
		{ state: 'suspended', label: 'Suspended' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'error', label: 'Error' }
	];

	const here = $derived(resolve('/(dev)/preview/servers/[id]/startup', { id }));
	const consoleHref = $derived(resolve('/(dev)/preview/servers/[id]', { id }));
	const variant = untrack(() => page.url.searchParams.get('state'));
	const sample = untrack(() => find(id))!;

	const admin = variant !== 'member' && variant !== 'read-only' && variant !== 'suspended';
	const api = sampleStartup(variant, admin);
	const header =
		variant === 'node-offline'
			? { ...sample.server, state: 'unknown' as const }
			: variant === 'installing'
				? { ...sample.server, state: 'installing' as const }
				: sample.server;
	const blocked =
		variant === 'node-offline'
			? ('offline' as const)
			: variant === 'installing' || variant === 'suspended'
				? variant
				: undefined;

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	<title>{sample.server.name} · Startup · Kurogane</title>
</svelte:head>

<ServerShell
	user={admin ? viewer : { ...viewer, is_admin: false }}
	pageHref={(target) => {
		if (target === 'console') return consoleHref;
		if (target === 'files') return resolve('/(dev)/preview/servers/[id]/files', { id });
		if (target === 'sftp') return resolve('/(dev)/preview/servers/[id]/sftp', { id });
		return target === 'startup' ? here : `${here}#${target}`;
	}}
	current="startup"
	pages={['console', 'files', 'sftp', 'startup']}
	back={{ label: 'All servers', href: resolve('/(dev)/preview/servers') }}
	breadcrumbs={[
		{ label: 'Servers', href: resolve('/(dev)/preview/servers') },
		{ label: sample.server.name, href: consoleHref },
		{ label: 'Startup' }
	]}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
	title="Startup"
	server={header}
	onPower={() => notInPreview('Power')}
>
	<StartupView
		{api}
		{admin}
		canWrite={variant !== 'read-only'}
		canCommand={admin}
		{blocked}
		reinstall={admin && !blocked
			? {
					name: sample.server.name,
					run: async () => {
						notInPreview('Reinstalling');
						return { ok: true, data: undefined };
					}
				}
			: undefined}
	/>

	<footer
		class="mx-auto mt-auto flex w-full max-w-[1240px] flex-wrap gap-x-4 gap-y-1 border-t border-border-subtle px-4 py-4 text-xs text-text-tertiary md:px-6"
	>
		<span>Preview with sample data.</span>
		<nav aria-label="Preview states" class="flex flex-wrap gap-x-3">
			{#each variants as option (option.label)}
				<a
					href={option.state ? `${here}?state=${option.state}` : here}
					data-sveltekit-reload
					aria-current={variant === option.state ? 'page' : undefined}
					class="underline-offset-4 hover:text-text hover:underline aria-[current=page]:text-text-secondary"
				>
					{option.label}
				</a>
			{/each}
		</nav>
	</footer>
</ServerShell>
