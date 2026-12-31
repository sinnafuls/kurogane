<!--
	One change of a server: where it stands, what to know about it and what can be done. It
	knows nothing of what the change is of, so every kind of change is shown with it.
-->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { cancelChange, type Change } from '#lib/api/changes.js';
	import Pill from '#lib/components/app/pill.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import BlockedFiles from './blocked-files.svelte';
	import RollBack from './roll-back.svelte';
	import { isOpen, loadChange } from './state.svelte.js';
	import { cancellable, statusWords, steps } from './words.js';

	interface Props {
		serverId: string;
		change: Change;
		/** Whether the viewer may cancel and roll back. */
		manage: boolean;
		/** Whether the viewer may upload the files a pack waits for. */
		bring?: boolean;
	}

	let { serverId, change, manage, bring = false }: Props = $props();

	const uid = $props.id();
	const open = $derived(isOpen(change.status));
	// A wipe installs nothing: that step of it removes the files.
	const wordsOf = (status: Change['status']) =>
		change.kind === 'wipe' && status === 'installing'
			? { tone: statusWords.installing.tone, label: 'Removing files' }
			: statusWords[status];
	const words = $derived(wordsOf(change.status));
	const all = $derived(steps(change.status));
	const at = $derived(all.indexOf(change.status));
	let pending = $state(false);

	async function cancel() {
		pending = true;
		const result = await cancelChange(serverId, change.id);
		if (!result.ok && result.code !== 'unauthenticated') toast.error(result.message);
		await loadChange(serverId);
		pending = false;
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4 text-[13px] sm:px-5"
>
	<div class="flex flex-wrap items-center gap-x-3 gap-y-1.5">
		<h2 id="{uid}-title" class="text-[15px] leading-[22px] font-semibold wrap-anywhere">
			Change: <UntrustedText text={change.title} />
		</h2>
		<span role="status"><Pill tone={words.tone} label={words.label} /></span>
	</div>

	{#if at >= 0}
		<ol aria-label="Steps" class="flex flex-wrap gap-x-4 gap-y-1">
			{#each all as step, index (step)}
				<li
					aria-current={index === at ? 'step' : undefined}
					class={index === at
						? 'font-medium text-text'
						: index < at
							? 'text-text-secondary'
							: 'text-text-tertiary'}
				>
					{index + 1}. {wordsOf(step).label}
				</li>
			{/each}
		</ol>
	{/if}
	{#if open}
		<Progress value={change.progress ?? 0} aria-label="Progress of {visibleText(change.title)}" />
		<p class="text-text-secondary">
			The server cannot be started or changed until this is over. Killing it fails the change.
		</p>
	{/if}

	{#if change.error}
		<Alert.Root variant="destructive">
			<Alert.Description class="wrap-anywhere">
				<UntrustedText text={change.error} />
			</Alert.Description>
		</Alert.Root>
	{/if}
	{#if change.kind === 'wipe' && change.notes.length > 1}
		<!-- How many, then the names, which are many. -->
		<p class="text-text-secondary"><UntrustedText text={change.notes[0]} /></p>
		<details>
			<summary class="flex min-h-(--control-height) cursor-pointer items-center">
				Removed files
			</summary>
			<ul class="max-h-64 overflow-auto font-mono text-xs text-text-secondary">
				{#each change.notes.slice(1) as note, index (index)}
					<li class="wrap-anywhere"><UntrustedText text={note} /></li>
				{/each}
			</ul>
		</details>
	{:else}
		{#each change.notes as note, index (index)}
			<p class="wrap-anywhere text-warning"><UntrustedText text={note} /></p>
		{/each}
	{/if}

	{#if change.blocked?.length}
		<BlockedFiles {serverId} {change} {bring} />
	{/if}

	{#if !manage && bring && (cancellable(change.status) || change.can_roll_back)}
		<p class="text-text-secondary">
			Cancelling and rolling back take the server's owner, an admin or a member who may reinstall
			it.
		</p>
	{/if}
	{#if manage && (cancellable(change.status) || change.can_roll_back)}
		<div class="flex flex-wrap gap-2">
			{#if cancellable(change.status)}
				<Button variant="secondary" loading={pending} onclick={cancel}>Cancel the change</Button>
			{/if}
			{#if change.can_roll_back}
				<RollBack {serverId} {change} />
			{/if}
		</div>
	{/if}
</section>
