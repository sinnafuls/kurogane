<!-- The pack a Minecraft server has, the search for others and the upload of a pack file. -->
<script lang="ts">
	import UploadIcon from '@lucide/svelte/icons/upload';
	import { tick, untrack } from 'svelte';
	import { currentPack, searchPacks, type CurrentPack, type Source } from '#lib/api/content.js';
	import { getStartup, type Failure, type Server } from '#lib/api/panel.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { stamp } from '#lib/features/audit/describe.js';
	import { latestChange } from '#lib/features/changes/state.svelte.js';
	import PackPanel from './pack-panel.svelte';
	import ProjectSearch from './project-search.svelte';
	import UploadPack from './upload-pack.svelte';
	import { blockedWhy, sourceNames, turnedOff } from './words.js';

	interface Props {
		server: Server;
		onFailure: (failure: Failure) => void;
	}

	let { server, onFailure }: Props = $props();

	let current = $state.raw<CurrentPack | null>(null);
	let unread = $state('');
	let accepted = $state(false);
	let source = $state<Source | ''>('');
	let chosen = $state.raw<{ source: Source; projectId: string; version?: string }>();
	let uploading = $state(false);
	let off = $state(false);
	let panel = $state<HTMLElement>();

	const manage = $derived(server.permissions.includes('mods.install') && !off);
	const why = $derived(off ? turnedOff : blockedWhy(server));

	function failed(refusal: Failure) {
		if (refusal.code === 'forbidden' && server.permissions.includes('mods.install')) off = true;
		else onFailure(refusal);
	}

	async function load() {
		const [pack, startup] = await Promise.all([currentPack(server.id), getStartup(server.id)]);
		// Where the answer cannot be told, the question is asked.
		accepted =
			startup.ok &&
			startup.data.variables.some((one) => one.key === 'EULA' && one.value === 'true');
		if (pack.ok) {
			current = pack.data;
			unread = '';
		} else {
			onFailure(pack);
			unread = pack.message;
		}
	}

	const moved = $derived.by(() => {
		const change = latestChange(server.id);
		return `${change?.id} ${change?.status}`;
	});
	$effect(() => {
		void moved;
		untrack(() => void load());
	});

	async function choose(next: NonNullable<typeof chosen>) {
		chosen = next;
		await tick();
		panel?.focus();
	}
</script>

<PageHeader
	title="Install a modpack"
	description="The right loader, Java version and server files are picked for you."
	level={2}
>
	{#snippet actions()}
		{#if manage && !unread && server.permissions.includes('files.write')}
			<Button variant="secondary" onclick={() => (uploading = true)}>
				<UploadIcon aria-hidden="true" />
				Upload a pack file
			</Button>
		{/if}
	{/snippet}
</PageHeader>

{#if why}
	<p class="text-[13px] text-text-secondary">{why}</p>
{/if}

{#if unread}
	<div role="alert" class="flex flex-col items-start gap-2 text-[13px]">
		<p>Could not read the installed pack. {unread}</p>
		<Button variant="secondary" onclick={() => void load()}>Retry</Button>
	</div>
{:else if current}
	<section
		aria-labelledby="installed-pack"
		class="flex flex-col gap-2 rounded-lg border border-border bg-surface p-4 text-[13px]"
	>
		<h3 id="installed-pack" class="text-[15px] font-semibold wrap-anywhere">
			Installed: <UntrustedText text={current.name} />
		</h3>
		<p class="wrap-anywhere text-text-secondary">
			<UntrustedText text={current.version_name} />
			{current.source ? `from ${sourceNames[current.source]}` : 'from a file'},
			{stamp(Date.parse(current.installed_at), Date.now())}
		</p>
		{#if current.update && current.source && current.project_id}
			{const pack = $derived({ source: current.source, projectId: current.project_id })}
			<p class="wrap-anywhere">
				Version <UntrustedText text={current.update.name} /> is available.
			</p>
			<Button
				variant="secondary"
				class="self-start"
				onclick={() => void choose({ ...pack, version: current?.update?.id })}
			>
				Review the update<span class="sr-only"> of {visibleText(current.name)}</span>
			</Button>
		{/if}
	</section>
{/if}

<Segments
	label="Source"
	options={[
		{ value: '', label: 'All sources' },
		{ value: 'modrinth', label: 'Modrinth' },
		{ value: 'curseforge', label: 'CurseForge' },
		{ value: 'ftb', label: 'FTB' }
	]}
	bind:value={source}
/>

<div class="grid items-start gap-5 {chosen ? 'lg:grid-cols-[minmax(0,1fr)_360px]' : ''}">
	<div class="flex min-w-0 flex-col gap-3">
		<ProjectSearch
			serverId={server.id}
			what="modpacks"
			scope={source}
			search={(text, page) => searchPacks(server.id, text, source, page)}
			{onFailure}
		>
			{#snippet action(found)}
				<Button
					variant="secondary"
					aria-pressed={chosen?.source === found.source && chosen.projectId === found.project_id}
					onclick={() => void choose({ source: found.source, projectId: found.project_id })}
				>
					Details<span class="sr-only"> of {visibleText(found.title)}</span>
				</Button>
			{/snippet}
		</ProjectSearch>
	</div>

	{#if chosen}
		<div bind:this={panel} tabindex="-1" class="order-first min-w-0 lg:order-none">
			{#key `${chosen.source} ${chosen.projectId} ${chosen.version}`}
				<PackPanel
					{server}
					source={chosen.source}
					projectId={chosen.projectId}
					start={chosen.version}
					{current}
					{accepted}
					{manage}
					{why}
					onFailure={failed}
				/>
			{/key}
		</div>
	{/if}
</div>

<UploadPack
	serverId={server.id}
	bind:open={uploading}
	{current}
	{accepted}
	{why}
	onFailure={failed}
/>
