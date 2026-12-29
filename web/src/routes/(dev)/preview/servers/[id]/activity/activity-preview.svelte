<!--
	The activity page of design 18 with sample data. Loaded only under `vite dev`. `?state=`
	shows the other states: member (no addresses), empty, loading, error.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import AuditView from '#lib/features/audit/audit-view.svelte';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import type { ServerPage } from '#lib/features/console/server-nav.js';
	import PreviewStates from '../../../account/preview-states.svelte';
	import { sampleAudit, sin } from '../../../account/sample.js';
	import { find } from '../sample.js';

	let { id }: { id: string } = $props();

	const variants = [
		{ state: null, label: 'Owner' },
		{ state: 'member', label: 'Member' },
		{ state: 'empty', label: 'Empty' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'error', label: 'Error' }
	];

	const here = $derived(resolve('/(dev)/preview/servers/[id]/activity', { id }));
	const consoleHref = $derived(resolve('/(dev)/preview/servers/[id]', { id }));
	const variant = untrack(() => page.url.searchParams.get('state'));
	const sample = untrack(() => find(id))!;
	const api = sampleAudit(variant, sample.server.name);

	const pages: ServerPage[] = ['console', 'files', 'sftp', 'startup', 'members', 'activity'];

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	<title>{sample.server.name} · Activity · Kurogane</title>
</svelte:head>

<ServerShell
	user={variant === 'member' ? { ...sin, is_admin: false } : sin}
	pageHref={(target) => {
		if (target === 'console') return consoleHref;
		if (target === 'files') return resolve('/(dev)/preview/servers/[id]/files', { id });
		if (target === 'sftp') return resolve('/(dev)/preview/servers/[id]/sftp', { id });
		if (target === 'startup') return resolve('/(dev)/preview/servers/[id]/startup', { id });
		if (target === 'members') return resolve('/(dev)/preview/servers/[id]/members', { id });
		return here;
	}}
	current="activity"
	{pages}
	back={{ label: 'All servers', href: resolve('/(dev)/preview/servers') }}
	breadcrumbs={[
		{ label: 'Servers', href: resolve('/(dev)/preview/servers') },
		{ label: sample.server.name, href: consoleHref },
		{ label: 'Activity' }
	]}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
	title="Activity"
	server={sample.server}
	onPower={() => notInPreview('Power')}
>
	<div class="mx-auto flex w-full max-w-[1240px] flex-col gap-5 p-4 md:px-6 md:py-6">
		<AuditView {api} scope="server" />
		<PreviewStates {variants} />
	</div>
</ServerShell>
