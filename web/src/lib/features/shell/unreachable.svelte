<script lang="ts">
	import UnplugIcon from '@lucide/svelte/icons/unplug';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';

	interface Props {
		/** Asks the panel again. The button shows progress until it settles. */
		onRetry: () => Promise<unknown>;
	}

	let { onRetry }: Props = $props();

	let retrying = $state(false);

	async function retry() {
		retrying = true;
		try {
			await onRetry();
		} finally {
			retrying = false;
		}
	}
</script>

<main class="flex min-h-svh items-center justify-center px-6 py-12">
	<Empty.Root class="max-w-sm flex-none">
		<Empty.Header>
			<Empty.Media variant="icon"><UnplugIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h1>Cannot reach the panel</h1></Empty.Title>
			<Empty.Description>
				The panel did not answer. Check your connection, or that the panel is running, then try
				again. You have not been signed out.
			</Empty.Description>
		</Empty.Header>
		<Empty.Content>
			<Button variant="secondary" loading={retrying} onclick={retry}>Retry</Button>
		</Empty.Content>
	</Empty.Root>
</main>
