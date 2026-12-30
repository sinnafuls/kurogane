<!--
	One page of an extension in a sandboxed frame. It reads its properties once: give it a key
	to show another page.
-->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { hostFrame, type FrameOptions } from './host.js';

	type Props = Pick<FrameOptions, 'page' | 'extension' | 'name' | 'serverId'> & {
		place: FrameOptions['slot'];
		/** The page's own title, where it has one. */
		title?: string | null;
		permissions: FrameOptions['person']['permissions'];
	};

	let { page, extension, name, place, serverId, title, permissions }: Props = $props();

	const session = getSession();
	const shownName = $derived(visibleText(name));

	let stopped = $state<Parameters<FrameOptions['onStopped']>[0]>();
	let container: HTMLElement;

	const reasons = {
		silent: 'did not load.',
		left: 'left its page and was closed.',
		flood: 'sent too many messages and was closed.'
	};

	onMount(() =>
		untrack(() =>
			hostFrame(container, {
				page,
				title: title ? `${visibleText(title)} (${shownName})` : shownName,
				extension,
				name,
				slot: place,
				serverId,
				person: { username: session.user.username, permissions },
				onStopped: (why) => (stopped = why),
				onSessionEnded: session.ended
			})
		)
	);
</script>

<div bind:this={container} class="min-w-0"></div>
{#if stopped}
	<p class="text-[13px] wrap-anywhere text-text-secondary" role="status">
		The extension {shownName}
		{reasons[stopped]} Reload the page to try again.
	</p>
{/if}
