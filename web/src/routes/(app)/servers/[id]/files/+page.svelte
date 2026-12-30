<script lang="ts">
	import { filesApi } from '#lib/api/files.js';
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import FileTools from '#lib/features/files/file-tools.svelte';
	import FilesView from '#lib/features/files/files-view.svelte';
	import type { FilesServer } from '#lib/features/files/types.js';
	import { resolve } from '$app/paths';

	const context = getServerContext();
	const api = filesApi(context.id);
	const sftp = resolve('/(app)/servers/[id]/sftp', { id: context.id });

	const files: FilesServer = $derived.by(() => {
		const server = context.loaded;
		const { state } = server.status;
		return {
			name: server.name,
			canWrite: server.permissions.includes('files.write'),
			sftpHref: server.permissions.includes('files.sftp') ? sftp : undefined,
			blocked:
				state === 'unknown'
					? 'offline'
					: state === 'created' || state === 'installing'
						? 'installing'
						: openChange(server.id)
							? 'changing'
							: undefined,
			running: state === 'running'
		};
	});
</script>

<FilesView {api} server={files} tools={FileTools} onFailure={context.refused} />
