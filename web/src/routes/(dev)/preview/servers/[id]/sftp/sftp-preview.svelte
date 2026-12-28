<!--
	The SFTP page with sample data. It is not drawn. Loaded only under `vite dev`.
	`?state=` shows the other states: none, loading, error, no-sftp, node-offline, suspended,
	forbidden, sftp-only, refused, limited, unknown, slow.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import type { ServerPage } from '#lib/features/console/server-nav.js';
	import SftpView from '#lib/features/sftp/sftp-view.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import { find, viewer } from '../sample.js';
	import { sampleSftp } from './sample.js';

	let { id }: { id: string } = $props();

	const here = $derived(resolve('/(dev)/preview/servers/[id]/sftp', { id }));
	const consoleHref = $derived(resolve('/(dev)/preview/servers/[id]', { id }));
	const filesHref = $derived(resolve('/(dev)/preview/servers/[id]/files', { id }));
	const variant = $derived(page.url.searchParams.get('state'));
	const sample = untrack(() => find(id))!;

	const api = $derived(sampleSftp(variant));
	const header = $derived(
		variant === 'node-offline' ? { ...sample.server, state: 'unknown' as const } : sample.server
	);
	// Someone with files.sftp and not files.read sees no Files entry.
	const pages: ServerPage[] | undefined = $derived(
		variant === 'sftp-only' ? ['console', 'sftp'] : undefined
	);

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	{#if variant !== 'forbidden'}
		<title>{sample.server.name} · SFTP · Kurogane</title>
	{/if}
</svelte:head>

{#if variant === 'forbidden'}
	<!-- Without files.sftp there is no such page. -->
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={viewer}
		pageHref={(target) => {
			if (target === 'console') return consoleHref;
			if (target === 'files') return filesHref;
			return target === 'sftp' ? here : `${here}#${target}`;
		}}
		current="sftp"
		{pages}
		back={{ label: 'All servers', href: resolve('/(dev)/preview/servers') }}
		breadcrumbs={[
			{ label: 'Servers', href: resolve('/(dev)/preview/servers') },
			{ label: sample.server.name, href: consoleHref },
			{ label: 'SFTP' }
		]}
		onSignOut={() => notInPreview('Signing out')}
		onSearch={() => notInPreview('Search')}
		title="SFTP"
		server={header}
		onPower={() => notInPreview('Power')}
	>
		{#key api}
			<SftpView
				{api}
				blocked={variant === 'node-offline'
					? 'offline'
					: variant === 'suspended'
						? 'suspended'
						: undefined}
				onFailure={() => {}}
			/>
		{/key}
	</ServerShell>
{/if}
