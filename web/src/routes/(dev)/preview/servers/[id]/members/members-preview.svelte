<!--
	The members page of design 17 with sample data, and what the design does not show: adding,
	removing, leaving, and what the viewer may not tick. Loaded only under `vite dev`.
	`?state=` picks who is looking and the other states: owner, manager, alone, forbidden,
	limited, save-fails, loading, error. `juno` and `halvard` can be added.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import type { ServerPage } from '#lib/features/console/server-nav.js';
	import LeaveServerDialog from '#lib/features/members/leave-server-dialog.svelte';
	import MembersView from '#lib/features/members/members-view.svelte';
	import PreviewStates from '../../../account/preview-states.svelte';
	import { sampleMembers } from '../../../account/sample.js';
	import { find } from '../sample.js';

	let { id }: { id: string } = $props();

	const variants = [
		{ state: null, label: 'Admin' },
		{ state: 'owner', label: 'Owner' },
		{ state: 'manager', label: 'Member who manages' },
		{ state: 'forbidden', label: 'Member who does not' },
		{ state: 'alone', label: 'Nobody else' },
		{ state: 'limited', label: 'Too many attempts' },
		{ state: 'save-fails', label: 'Save fails' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'error', label: 'Error' }
	];

	const here = $derived(resolve('/(dev)/preview/servers/[id]/members', { id }));
	const consoleHref = $derived(resolve('/(dev)/preview/servers/[id]', { id }));
	const variant = untrack(() => page.url.searchParams.get('state'));
	const sample = untrack(() => find(id))!;
	const { api, viewer } = sampleMembers(variant);

	const pages: ServerPage[] = ['console', 'files', 'sftp', 'startup', 'members', 'activity'];
	let leaving = $state(false);

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	<title>{sample.server.name} · Members · Kurogane</title>
</svelte:head>

<ServerShell
	user={viewer}
	pageHref={(target) => {
		if (target === 'console') return consoleHref;
		if (target === 'files') return resolve('/(dev)/preview/servers/[id]/files', { id });
		if (target === 'sftp') return resolve('/(dev)/preview/servers/[id]/sftp', { id });
		if (target === 'startup') return resolve('/(dev)/preview/servers/[id]/startup', { id });
		if (target === 'activity') return resolve('/(dev)/preview/servers/[id]/activity', { id });
		return here;
	}}
	current="members"
	{pages}
	back={{ label: 'All servers', href: resolve('/(dev)/preview/servers') }}
	breadcrumbs={[
		{ label: 'Servers', href: resolve('/(dev)/preview/servers') },
		{ label: sample.server.name, href: consoleHref },
		{ label: 'Members' }
	]}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
	title="Members"
	server={sample.server}
	onPower={() => notInPreview('Power')}
	onLeave={variant === 'forbidden' || variant === 'manager' ? () => (leaving = true) : undefined}
>
	<div class="mx-auto flex w-full max-w-[1240px] flex-col gap-5 p-4 md:px-6 md:py-6">
		<MembersView {api} {viewer} onLeft={() => notInPreview('Going back to your servers')} />
		<PreviewStates {variants} />
	</div>

	<LeaveServerDialog
		bind:open={leaving}
		{api}
		userId={viewer.id}
		serverName={sample.server.name}
		onLeft={() => notInPreview('Going back to your servers')}
	/>
</ServerShell>
