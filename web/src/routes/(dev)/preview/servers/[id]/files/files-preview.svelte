<!--
	The files page of design 05 with sample data, and the parts that are not drawn. Loaded only
	under `vite dev`. `?state=loading|error|node-offline|installing|readonly|empty|truncated|many`
	shows the other states.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { MediaQuery } from 'svelte/reactivity';
	import { toast } from 'svelte-sonner';
	import { untrack } from 'svelte';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import FileTools from '#lib/features/files/file-tools.svelte';
	import FilesView from '#lib/features/files/files-view.svelte';
	import type { FilesServer } from '#lib/features/files/types.js';
	import { find, viewer } from '../sample.js';
	import { sampleFiles } from './sample.js';

	let { id }: { id: string } = $props();

	const here = $derived(resolve('/(dev)/preview/servers/[id]/files', { id }));
	const consoleHref = $derived(resolve('/(dev)/preview/servers/[id]', { id }));
	const sftpHref = $derived(resolve('/(dev)/preview/servers/[id]/sftp', { id }));
	const variant = $derived(page.url.searchParams.get('state'));
	const sample = untrack(() => find(id))!;

	const api = $derived(sampleFiles(variant));
	const header = $derived(
		variant === 'node-offline'
			? { ...sample.server, state: 'unknown' as const }
			: variant === 'installing'
				? { ...sample.server, state: 'installing' as const }
				: sample.server
	);
	const server: FilesServer = $derived({
		name: header.name,
		canWrite: variant !== 'readonly',
		sftpHref: variant === 'readonly' ? undefined : sftpHref,
		blocked:
			variant === 'node-offline' ? 'offline' : variant === 'installing' ? 'installing' : undefined,
		running: header.state === 'running'
	});

	const phone = new MediaQuery('(max-width: 767.98px)');

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	<title>{sample.server.name} · Files · Kurogane</title>
</svelte:head>

<ServerShell
	user={viewer}
	pageHref={(target) => {
		if (target === 'console') return consoleHref;
		if (target === 'files') return here;
		return target === 'sftp' ? sftpHref : `${here}#${target}`;
	}}
	current="files"
	back={{ label: 'All servers', href: resolve('/(dev)/preview/servers') }}
	breadcrumbs={[
		{ label: 'Servers', href: resolve('/(dev)/preview/servers') },
		{ label: sample.server.name, href: consoleHref },
		{ label: 'Files' }
	]}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
	title="Files"
	server={header}
	onPower={() => notInPreview('Power')}
	bare={phone.current && page.url.searchParams.has('file')}
>
	{#key api}
		<FilesView {api} {server} tools={FileTools} onFailure={() => {}} />
	{/key}
</ServerShell>
