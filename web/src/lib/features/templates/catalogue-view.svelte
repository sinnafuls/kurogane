<!-- The game servers that are added as templates with one click. For admins. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { CatalogueApi, CatalogueEntry } from '#lib/api/admin.js';
	import type { Failure } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import RootDialog from './root-dialog.svelte';

	interface Props {
		api: CatalogueApi;
		templateHref: (id: string) => string;
	}

	let { api, templateHref }: Props = $props();

	let entries = $state.raw<CatalogueEntry[]>();
	let failure = $state.raw<Failure>();
	/** The entry being added, so that its button spins. */
	let adding = $state<string>();
	let asking = $state.raw<CatalogueEntry>();
	let confirming = $state(false);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) entries = result.data;
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	const groups = $derived(Map.groupBy(entries ?? [], (entry) => entry.group));

	async function add(entry: CatalogueEntry, acceptRoot: boolean) {
		if (adding) return;
		adding = entry.id;
		const result = await api.add(entry.id, acceptRoot);
		adding = undefined;
		if (result.ok) {
			const made = result.data.template.id;
			entries = entries?.map((other) =>
				other.id === entry.id ? { ...other, template_id: made } : other
			);
			toast(`${entry.name} added`);
			return;
		}
		toast.error(`Could not add ${entry.name}. ${result.message}`);
		// Someone else added it in the meantime.
		if (result.code === 'conflict') await load();
	}

	function pick(entry: CatalogueEntry) {
		if (!entry.needs_root) {
			void add(entry, false);
			return;
		}
		asking = entry;
		confirming = true;
	}
</script>

<PageHeader
	title="Template catalogue"
	description="Game servers that have been installed and tried. An added template can be changed like any other."
/>

<LoadState what="catalogue" {failure} loading={!entries} onRetry={load}>
	{#each groups as [group, list] (group)}
		<section class="flex flex-col gap-2" aria-label={group}>
			<h2 class="text-sm font-semibold">{group}</h2>
			<ul class="overflow-hidden rounded-lg border border-border bg-surface">
				{#each list as entry (entry.id)}
					<li
						class="flex flex-wrap items-center justify-between gap-3 border-b border-border px-4 py-4 last:border-0 sm:px-5"
					>
						<div class="flex min-w-0 flex-1 basis-64 flex-col gap-0.5 text-[13px]">
							<h3 class="text-sm font-medium">{entry.name}</h3>
							<p class="text-text-secondary">{entry.description}</p>
							{#if entry.needs_root}
								<p class="text-warning">Its install script runs as root.</p>
							{/if}
							{#if entry.notes.length > 0}
								<details class="text-text-secondary">
									<summary class="cursor-pointer">What to look at before using it</summary>
									<ul class="list-disc pl-5">
										{#each entry.notes as note, index (index)}
											<li class="wrap-anywhere"><UntrustedText text={note} /></li>
										{/each}
									</ul>
								</details>
							{/if}
						</div>
						{#if entry.template_id}
							<Button variant="secondary" href={templateHref(entry.template_id)}>
								View template<span class="sr-only"> {entry.name}</span>
							</Button>
						{:else}
							<Button
								loading={adding === entry.id}
								disabled={adding !== undefined && adding !== entry.id}
								onclick={() => pick(entry)}
							>
								Add<span class="sr-only"> {entry.name}</span>
							</Button>
						{/if}
					</li>
				{/each}
			</ul>
		</section>
	{/each}
</LoadState>

<RootDialog
	bind:open={confirming}
	action="Add template"
	onConfirm={() => {
		if (asking) void add(asking, true);
	}}
/>
