<!--
	A search over the sources, with the results as the panel merged them. A source that did not
	answer is named above what the others found.
-->
<script lang="ts">
	import { onMount, untrack, type Snippet } from 'svelte';
	import { iconUrl, type ContentItem, type ContentSearch } from '#lib/api/content.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { secure, sourceNames } from './words.js';

	interface Props {
		serverId: string;
		/** What is searched for, such as "plugins". */
		what: string;
		/** A new search begins when this changes, such as with the source chosen. */
		scope: string;
		search: (text: string, page: number) => Promise<Result<ContentSearch>>;
		onFailure: (failure: Failure) => void;
		/** What can be done with one result. */
		action: Snippet<[ContentItem]>;
	}

	let { serverId, what, scope, search, onFailure, action }: Props = $props();

	let typed = $state('');
	/** What the results shown are of. */
	let text = '';
	let items = $state.raw<ContentItem[]>();
	let problems = $state.raw<ContentSearch['problems']>([]);
	let page = $state(1);
	let more = $state(false);
	let failure = $state.raw<Failure>();
	let unmore = $state('');
	let pending = $state(false);
	let broken = $state<Record<string, boolean>>({});
	// Only the newest search is shown.
	let asked = 0;

	const keyOf = (item: ContentItem) => `${item.source}:${item.project_id}`;

	async function load(next: number) {
		const mine = ++asked;
		unmore = '';
		pending = true;
		if (next === 1) {
			items = undefined;
			failure = undefined;
		}
		const result = await search(text, next);
		if (mine !== asked) return;
		pending = false;
		if (!result.ok) {
			onFailure(result);
			if (next === 1) failure = result;
			else unmore = result.message;
			return;
		}
		page = next;
		const before = next === 1 ? [] : (items ?? []);
		const known = before.map(keyOf);
		items = [...before, ...result.data.items.filter((item) => !known.includes(keyOf(item)))];
		problems = result.data.problems;
		more = result.data.more;
	}

	let mounted = $state(false);
	onMount(() => void (mounted = true));
	$effect(() => {
		void scope;
		if (mounted) untrack(() => void load(1));
	});

	function submit(event: SubmitEvent) {
		event.preventDefault();
		text = typed.trim();
		void load(1);
	}
</script>

<form role="search" onsubmit={submit} class="flex gap-2">
	<Input
		type="search"
		bind:value={typed}
		maxlength={100}
		aria-label="Search {what}"
		placeholder="Search {what}"
	/>
	<Button type="submit" variant="secondary">Search</Button>
</form>

{#each problems as one (one.source)}
	<Alert.Root>
		<Alert.Title>{sourceNames[one.source]} did not answer</Alert.Title>
		<Alert.Description class="wrap-anywhere">
			<UntrustedText text={one.problem} />
		</Alert.Description>
	</Alert.Root>
{/each}

<LoadState what="results" {failure} loading={!items} onRetry={() => void load(1)}>
	{#if items?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Title><h3>Nothing found</h3></Empty.Title>
				<Empty.Description>Try other words.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul aria-label="Results" class="rounded-lg border border-border bg-surface">
			{#each items ?? [] as item (keyOf(item))}
				<li
					class="flex flex-wrap items-center gap-3 border-t border-border p-3 first:border-t-0 sm:px-4"
				>
					<span
						aria-hidden="true"
						class="flex size-11 flex-none items-center justify-center overflow-hidden rounded-lg border border-border-strong bg-well font-mono text-sm font-semibold"
					>
						{#if item.icon_url && !broken[keyOf(item)]}
							<img
								src={iconUrl(serverId, item.icon_url)}
								alt=""
								loading="lazy"
								class="size-full object-cover"
								onerror={() => (broken[keyOf(item)] = true)}
							/>
						{:else}
							{visibleText(item.title).slice(0, 2)}
						{/if}
					</span>
					<div class="flex min-w-0 flex-1 basis-48 flex-col gap-0.5 text-[13px]">
						<p class="wrap-anywhere">
							<span class="text-sm font-medium"><UntrustedText text={item.title} /></span>
							<span class="ml-1 text-text-secondary">
								{#if secure(item.page_url)}
									<a
										href={secure(item.page_url)}
										target="_blank"
										rel="noreferrer"
										class="underline underline-offset-2"
									>
										{sourceNames[item.source]}<span class="sr-only">
											page of {visibleText(item.title)}
										</span>
									</a>
								{:else}
									{sourceNames[item.source]}
								{/if}
								{#if item.also.length > 0}
									(also on {item.also.map((one) => sourceNames[one.source]).join(', ')})
								{/if}
							</span>
						</p>
						<p class="wrap-anywhere text-text-secondary"><UntrustedText text={item.summary} /></p>
						{#if item.side === 'client'}
							<p class="text-warning">Only does something on players' computers.</p>
						{/if}
					</div>
					<div class="ml-auto">{@render action(item)}</div>
				</li>
			{/each}
		</ul>
		{#if unmore}
			<p role="alert" class="text-[13px] text-danger">{unmore}</p>
		{/if}
		{#if more && page < 50}
			<Button
				variant="secondary"
				class="self-start"
				loading={pending}
				onclick={() => void load(page + 1)}
			>
				More results
			</Button>
		{/if}
	{/if}
</LoadState>
