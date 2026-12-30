<!-- What is installed, what ships with the panel, and installing from a file. For admins. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import PuzzleIcon from '@lucide/svelte/icons/puzzle';
	import UploadIcon from '@lucide/svelte/icons/upload';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		extensionsApi,
		MAX_PACKAGE_BYTES,
		type BundledExtension,
		type Extension,
		type Extensions,
		type Inspection
	} from '#lib/api/extensions.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { ago } from '#lib/time.js';
	import GrantList from './grant-list.svelte';
	import InstallDialog from './install-dialog.svelte';
	import SafeMode from './safe-mode.svelte';
	import SettingsDialog from './settings-dialog.svelte';

	interface Props {
		onFailure: (failure: Failure) => void;
	}

	let { onFailure }: Props = $props();

	const uid = $props.id();

	let list = $state.raw<Extensions>();
	let failure = $state.raw<Failure>();
	let now = $state(Date.now());
	/** The extension being switched, or the package being read. */
	let busy = $state<string>();
	let reading = $state(false);
	/** Why the last file or bundled package was refused. */
	let refused = $state('');

	let inspection = $state.raw<Inspection>();
	let installing = $state(false);
	let editing = $state.raw<Extension>();
	let editorOpen = $state(false);
	let removing = $state.raw<Extension>();
	let confirming = $state(false);
	let picker = $state<HTMLInputElement>();
	let chooseButton = $state<HTMLElement | null>(null);
	let installedHeading = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function load(quiet = false) {
		request?.abort();
		const own = (request = new AbortController());
		if (!quiet) failure = undefined;
		const result = await extensionsApi.list(own.signal);
		if (own.signal.aborted) return;
		now = Date.now();
		if (result.ok) list = result.data;
		else {
			onFailure(result);
			if (!quiet) failure = result;
		}
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	async function look(call: () => Promise<Result<Inspection>>) {
		refused = '';
		reading = true;
		const result = await call();
		reading = false;
		busy = undefined;
		if (result.ok) {
			inspection = result.data;
			installing = true;
		} else {
			onFailure(result);
			refused = result.fields.package ?? result.message;
		}
	}

	function chosen(event: Event & { currentTarget: HTMLInputElement }) {
		const file = event.currentTarget.files?.[0];
		// So that the same file can be chosen again.
		event.currentTarget.value = '';
		if (!file) return;
		if (file.size > MAX_PACKAGE_BYTES) {
			refused = 'A package is at most 8 MiB.';
			return;
		}
		void look(() => extensionsApi.inspect(file));
	}

	function bundled(one: BundledExtension) {
		busy = one.id;
		void look(() => extensionsApi.inspectBundled(one.id));
	}

	const replace = (next: Extension) => {
		if (!list) return;
		const there = list.installed.some((other) => other.id === next.id);
		list = {
			...list,
			installed: there
				? list.installed.map((other) => (other.id === next.id ? next : other))
				: [...list.installed, next]
		};
	};

	function installed(extension: Extension) {
		toast(`${visibleText(extension.name)} is installed`);
		replace(extension);
		void load(true);
	}

	async function toggle(extension: Extension, enabled: boolean) {
		busy = extension.id;
		const result = await extensionsApi.update(extension.id, { enabled });
		busy = undefined;
		if (result.ok) replace(result.data);
		else {
			onFailure(result);
			toast.error(`Could not change ${visibleText(extension.name)}. ${result.message}`);
			void load(true);
		}
	}

	function stateOf(extension: Extension) {
		if (!extension.enabled) {
			return extension.last_error
				? { tone: 'danger' as const, label: 'Switched off after a failure' }
				: { tone: 'neutral' as const, label: 'Off' };
		}
		return list?.safe_mode
			? { tone: 'neutral' as const, label: 'Not loaded' }
			: { tone: 'running' as const, label: 'On' };
	}

	const adminPage = (extension: Extension) =>
		extension.enabled && !list?.safe_mode
			? extension.slots.find((slot) => slot.slot === 'admin.page')
			: undefined;

	const card = 'overflow-hidden rounded-lg border border-border bg-surface';
	const head = 'flex flex-col gap-0.5 px-4 py-4 sm:px-5';
	const heading = 'text-[15px] leading-[22px] font-semibold outline-none';
</script>

{#snippet actions()}
	<Button
		bind:ref={chooseButton}
		loading={reading && !busy}
		disabled={!list || reading}
		onclick={() => picker?.click()}
	>
		<UploadIcon aria-hidden="true" />Install from a file
	</Button>
{/snippet}

<PageHeader
	title="Extensions"
	description="Tools that are added to the panel without changing it."
	{actions}
/>
<input
	bind:this={picker}
	type="file"
	accept=".zip,application/zip"
	class="hidden"
	aria-label="Extension package"
	onchange={chosen}
/>

{#if list?.safe_mode}
	<SafeMode />
{/if}
{#if refused}
	<Alert.Root variant="destructive">
		<Alert.Title>The package cannot be installed</Alert.Title>
		<Alert.Description class="text-text wrap-anywhere">
			<UntrustedText text={refused} />
		</Alert.Description>
	</Alert.Root>
{/if}

<LoadState what="extensions" {failure} loading={!list} onRetry={() => load()}>
	<section aria-labelledby="{uid}-installed" class={card}>
		<div class={head}>
			<h2 bind:this={installedHeading} id="{uid}-installed" tabindex="-1" class={heading}>
				Installed
			</h2>
		</div>
		{#if list?.installed.length === 0}
			<div class="border-t border-border p-4">
				<Empty.Root>
					<Empty.Header>
						<Empty.Media variant="icon"><PuzzleIcon aria-hidden="true" /></Empty.Media>
						<Empty.Title><h3>No extensions</h3></Empty.Title>
						<Empty.Description>Install one from below, or from a .zip file.</Empty.Description>
					</Empty.Header>
				</Empty.Root>
			</div>
		{:else}
			<ul aria-labelledby="{uid}-installed">
				{#each list?.installed ?? [] as extension (extension.id)}
					{const shown = $derived(visibleText(extension.name))}
					{const open = $derived(adminPage(extension))}
					<li class="flex flex-col gap-3 border-t border-border px-4 py-4 sm:px-5">
						<div class="flex flex-wrap items-start justify-between gap-3">
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
								<h3 class="text-sm font-medium wrap-anywhere">
									<UntrustedText text={extension.name} />
								</h3>
								<p class="wrap-anywhere text-text-secondary">
									<UntrustedText text={extension.description} />
								</p>
								<p class="wrap-anywhere text-text-secondary">
									Version <span class="font-mono"><UntrustedText text={extension.version} /></span>
									· by <UntrustedText text={extension.author} /> ·
									<UntrustedText text={extension.licence} />
								</p>
							</div>
							<div class="flex items-center gap-3">
								<Pill {...stateOf(extension)} />
								<Switch
									checked={extension.enabled}
									disabled={busy === extension.id}
									aria-label="{shown} turned on"
									onCheckedChange={(enabled) => toggle(extension, enabled)}
								/>
							</div>
						</div>
						<div class="flex flex-col gap-1">
							<p class="text-[13px] text-text-secondary">It may:</p>
							<GrantList grants={extension.grants} label="What {shown} may do" />
						</div>
						{#if extension.last_error}
							<p class="text-[13px] wrap-anywhere text-danger">
								Last error{extension.failed_at
									? `, ${ago(Date.parse(extension.failed_at), now)}`
									: ''}: <UntrustedText text={extension.last_error} />
							</p>
						{/if}
						<div class="flex flex-wrap gap-2">
							{#if open}
								<Button
									variant="secondary"
									href={resolve('/(app)/admin/extensions/[extension]', {
										extension: extension.id
									})}
								>
									Open {visibleText(open.title ?? 'page')}<span class="sr-only"> of {shown}</span>
								</Button>
							{/if}
							{#if extension.setting_fields.length > 0}
								<Button
									variant="secondary"
									onclick={() => {
										editing = extension;
										editorOpen = true;
									}}
								>
									Settings<span class="sr-only"> of {shown}</span>
								</Button>
							{/if}
							<Button
								variant="destructive"
								onclick={() => {
									removing = extension;
									confirming = true;
								}}
							>
								Remove<span class="sr-only"> {shown}</span>
							</Button>
						</div>
					</li>
				{/each}
			</ul>
		{/if}
	</section>

	{#if list && list.bundled.length > 0}
		<section aria-labelledby="{uid}-bundled" class={card}>
			<div class={head}>
				<h2 id="{uid}-bundled" class={heading}>Ships with the panel</h2>
			</div>
			<ul aria-labelledby="{uid}-bundled">
				{#each list.bundled as one (one.id)}
					{const shown = $derived(visibleText(one.name))}
					<li
						class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
					>
						<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
							<h3 class="text-sm font-medium wrap-anywhere"><UntrustedText text={one.name} /></h3>
							<p class="wrap-anywhere text-text-secondary">
								<UntrustedText text={one.description} />
							</p>
							<p class="text-text-secondary">
								Version <span class="font-mono"><UntrustedText text={one.version} /></span>
							</p>
						</div>
						{#if one.installed_version === one.version}
							<Pill tone="neutral" label="Installed" />
						{:else}
							<Button
								variant="secondary"
								loading={busy === one.id}
								disabled={reading}
								onclick={() => bundled(one)}
							>
								{one.installed_version === null ? 'Install' : 'Update'}<span class="sr-only">
									{shown}
								</span>
							</Button>
						{/if}
					</li>
				{/each}
			</ul>
		</section>
	{/if}
</LoadState>

<InstallDialog
	bind:open={installing}
	{inspection}
	onInstalled={installed}
	{onFailure}
	focusAfter={() => chooseButton}
/>
<SettingsDialog
	bind:open={editorOpen}
	extension={editing}
	onSaved={(saved) => {
		replace(saved);
		toast('Settings saved');
	}}
	{onFailure}
/>
<ConfirmDialog
	bind:open={confirming}
	title="Remove {visibleText(removing?.name ?? '')}?"
	description="Everything it has stored is deleted with it. Schedule steps that use it will fail."
	action="Remove extension"
	run={async () => {
		const result = await extensionsApi.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		if (list) {
			list = { ...list, installed: list.installed.filter((other) => other.id !== removing?.id) };
		}
		toast('Extension removed');
		void load(true);
	}}
	focusAfter={() => installedHeading}
/>
