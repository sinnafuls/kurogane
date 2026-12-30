<!--
	One pack: what a version of it needs, what installing does to the server, and the button
	that begins the change.
-->
<script lang="ts">
	import { untrack } from 'svelte';
	import {
		getPack,
		installPack,
		type CurrentPack,
		type Pack,
		type Source
	} from '#lib/api/content.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { heardChange } from '#lib/features/changes/state.svelte.js';
	import { bytesLimit } from '#lib/features/console/units.js';
	import PackChoices from './pack-choices.svelte';
	import { loaderNames, secure, sourceNames } from './words.js';

	interface Props {
		server: Server;
		source: Source;
		projectId: string;
		/** The version to begin with; else the one the panel picks. */
		start?: string;
		current: CurrentPack | null;
		/** Whether the EULA was accepted before. */
		accepted: boolean;
		manage: boolean;
		why: string;
		onFailure: (failure: Failure) => void;
	}

	let { server, source, projectId, start, current, accepted, manage, why, onFailure }: Props =
		$props();

	const uid = $props.id();
	let version = $state(untrack(() => start ?? ''));
	let pack = $state.raw<Pack>();
	let failure = $state.raw<Failure>();
	let attempt = $state(0);
	let newWorld = $state(false);
	let accept = $state(false);
	let needsEula = $state(false);
	let pending = $state(false);
	let errors = $state<Record<string, string>>({});
	let message = $state('');

	$effect(() => {
		const wanted = version;
		void attempt;
		const request = new AbortController();
		failure = undefined;
		void getPack(server.id, source, projectId, wanted || undefined, request.signal).then(
			(result) => {
				if (request.signal.aborted) return;
				if (result.ok) pack = result.data;
				else {
					onFailure(result);
					failure = result;
				}
			}
		);
		return () => request.abort();
	});

	const details = $derived(
		pack?.details && (!version || pack.details.version_id === version) ? pack.details : undefined
	);
	const same = $derived(current?.source === source && current.project_id === projectId);
	const installedNow = $derived(same && current?.version_id === details?.version_id);
	const eula = $derived(!accepted || needsEula);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending || why || !details) return;
		errors = {};
		message = '';
		if (eula && !accept) {
			errors = { accept_eula: 'Accept the Minecraft EULA to go on.' };
			return;
		}
		pending = true;
		const result = await installPack(server.id, {
			source,
			project_id: projectId,
			version_id: details.version_id,
			new_world: newWorld,
			accept_eula: accept
		});
		pending = false;
		if (result.ok) {
			heardChange(server.id, result.data);
			return;
		}
		onFailure(result);
		errors = result.fields;
		if (result.fields.accept_eula) needsEula = true;
		else message = Object.values(result.fields)[0] ?? result.message;
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="rounded-lg border border-border bg-surface p-4 text-[13px]"
>
	<LoadState what="pack" {failure} loading={!pack} onRetry={() => (attempt += 1)}>
		{#if pack}
			<form novalidate onsubmit={submit} class="flex flex-col gap-4">
				<div>
					<h3 id="{uid}-title" class="text-[15px] font-semibold wrap-anywhere">
						<UntrustedText text={pack.title} />
					</h3>
					<p class="text-text-secondary">
						{#if secure(pack.page_url)}
							<a
								href={secure(pack.page_url)}
								target="_blank"
								rel="noreferrer"
								class="underline underline-offset-2"
							>
								Its page on {sourceNames[source]}
							</a>
						{:else}
							From {sourceNames[source]}
						{/if}
					</p>
				</div>

				<SelectField
					label="Pack version"
					bind:value={() => version || pack?.details?.version_id || '', (next) => (version = next)}
				>
					{#each pack.versions as one (one.id)}
						<option value={one.id}>
							{visibleText(one.name)}{one.channel === 'release' ? '' : ` (${one.channel})`}
						</option>
					{/each}
					{#if pack.details && !pack.versions.some((one) => one.id === pack?.details?.version_id)}
						<option value={pack.details.version_id}>The installed version</option>
					{/if}
				</SelectField>

				{#if details}
					<dl>
						{#each [['Minecraft', details.minecraft], ['Loader', details.loader && [loaderNames[details.loader], details.loader_version]
										.filter(Boolean)
										.join(' ')], ['Java', details.java?.toString()], ['Memory needed', details.memory_bytes === null ? null : bytesLimit(details.memory_bytes)]] as [term, value] (term)}
							<div class="flex justify-between gap-3 border-t border-border py-2">
								<dt class="text-text-secondary">{term}</dt>
								<dd class="font-mono wrap-anywhere">
									{value ? visibleText(value) : 'Not stated'}
								</dd>
							</div>
						{/each}
					</dl>
					{#if details.memory_too_low}
						<Alert.Root>
							<Alert.Title>This server has too little memory</Alert.Title>
							<Alert.Description>
								The pack asks for {bytesLimit(details.memory_bytes ?? 0)} and the server has
								{bytesLimit(server.limits.memory_bytes)}. It may not start.
							</Alert.Description>
						</Alert.Root>
					{/if}

					{#if installedNow}
						<p class="text-text-secondary">This version is installed.</p>
					{/if}

					{#if manage}
						<PackChoices
							{current}
							{same}
							{eula}
							bind:newWorld
							bind:accept
							error={errors.accept_eula}
						/>
						{#if message}
							<Alert.Root variant="destructive">
								<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
							</Alert.Root>
						{/if}
						{#if why}
							<p class="text-text-secondary">{why}</p>
						{/if}
						<Button type="submit" loading={pending} disabled={Boolean(why)}>
							{same ? 'Back up and update' : 'Back up and install'}
						</Button>
					{:else if why}
						<p class="text-text-secondary">{why}</p>
					{/if}
				{:else}
					<p role="status" class="text-text-secondary">Loading what this version needs…</p>
				{/if}
			</form>
		{/if}
	</LoadState>
</section>
