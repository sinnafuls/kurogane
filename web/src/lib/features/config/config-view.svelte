<!--
	The config page of design 10: the files that can be shown as forms, and one of them. Which
	one is in the address, so that leaving it with changes asks first.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import SlidersHorizontalIcon from '@lucide/svelte/icons/sliders-horizontal';
	import { onMount, untrack } from 'svelte';
	import { SvelteMap } from 'svelte/reactivity';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type {
		ConfigChange,
		ConfigEntry,
		ConfigFile,
		GameApi,
		OpenConfig
	} from '#lib/api/game.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import { fileHref } from '#lib/features/game/file-href.js';
	import { plain } from '#lib/features/game/plain.js';
	import { fromDraft, toDraft, type Draft } from './values.js';

	interface Props {
		api: GameApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let files = $state.raw<ConfigFile[]>();
	let failure = $state.raw<Failure>();
	let opened = $state.raw<OpenConfig>();
	let openFailure = $state.raw<Failure>();
	let search = $state('');
	let saving = $state(false);
	let message = $state('');
	/** The file changed under what was typed. */
	let changed = $state(false);
	/** Typed for settings that the reloaded file no longer has. */
	let lost = $state.raw<[string, Draft][]>([]);
	/** What differs from the file, by key. */
	const drafts = new SvelteMap<string, Draft>();
	const errors = new SvelteMap<string, string>();

	const path = $derived(page.url.searchParams.get('file') ?? '');
	const mayWrite = $derived(server.permissions.includes('files.write'));
	const idOf = (entry: ConfigEntry) => JSON.stringify(entry.key);

	async function load() {
		failure = undefined;
		const result = await api.configFiles();
		if (result.ok) files = result.data;
		else failure = result;
	}

	onMount(() => void load());

	async function open(file: string) {
		openFailure = undefined;
		const result = await api.openConfig(file);
		if (file !== path) return;
		if (result.ok) opened = result.data;
		else openFailure = result;
	}

	$effect(() => {
		const file = path;
		untrack(() => {
			opened = undefined;
			drafts.clear();
			errors.clear();
			message = '';
			changed = false;
			lost = [];
			search = '';
			if (file) void open(file);
		});
	});

	/** Reads the file again and keeps what was typed where the setting is still there. */
	async function reload() {
		const file = path;
		const result = await api.openConfig(file);
		if (file !== path) return;
		if (!result.ok) {
			message = result.message;
			return;
		}
		const there = new Map(result.data.form.entries.map((entry) => [idOf(entry), entry]));
		const gone: [string, Draft][] = [];
		for (const [id, draft] of drafts) {
			const entry = there.get(id);
			if (!entry || entry.managed || entry.kind === 'fixed') {
				gone.push([(JSON.parse(id) as string[]).join(' › '), draft]);
				drafts.delete(id);
			} else if (toDraft(entry) === draft) drafts.delete(id);
		}
		lost = gone;
		changed = false;
		message = '';
		opened = result.data;
	}

	function edit(entry: ConfigEntry, draft: Draft) {
		const id = idOf(entry);
		errors.delete(id);
		if (draft === toDraft(entry)) drafts.delete(id);
		else drafts.set(id, draft);
	}

	async function save() {
		if (!opened || saving) return;
		const changes: ConfigChange[] = [];
		errors.clear();
		for (const entry of opened.form.entries) {
			const draft = drafts.get(idOf(entry));
			if (draft === undefined) continue;
			const read = fromDraft(entry, draft);
			if ('error' in read) errors.set(idOf(entry), read.error);
			else changes.push({ key: entry.key, value: read.value });
		}
		if (errors.size > 0) {
			search = '';
			message = 'Some values are not right.';
			return;
		}
		const file = path;
		saving = true;
		message = '';
		const result = await api.saveConfig(file, opened.etag, changes);
		saving = false;
		if (file !== path) return;
		if (result.ok) {
			opened = result.data;
			drafts.clear();
			lost = [];
			toast('Saved. It takes effect the next time the server starts.');
		} else if (result.code === 'file_changed') changed = true;
		else message = result.fields.changes ?? result.message;
	}

	const sections = $derived.by(() => {
		const words = search.toLowerCase().split(' ').filter(Boolean);
		const found = new Map<string, ConfigEntry[]>();
		for (const entry of opened?.form.entries ?? []) {
			const text = [entry.label, entry.key.join('.'), entry.section, entry.comment, entry.help]
				.join(' ')
				.toLowerCase();
			if (!words.every((word) => text.includes(word))) continue;
			const list = found.get(entry.section);
			if (list) list.push(entry);
			else found.set(entry.section, [entry]);
		}
		return [...found];
	});

	const count = $derived(drafts.size);
	const base = $derived(resolve('/(app)/servers/[id]/config', { id: server.id }));
	const filesPage = $derived(resolve('/(app)/servers/[id]/files', { id: server.id }));
	const uid = $props.id();
</script>

<PageHeader
	title="Config"
	description="Edit settings as a form. Comments and formatting in the file are kept."
	level={2}
/>

<LeaveGuard when={count > 0} title="Leave without saving?">
	{count === 1 ? '1 change is' : `${count} changes are`} not saved.
</LeaveGuard>

{#snippet fixed(entry: ConfigEntry)}
	<p class="font-mono text-[13px] whitespace-pre-wrap text-text-secondary wrap-anywhere">
		{plain(String(toDraft(entry)))}
	</p>
	<p class="text-xs text-text-tertiary">
		{entry.managed
			? 'The panel sets this at each start. Change it under Startup.'
			: 'This cannot be edited as a form. Edit the file.'}
	</p>
{/snippet}

{#snippet field(entry: ConfigEntry, id: string)}
	{const key = $derived(idOf(entry))}
	{const name = $derived(visibleText(entry.label ?? entry.key.join('.')))}
	{const draft = $derived(drafts.get(key) ?? toDraft(entry))}
	{const error = $derived(errors.get(key))}
	{#if entry.managed || entry.kind === 'fixed'}
		{@render fixed(entry)}
	{:else if entry.kind === 'boolean'}
		<Switch
			{id}
			aria-label={name}
			checked={draft === true}
			disabled={!mayWrite}
			onCheckedChange={(value) => edit(entry, value)}
		/>
	{:else if entry.kind === 'choice' && entry.options && entry.options.length <= 4 && entry.options.includes(String(draft))}
		<Segments
			label={name}
			options={entry.options.map((value) => ({ value, label: visibleText(value) }))}
			value={String(draft)}
			disabled={!mayWrite}
			onChange={(value) => edit(entry, value)}
		/>
	{:else if entry.kind === 'choice' && entry.options}
		<select
			{id}
			aria-label={name}
			value={draft}
			disabled={!mayWrite}
			class="h-(--control-height) w-full min-w-0 rounded-md border border-border bg-well px-2 text-sm"
			onchange={(event) => edit(entry, event.currentTarget.value)}
		>
			<!-- What the file holds stays a choice, also when the panel does not know it. -->
			{#each new Set([String(toDraft(entry)), ...entry.options]) as option (option)}
				<option value={option}>{visibleText(option)}</option>
			{/each}
		</select>
	{:else if entry.kind === 'list'}
		<Textarea
			{id}
			aria-label={name}
			value={String(draft)}
			disabled={!mayWrite}
			rows={Math.min(8, String(draft).split('\n').length + 1)}
			class="font-mono"
			spellcheck={false}
			aria-invalid={error ? 'true' : undefined}
			oninput={(event) => edit(entry, event.currentTarget.value)}
		/>
		<p class="text-xs text-text-tertiary">One value on each line.</p>
	{:else}
		<Input
			{id}
			aria-label={name}
			value={String(draft)}
			disabled={!mayWrite}
			inputmode={entry.kind === 'number' ? 'decimal' : undefined}
			spellcheck={false}
			autocomplete="off"
			aria-invalid={error ? 'true' : undefined}
			oninput={(event) => edit(entry, event.currentTarget.value)}
		/>
	{/if}
	{#if error}<p role="alert" class="text-xs text-danger">{error}</p>{/if}
{/snippet}

<LoadState what="config files" {failure} loading={!files && !failure} onRetry={() => void load()}>
	{#if files?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><SlidersHorizontalIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No config files yet</h3></Empty.Title>
				<Empty.Description>Most are written when the server first starts.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<div class="grid items-start gap-5 lg:grid-cols-[260px_minmax(0,1fr)]">
			<nav
				aria-label="Config files"
				class="max-h-60 overflow-y-auto rounded-lg border border-border bg-surface lg:max-h-[70svh]"
			>
				<ul class="divide-y divide-border-subtle">
					{#each files ?? [] as file (file.path)}
						<li>
							<!-- eslint-disable svelte/no-navigation-without-resolve -->
							<a
								href="{base}?{new URLSearchParams({ file: file.path })}"
								aria-current={file.path === path ? 'page' : undefined}
								class="flex min-h-11 items-center px-4 py-2 font-mono text-[13px] wrap-anywhere aria-[current=page]:bg-border"
							>
								<UntrustedText text={file.path} />
							</a>
						</li>
					{/each}
				</ul>
			</nav>

			<section
				aria-label="Settings of the file"
				class="flex min-w-0 flex-col gap-4 rounded-lg border border-border bg-surface p-4"
			>
				{#if !path}
					<p class="text-[13px] text-text-secondary">Choose a file.</p>
				{:else}
					<div class="flex flex-wrap items-center justify-between gap-3">
						<div class="min-w-0">
							<h3 class="font-mono text-sm font-medium wrap-anywhere">
								<UntrustedText text={path} />
							</h3>
							<p role="status" class="text-xs text-warning">
								{#if count > 0}{count === 1 ? '1 unsaved change' : `${count} unsaved changes`}{/if}
							</p>
						</div>
						<div class="flex flex-wrap gap-2">
							<Button variant="ghost" href={fileHref(filesPage, path)}>Raw file</Button>
							{#if mayWrite}
								<Button
									variant="ghost"
									disabled={count === 0}
									onclick={() => {
										drafts.clear();
										errors.clear();
										message = '';
									}}
								>
									Discard
								</Button>
								<Button loading={saving} disabled={count === 0 || changed} onclick={save}>
									Save
								</Button>
							{/if}
						</div>
					</div>
					{#if changed}
						<Alert.Root variant="destructive">
							<Alert.Title>The file has changed since it was opened</Alert.Title>
							<Alert.Description class="flex flex-col items-start gap-2 text-text">
								Nothing was saved. Reloading reads the file again and keeps what you typed, so you
								can check it and save.
								<Button variant="secondary" size="sm" onclick={reload}>Reload the file</Button>
							</Alert.Description>
						</Alert.Root>
					{/if}
					{#if message}
						<p role="alert" class="text-[13px] text-danger wrap-anywhere">{message}</p>
					{/if}
					{#if lost.length > 0}
						<div role="alert" class="rounded-md border border-warning/40 p-3 text-[13px]">
							<p>These settings can no longer be changed here. You had typed:</p>
							<ul class="font-mono wrap-anywhere">
								{#each lost as [key, draft] (key)}
									<li class="whitespace-pre-wrap">{visibleText(key)}: {plain(String(draft))}</li>
								{/each}
							</ul>
						</div>
					{/if}

					{#if openFailure}
						<p role="alert" class="text-[13px] text-danger">{openFailure.message}</p>
						<div>
							<Button variant="secondary" size="sm" onclick={() => void open(path)}>Retry</Button>
						</div>
					{:else if !opened}
						<p role="status" class="text-[13px] text-text-secondary">Loading the file</p>
					{:else}
						<Input
							type="search"
							aria-label="Search settings"
							placeholder="Search settings"
							bind:value={search}
						/>
						{#each sections as [section, entries] (section)}
							<div class="flex flex-col">
								{#if section}
									<h4 class="pb-1 text-xs font-medium text-text-secondary wrap-anywhere">
										<UntrustedText text={section} />
									</h4>
								{/if}
								<ul class="divide-y divide-border-subtle">
									{#each entries as entry (idOf(entry))}
										{const id = $derived(`${uid}-${idOf(entry)}`)}
										<li class="grid gap-2 py-3 md:grid-cols-2 md:gap-4">
											<div class="min-w-0">
												<p class="text-sm font-medium wrap-anywhere">
													<UntrustedText text={entry.label ?? entry.key.at(-1) ?? ''} />
												</p>
												<p class="font-mono text-xs text-text-tertiary wrap-anywhere">
													<UntrustedText text={entry.key.join('.')} />
												</p>
												{#each [entry.help, entry.comment] as about, index (index)}
													{#if about}
														<p
															class="text-xs whitespace-pre-wrap text-text-secondary wrap-anywhere"
														>
															{plain(about)}
														</p>
													{/if}
												{/each}
											</div>
											<div class="flex min-w-0 flex-col gap-1 md:items-end md:[&>input]:max-w-80">
												{@render field(entry, id)}
											</div>
										</li>
									{/each}
								</ul>
							</div>
						{:else}
							<p class="text-[13px] text-text-secondary">No setting matches.</p>
						{/each}
					{/if}
				{/if}
			</section>
		</div>
	{/if}
</LoadState>
