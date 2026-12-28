<!--
	Asks before a navigation that would lose what was typed. Closing or reloading the tab gets
	the browser's own question.
-->
<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import type { Snippet } from 'svelte';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';

	interface Props {
		/** Whether there is something to lose. */
		when: boolean;
		title?: string;
		/** What is lost, in a sentence. */
		children: Snippet;
	}

	let { when, title = 'Leave without saving?', children }: Props = $props();

	/** Where the person was going. */
	let leaving = $state.raw<URL>();
	let meant = false;

	beforeNavigate((navigation) => {
		if (!when || meant) return;
		navigation.cancel();
		if (!navigation.willUnload && navigation.to) leaving = navigation.to.url;
	});

	/** Runs a navigation that is meant, such as the one after saving. */
	export async function pass(run: () => Promise<unknown>): Promise<void> {
		meant = true;
		try {
			await run();
		} finally {
			meant = false;
		}
	}

	async function leave() {
		const to = leaving;
		leaving = undefined;
		if (!to) return;
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		await pass(() => goto(to));
	}
</script>

<AlertDialog.Root
	open={leaving !== undefined}
	onOpenChange={(value) => {
		if (!value) leaving = undefined;
	}}
>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>{title}</AlertDialog.Title>
			<AlertDialog.Description>{@render children()}</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Stay</AlertDialog.Cancel>
			<Button variant="destructive" onclick={leave}>Leave</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
