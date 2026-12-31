<!--
	A server's mods or plugins: search and install, what is there, and what has an update.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		listContent,
		searchContent,
		updateContent,
		type ContentItem,
		type Fit,
		type InstalledContent,
		type Loader
	} from '#lib/api/content.js';
	import PowerConfirm from '#lib/features/console/power-confirm.svelte';
	import { preferences } from '#lib/preferences.svelte.js';
	import { powerServer, type Failure, type Server } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { heardChange, latestChange } from '#lib/features/changes/state.svelte.js';
	import InstallDialog from './install-dialog.svelte';
	import InstalledList from './installed-list.svelte';
	import ProjectSearch from './project-search.svelte';
	import { blockedWhy, loaderNames, sourceNames, turnedOff } from './words.js';

	interface Props {
		server: Server;
		onFailure: (failure: Failure) => void;
		/** Asks for the server again, as after a restart. */
		refresh: () => void;
	}

	let { server, onFailure, refresh }: Props = $props();

	const can = $derived(server.template.capabilities);
	const takes = $derived(['mods', 'plugins', 'palworld', 'rust'].some((one) => can.includes(one)));
	/** The game Rust, where Oxide or Carbon loads a plugin as soon as its file changes. */
	const rust = $derived(can.includes('rust') && !can.includes('minecraft-java'));
	const plugins = $derived(rust || can.includes('plugins'));
	const what = $derived(plugins ? 'plugins' : 'mods');
	const title = $derived(plugins ? 'Plugins' : 'Mods');

	let fit = $state.raw<Fit>({});
	let content = $state.raw<InstalledContent>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	let unknown = $state.raw({ loader: false, version: false });
	let loader = $state('');
	let version = $state('');
	let versionError = $state('');

	type Tab = 'browse' | 'installed' | 'updates';
	let tab = $state<Tab>('browse');
	let item = $state.raw<ContentItem>();
	let installing = $state(false);
	let off = $state(false);
	let updating = $state(false);
	let restarting = $state(false);
	let askingRestart = $state(false);

	const manage = $derived(server.permissions.includes('mods.install') && !off);
	const why = $derived(off ? turnedOff : blockedWhy(server));
	const items = $derived(content?.items ?? []);
	const updates = $derived(items.filter((one) => one.update && !one.pinned));
	/** What updating all leaves alone is not in these. */
	const unedited = $derived(updates.filter((one) => !one.edited));
	const waiting = $derived(items.filter((one) => one.needs_restart));
	const asks = $derived(unknown.loader || unknown.version);

	/** A member's 403 to something that changes files means an admin has turned it off. */
	function failed(refusal: Failure) {
		if (refusal.code === 'forbidden' && server.permissions.includes('mods.install')) off = true;
		else onFailure(refusal);
	}

	let asked = 0;
	async function load() {
		const mine = ++asked;
		const result = await listContent(server.id, fit);
		if (mine !== asked) return;
		if (result.ok) {
			content = result.data;
			failure = undefined;
			stale = '';
			versionError = '';
			const tells = result.data.kind !== 'palworld' && !rust;
			unknown = {
				loader: tells && !result.data.loader,
				version: tells && !result.data.version
			};
			return;
		}
		onFailure(result);
		if (result.fields.loader || result.fields.version) {
			unknown = { loader: unknown.loader || Boolean(result.fields.loader), version: true };
			versionError = result.fields.version ?? '';
		} else if (content) stale = result.message;
		else failure = result;
	}

	// The files are read again when the server starts or stops and when a change moves on.
	const moved = $derived.by(() => {
		const change = latestChange(server.id);
		return `${server.status.state} ${change?.id} ${change?.status}`;
	});
	$effect(() => {
		void moved;
		if (takes) untrack(() => void load());
	});

	function say(event: SubmitEvent) {
		event.preventDefault();
		versionError = '';
		if (unknown.version && !version.trim()) {
			versionError = 'Give a Minecraft version.';
			return;
		}
		fit = {
			loader: loader || fit.loader,
			version: version.trim() || fit.version
		};
		content = undefined;
		failure = undefined;
		void load();
	}

	const loaders = $derived<Loader[]>(
		can.includes('plugins') ? ['paper', 'purpur'] : ['fabric', 'quilt', 'forge', 'neoforge']
	);

	async function update(ids: string[] | null) {
		updating = true;
		const result = await updateContent(server.id, fit, ids);
		updating = false;
		if (result.ok) heardChange(server.id, result.data);
		else {
			failed(result);
			toast.error(result.message);
			void load();
		}
	}

	async function restart() {
		restarting = true;
		const result = await powerServer(server.id, 'restart');
		restarting = false;
		if (result.ok) refresh();
		else {
			onFailure(result);
			toast.error(result.message);
		}
	}

	const installed = (one: ContentItem) =>
		[one, ...one.also].some((at) =>
			items.some((have) => have.source === at.source && have.project_id === at.project_id)
		);

	const software = $derived(
		[content?.loader && loaderNames[content.loader], content?.version].filter(Boolean).join(' ')
	);
	const id = $derived(server.id);
</script>

<PageHeader
	{title}
	description={software
		? `Matched to ${visibleText(software)}. What does not fit is hidden.`
		: `What the server loads besides the game.`}
	level={2}
>
	{#snippet actions()}
		{#if takes && server.permissions.includes('files.write')}
			<Button
				variant="secondary"
				href="{resolve('/(app)/servers/[id]/files', { id })}{rust || can.includes('palworld')
					? ''
					: `?path=%2F${what}`}"
			>
				Upload a file
			</Button>
		{/if}
		{#if can.includes('minecraft-java')}
			<Button variant="secondary" href={resolve('/(app)/servers/[id]/modpacks', { id })}>
				Install a modpack
			</Button>
		{/if}
	{/snippet}
</PageHeader>

{#if !takes}
	<Empty.Root class="border">
		<Empty.Header>
			<Empty.Title><h3>This server takes no mods or plugins</h3></Empty.Title>
			<Empty.Description>
				Its software loads neither. Change to software that does, such as Paper or Fabric.
			</Empty.Description>
		</Empty.Header>
		<Empty.Content>
			<Button variant="secondary" href={resolve('/(app)/servers/[id]/software', { id })}>
				Open Software
			</Button>
		</Empty.Content>
	</Empty.Root>
{:else if failure?.code === 'conflict'}
	<!-- Such as a template the admin has not chosen: the reason, and no dead buttons. -->
	<LoadState what="installed {what}" {failure} loading={false} onRetry={load}>
		{#snippet children()}{/snippet}
	</LoadState>
{:else}
	{#if why}
		<p class="text-[13px] text-text-secondary">{why}</p>
	{/if}

	{#if waiting.length > 0}
		<Alert.Root>
			<Alert.Title>Restart the server to load what was installed</Alert.Title>
			<Alert.Description class="flex flex-col items-start gap-2 wrap-anywhere">
				<p><UntrustedText text={waiting.map((one) => one.title).join(', ')} /></p>
				{#if server.permissions.includes('power.restart')}
					<Button
						variant="secondary"
						loading={restarting}
						onclick={() => {
							if (preferences.confirmPower) askingRestart = true;
							else void restart();
						}}
					>
						Restart now
					</Button>
				{:else}
					<p>Someone who may restart the server has to do it.</p>
				{/if}
			</Alert.Description>
		</Alert.Root>
	{/if}

	{#if stale}
		<p role="alert" class="text-[13px] text-danger">Could not read the files again. {stale}</p>
	{/if}

	{#if asks}
		<form
			novalidate
			onsubmit={say}
			class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4 sm:max-w-md"
		>
			<p class="text-[13px]">
				The server's settings do not say what it runs. Say it, so that only what fits is offered.
			</p>
			{#if unknown.loader}
				<SelectField label="Loader" bind:value={loader}>
					<option value="">Choose a loader</option>
					{#each loaders as one (one)}
						<option value={one}>{loaderNames[one]}</option>
					{/each}
				</SelectField>
			{/if}
			{#if unknown.version}
				<TextField label="Minecraft version" bind:value={version} error={versionError} mono />
			{/if}
			<Button type="submit" class="self-start">Show what fits</Button>
		</form>
	{/if}

	{#if asks && !content}
		<!-- Nothing can be matched until the question above is answered. -->
	{:else}
		<Segments
			label="What to show"
			options={[
				{ value: 'browse', label: 'Browse' },
				{ value: 'installed', label: 'Installed' },
				{ value: 'updates', label: 'Updates' }
			]}
			bind:value={tab}
		/>

		<div
			class="grid items-start gap-5 {updates.length > 0
				? 'lg:grid-cols-[minmax(0,1fr)_320px]'
				: ''}"
		>
			<div class="flex min-w-0 flex-col gap-3">
				{#if tab === 'browse'}
					{#if !asks && (content || failure)}
						<ProjectSearch
							serverId={id}
							{what}
							scope="{fit.loader} {fit.version}"
							search={(text, page) => searchContent(id, fit, text, page)}
							{onFailure}
						>
							{#snippet action(found)}
								{#if installed(found)}
									<span class="text-[13px] text-text-secondary">Installed</span>
								{:else if manage}
									<Button
										variant="secondary"
										onclick={() => {
											item = found;
											installing = true;
										}}
									>
										Install<span class="sr-only"> {visibleText(found.title)}</span>
									</Button>
								{/if}
							{/snippet}
						</ProjectSearch>
					{/if}
				{:else}
					{#each content?.problems ?? [] as one (one.source)}
						<Alert.Root>
							<Alert.Title>{sourceNames[one.source]} could not be asked</Alert.Title>
							<Alert.Description class="wrap-anywhere">
								<p>What is missing here may only be unknown for now.</p>
								<p><UntrustedText text={one.problem} /></p>
							</Alert.Description>
						</Alert.Root>
					{/each}
					<LoadState what="installed {what}" {failure} loading={!content} onRetry={load}>
						{#if (tab === 'updates' ? updates : items).length === 0}
							<Empty.Root class="border">
								<Empty.Header>
									<Empty.Title>
										<h3>{tab === 'updates' ? 'No updates' : `No ${what} yet`}</h3>
									</Empty.Title>
									<Empty.Description>
										{tab === 'updates'
											? 'Everything that is not pinned is up to date.'
											: 'Install one from Browse, or upload its file.'}
									</Empty.Description>
								</Empty.Header>
							</Empty.Root>
						{:else}
							<InstalledList
								serverId={id}
								items={tab === 'updates' ? updates : items}
								label="Installed {what}"
								{manage}
								{why}
								reloads={rust}
								unasked={(content?.problems.length ?? 0) > 0}
								onUpdate={(one) => void update([one])}
								onChanged={load}
								onFailure={failed}
							/>
						{/if}
					</LoadState>
				{/if}
			</div>

			{#if updates.length > 0}
				<section
					aria-labelledby="updates-title"
					class="order-first flex flex-col gap-3 rounded-lg border border-border bg-surface p-4 text-[13px] lg:order-none"
				>
					<h3 id="updates-title" class="text-[15px] font-semibold">
						{updates.length === 1 ? '1 update ready' : `${updates.length} updates ready`}
					</h3>
					<p class="text-text-secondary">
						{rust
							? 'Updating is a change: the server keeps running, and is backed up unless an admin turned that off.'
							: 'Updating is a change: the server is stopped, backed up unless an admin turned that off, and restarted.'}
					</p>
					<ul>
						{#each updates as one (one.id)}
							<li class="flex flex-wrap justify-between gap-x-3 border-t border-border py-2">
								<span class="wrap-anywhere"><UntrustedText text={one.title} /></span>
								<span class="font-mono wrap-anywhere">
									<span class="text-text-secondary">
										<UntrustedText text={one.version ?? '?'} /> →
									</span>
									<UntrustedText text={one.update?.name ?? ''} />
								</span>
								{#if one.edited}
									<span class="w-full text-warning">
										Changed by hand, so it is left out. Update it in Installed.
									</span>
								{/if}
							</li>
						{/each}
					</ul>
					{#if manage && unedited.length > 0}
						<Button loading={updating} disabled={Boolean(why)} onclick={() => void update(null)}>
							Back up and update
						</Button>
					{/if}
				</section>
			{/if}
		</div>
	{/if}

	<InstallDialog
		serverId={id}
		{fit}
		{item}
		bind:open={installing}
		{why}
		reloads={rust}
		onInstalled={load}
		onFailure={failed}
	/>
{/if}

<PowerConfirm
	bind:open={askingRestart}
	action="restart"
	name={server.name}
	run={() => void restart()}
/>
