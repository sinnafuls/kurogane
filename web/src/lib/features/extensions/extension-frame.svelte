<!--
	One page of an extension in a sandboxed frame. It reads its properties once: give it a key
	to show another page.
-->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { getSession } from '#lib/features/shell/session.js';
	import { hostFrame, openLink, type FrameOptions } from './host.js';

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
	/** A link the frame asked for that waits for the person's own click. */
	let asked = $state<string>();
	let height = $state<number>();
	/** A row under the console that has nothing to show takes no room. */
	const empty = $derived(place === 'console.below' && height === 0 && !asked && !stopped);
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
				onStopped: (why) => {
					stopped = why;
					asked = undefined;
				},
				onAsk: (url) => (asked = url),
				onHeight: (px) => (height = px),
				onSessionEnded: session.ended
			})
		)
	);
</script>

<div class={['min-w-0', empty && 'invisible absolute w-full']} data-empty={empty || undefined}>
	<div bind:this={container} class="min-w-0"></div>
	<div role="status">
		{#if asked}
			<div class="flex flex-wrap items-center gap-2 text-[13px]">
				<p class="min-w-0 flex-1 basis-56 wrap-anywhere text-text-secondary">
					{shownName} wants to open
					<span class="font-mono text-text"><UntrustedText text={asked} /></span>
				</p>
				<Button
					variant="secondary"
					onclick={() => {
						openLink(asked!);
						asked = undefined;
					}}
				>
					Open link
				</Button>
				<Button variant="ghost" onclick={() => (asked = undefined)}>Dismiss</Button>
			</div>
		{/if}
	</div>
	{#if stopped}
		<p class="text-[13px] wrap-anywhere text-text-secondary" role="status">
			The extension {shownName}
			{reasons[stopped]} Reload the page to try again.
		</p>
	{/if}
</div>
