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
	import RollBack from './roll-back.svelte';
	import { isOpen, loadChange } from './state.svelte.js';
	import { cancellable, statusWords, steps } from './words.js';

	interface Props {
		serverId: string;
		change: Change;
		/** Whether the viewer may cancel and roll back. */
		manage: boolean;
	}

	let { serverId, change, manage }: Props = $props();

	const uid = $props.id();
	const open = $derived(isOpen(change.status));
	const words = $derived(statusWords[change.status]);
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

	/** A link from a mod's page, which is followed only where it is a web address. */
	const web = (url: string) => (/^https:\/\//i.test(url) ? url : undefined);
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
					{index + 1}. {statusWords[step].label}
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
	{#each change.notes as note, index (index)}
		<p class="wrap-anywhere text-warning"><UntrustedText text={note} /></p>
	{/each}

	{#if change.blocked?.length}
		<div class="flex flex-col gap-1">
			<p>These files have to be downloaded by hand, from their own pages:</p>
			<ul class="flex list-disc flex-col gap-1 pl-5">
				{#each change.blocked as file, index (index)}
					<li class="wrap-anywhere">
						{#if web(file.page_url)}
							<a
								href={web(file.page_url)}
								target="_blank"
								rel="noopener noreferrer"
								class="underline underline-offset-2"
							>
								<UntrustedText text={file.name} />
							</a>
						{:else}
							<UntrustedText text={file.name} />
						{/if}
						{#if file.received}<span class="text-text-secondary">(received)</span>{/if}
					</li>
				{/each}
			</ul>
		</div>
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
