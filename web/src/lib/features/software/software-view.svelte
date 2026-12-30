<!-- What a Minecraft server runs, how to change it, and the latest changes. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import {
		changeSoftware,
		getSoftware,
		listChanges,
		softwareVersions,
		type Change,
		type Software,
		type SoftwareKind,
		type SoftwareVersions
	} from '#lib/api/changes.js';
	import { getStartup, type Failure, type Server } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { stamp } from '#lib/features/audit/describe.js';
	import RollBack from '#lib/features/changes/roll-back.svelte';
	import { heardChange, latestChange, openChange } from '#lib/features/changes/state.svelte.js';
	import { statusWords } from '#lib/features/changes/words.js';
	import { kindNames, older } from './words.js';

	interface Props {
		server: Server;
		onFailure: (failure: Failure) => void;
	}

	let { server, onFailure }: Props = $props();

	const uid = $props.id();
	const manage = $derived(server.permissions.includes('server.reinstall'));
	const open = $derived(openChange(server.id));
	const off = $derived(['offline', 'crashed', 'install_failed'].includes(server.status.state));
	/** Why nothing can be changed just now. */
	const why = $derived.by(() => {
		if (!manage) return 'Your access to this server does not include changing its software.';
		if (open) return 'A change is under way. The next one can begin when it is over.';
		if (server.status.state === 'unknown') return 'The node is offline.';
		if (server.status.state === 'installing' || server.status.state === 'created') {
			return 'The server is being installed.';
		}
		return '';
	});

	let software = $state.raw<Software>();
	let failure = $state.raw<Failure>();
	let changes = $state.raw<Change[]>();
	let unlisted = $state('');

	let kind = $state<SoftwareKind | ''>('');
	let version = $state('');
	let loader = $state('');
	let listed = $state.raw<SoftwareVersions>();
	let loaders = $state.raw<SoftwareVersions['loaders']>([]);
	let versionsFailure = $state('');
	let attempt = $state(0);

	let accepted = $state(false);
	let accept = $state(false);
	let start = $state(true);
	let pending = $state(false);
	let errors = $state<Record<string, string>>({});
	let message = $state('');

	const chosen = $derived(listed?.versions.find((one) => one.version === version));
	const downgrade = $derived(
		software?.version && version ? older(version, software.version) : false
	);

	async function load() {
		failure = undefined;
		const [result, startup] = await Promise.all([getSoftware(server.id), getStartup(server.id)]);
		if (!result.ok) {
			onFailure(result);
			failure = result;
			return;
		}
		// Where the answer cannot be told, the question is asked.
		accepted =
			startup.ok &&
			startup.data.variables.some((one) => one.key === 'EULA' && one.value === 'true');
		software = result.data;
		kind = result.data.kind ?? result.data.kinds[0] ?? '';
	}

	async function history() {
		const result = await listChanges(server.id);
		if (result.ok) {
			changes = result.data;
			unlisted = '';
			if (result.data[0]) heardChange(server.id, result.data[0]);
		} else unlisted = result.message;
	}

	onMount(() => void load());

	// The list is asked for again whenever the newest change moves on.
	const moved = $derived.by(() => {
		const change = latestChange(server.id);
		return change && `${change.id} ${change.status}`;
	});
	$effect(() => {
		void moved;
		untrack(() => void history());
	});

	$effect(() => {
		const wanted = kind;
		void attempt;
		if (!wanted) return;
		const request = new AbortController();
		listed = undefined;
		version = '';
		versionsFailure = '';
		void softwareVersions(server.id, wanted, undefined, request.signal).then((result) => {
			if (request.signal.aborted) return;
			if (!result.ok) {
				versionsFailure = result.message;
				return;
			}
			listed = result.data;
			const now = untrack(() => software?.version);
			version =
				result.data.versions.find((one) => one.version === now)?.version ??
				result.data.versions[0]?.version ??
				'';
		});
		return () => request.abort();
	});

	// The first answer holds the loaders of the newest version; another is asked about.
	$effect(() => {
		const [list, wanted] = [listed, version];
		loader = '';
		loaders = [];
		if (!list || !wanted) return;
		if (wanted === list.versions[0]?.version) {
			loaders = list.loaders;
			return;
		}
		const request = new AbortController();
		const of = untrack(() => kind) as SoftwareKind;
		void softwareVersions(server.id, of, wanted, request.signal).then((result) => {
			if (request.signal.aborted) return;
			if (result.ok) loaders = result.data.loaders;
			else errors = { loader: result.message };
		});
		return () => request.abort();
	});

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending || why || !kind || !version) return;
		errors = {};
		message = '';
		if (!accepted && !accept) {
			errors = { accept_eula: 'Accept the Minecraft EULA to go on.' };
			document.getElementById(`${uid}-eula`)?.focus();
			return;
		}
		pending = true;
		const result = await changeSoftware(server.id, {
			kind,
			version,
			loader: loader || undefined,
			accept_eula: accept,
			start
		});
		pending = false;
		if (result.ok) {
			heardChange(server.id, result.data);
			accept = false;
			return;
		}
		onFailure(result);
		errors = result.fields;
		if (result.fields.accept_eula) accepted = false;
		if (Object.keys(result.fields).length === 0) message = result.message;
	}

	const panel = 'rounded-lg border border-border bg-surface p-4 sm:px-5';
</script>

<PageHeader
	title="Software"
	description="What this server runs. Worlds, mods and settings stay when it changes."
	level={2}
/>

<LoadState what="software" {failure} loading={!software} onRetry={load}>
	{#if software}
		<section aria-labelledby="{uid}-now" class={panel}>
			<h3 id="{uid}-now" class="mb-2 text-[15px] font-semibold">Running now</h3>
			<dl class="grid gap-x-6 gap-y-1 text-[13px] sm:grid-cols-3">
				{#each [['Software', software.kind && kindNames[software.kind]], ['Minecraft', software.version], ['Loader', software.loader]] as [term, value] (term)}
					<div class="flex justify-between gap-3 sm:block">
						<dt class="text-text-secondary">{term}</dt>
						<dd class="font-mono wrap-anywhere">
							{value ? visibleText(value) : 'Cannot be told'}
						</dd>
					</div>
				{/each}
			</dl>
		</section>

		<form novalidate onsubmit={submit} class="grid gap-5 lg:grid-cols-[1fr_360px]">
			<div class="{panel} flex flex-col gap-4">
				<h3 class="text-[15px] font-semibold">Change to</h3>
				<SelectField label="Software" bind:value={kind} error={errors.kind}>
					{#each software.kinds as one (one)}
						<option value={one}>{kindNames[one]}</option>
					{/each}
				</SelectField>
				{#if versionsFailure}
					<div class="flex flex-col items-start gap-2 text-[13px]" role="alert">
						<p>Could not load the versions. {versionsFailure}</p>
						<Button variant="secondary" onclick={() => (attempt += 1)}>Retry</Button>
					</div>
				{:else}
					<SelectField
						label="Minecraft version"
						bind:value={version}
						error={errors.version}
						disabled={!listed}
						hint={chosen ? `Needs Java ${chosen.java}.` : listed ? '' : 'Loading the versions…'}
					>
						{#each listed?.versions ?? [] as one (one.version)}
							<option value={one.version}>{visibleText(one.version)}</option>
						{/each}
					</SelectField>
					{#if loaders.length > 0 || errors.loader}
						<SelectField label="Loader version" bind:value={loader} error={errors.loader}>
							<option value="">Newest stable</option>
							{#each loaders as one (one.version)}
								<option value={one.version}>
									{visibleText(one.version)}{one.stable ? '' : ' (not stable)'}
								</option>
							{/each}
						</SelectField>
					{/if}
				{/if}
				{#if downgrade}
					<Alert.Root>
						<Alert.Title>This is an older Minecraft version</Alert.Title>
						<Alert.Description>Worlds may not load.</Alert.Description>
					</Alert.Root>
				{/if}
			</div>

			<div class="{panel} flex flex-col gap-3 text-[13px]">
				<h3 class="text-[15px] font-semibold">What will happen</h3>
				<ol class="flex list-decimal flex-col gap-1.5 pl-5">
					<li>The server is stopped.</li>
					<li>It is backed up, so that this can be undone, unless an admin has turned that off.</li>
					<li>The new software is installed.</li>
					<li>
						{!off ? 'It is started again.' : start ? 'It is started.' : 'It stays off.'}
					</li>
				</ol>
				{#if off}
					<Field.Field orientation="horizontal">
						<Checkbox id="{uid}-start" bind:checked={start} />
						<Field.Label for="{uid}-start">Start the server afterwards</Field.Label>
					</Field.Field>
				{/if}
				{#if !accepted}
					<div class="flex flex-col gap-1">
						<Field.Field orientation="horizontal">
							<Checkbox
								id="{uid}-eula"
								bind:checked={accept}
								aria-invalid={errors.accept_eula ? 'true' : undefined}
								aria-describedby="{uid}-eula-more"
							/>
							<Field.Label for="{uid}-eula">I accept the Minecraft EULA</Field.Label>
						</Field.Field>
						<p id="{uid}-eula-more">
							<a
								href="https://www.minecraft.net/en-us/eula"
								target="_blank"
								rel="noopener noreferrer"
								class="underline underline-offset-2"
							>
								Read the EULA
							</a>
						</p>
						{#if errors.accept_eula}
							<Field.Error>{errors.accept_eula}</Field.Error>
						{/if}
					</div>
				{/if}
				{#if message}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/if}
				{#if why}
					<p id="{uid}-why" class="text-text-secondary">{why}</p>
				{/if}
				<Button
					type="submit"
					loading={pending}
					disabled={Boolean(why) || !version}
					aria-describedby={why ? `${uid}-why` : undefined}
				>
					Back up and install
				</Button>
			</div>
		</form>
	{/if}
</LoadState>

<section aria-labelledby="{uid}-changes" class="rounded-lg border border-border bg-surface">
	<h3 id="{uid}-changes" class="px-4 py-3 text-[15px] font-semibold sm:px-5">Latest changes</h3>
	{#if unlisted}
		<div
			class="flex flex-col items-start gap-2 border-t border-border p-4 text-[13px]"
			role="alert"
		>
			<p>Could not load the changes. {unlisted}</p>
			<Button variant="secondary" onclick={() => void history()}>Retry</Button>
		</div>
	{:else if !changes}
		<p class="border-t border-border p-4 text-[13px] text-text-secondary" role="status">
			Loading the changes…
		</p>
	{:else if changes.length === 0}
		<p class="border-t border-border p-4 text-[13px] text-text-secondary sm:px-5">
			Nothing has been changed yet.
		</p>
	{:else}
		<ul aria-labelledby="{uid}-changes">
			{#each changes as change (change.id)}
				<li
					class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-3 text-[13px] sm:px-5"
				>
					<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
						<span class="text-sm font-medium wrap-anywhere">
							<UntrustedText text={change.title} />
						</span>
						<span class="text-text-secondary">
							{stamp(Date.parse(change.created_at), Date.now())}{change.created_by
								? `, by ${visibleText(change.created_by)}`
								: ''}
						</span>
						{#if change.error}
							<span class="wrap-anywhere text-danger">
								<UntrustedText text={change.error} />
							</span>
						{/if}
					</div>
					<div class="flex items-center gap-2">
						<Pill {...statusWords[change.status]} />
						<!-- A failed one that can be undone is shown above, with its button. -->
						{#if manage && change.can_roll_back && change.status !== 'failed'}
							<RollBack serverId={server.id} {change} />
						{/if}
					</div>
				</li>
			{/each}
		</ul>
	{/if}
</section>
