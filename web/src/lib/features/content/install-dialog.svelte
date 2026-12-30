<!--
	Chooses the version of one project and shows what installing it brings before anything is
	done: what it needs, what it cannot run beside, and what it replaces.
-->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		contentVersions,
		installContent,
		planContent,
		type ContentItem,
		type ContentVersion,
		type Fit,
		type InstallPlan
	} from '#lib/api/content.js';
	import type { Failure } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { heardChange } from '#lib/features/changes/state.svelte.js';
	import { fileSize } from '#lib/features/files/format.js';
	import { secure } from './words.js';

	interface Props {
		serverId: string;
		fit: Fit;
		/** The project to install; the dialog is open while this is set and `open` is. */
		item?: ContentItem;
		open: boolean;
		/** Why it cannot be installed now. */
		why: string;
		onInstalled: () => void;
		onFailure: (failure: Failure) => void;
	}

	let {
		serverId,
		fit,
		item,
		open = $bindable(false),
		why,
		onInstalled,
		onFailure
	}: Props = $props();

	let versions = $state.raw<ContentVersion[]>();
	let version = $state('');
	let plan = $state.raw<InstallPlan>();
	let problem = $state('');

	$effect(() => {
		const of = item;
		if (!open || !of) return;
		const request = new AbortController();
		versions = undefined;
		version = '';
		void contentVersions(serverId, fit, of.source, of.project_id, request.signal).then((result) => {
			if (request.signal.aborted) return;
			if (result.ok) versions = result.data;
			else {
				onFailure(result);
				problem = result.message;
			}
		});
		return () => request.abort();
	});

	const wanted = $derived(
		item && {
			source: item.source,
			project_id: item.project_id,
			version_id: version || undefined
		}
	);

	$effect(() => {
		const one = wanted;
		if (!open || !one) return;
		const request = new AbortController();
		plan = undefined;
		problem = '';
		void planContent(serverId, fit, [one], request.signal).then((result) => {
			if (request.signal.aborted) return;
			if (result.ok) plan = result.data;
			else {
				onFailure(result);
				problem = Object.values(result.fields)[0] ?? result.message;
			}
		});
		return () => request.abort();
	});

	const replaces = $derived(plan?.items.some((one) => one.replaces) ?? false);
	const unobtainable = $derived(
		plan?.items.filter((one) => one.version.blocked || one.version.external_url) ?? []
	);
	const blocked = $derived(
		why ||
			(unobtainable.length > 0 ? 'Not everything it needs can be downloaded from here.' : '') ||
			(plan && plan.items.length === 0 ? 'There is nothing to install.' : '')
	);

	async function submit() {
		if (!wanted || !plan) return undefined;
		const result = await installContent(serverId, fit, [wanted]);
		if (!result.ok) {
			onFailure(result);
			return result;
		}
		if (Array.isArray(result.data)) {
			toast('Installed. Restart the server to load it.');
			onInstalled();
		} else heardChange(serverId, result.data);
		return result;
	}
</script>

<FormDialog
	bind:open
	title="Install {visibleText(item?.title ?? '')}"
	action={replaces ? 'Back up and install' : 'Install'}
	blocked={blocked || (plan ? '' : problem || 'Working out what it needs…')}
	{submit}
	class="sm:max-w-[560px]"
>
	<SelectField label="Version" bind:value={version} disabled={!versions}>
		<option value="">Newest release that fits</option>
		{#each versions ?? [] as one (one.id)}
			<option value={one.id}>
				{visibleText(one.name)}{one.channel === 'release' ? '' : ` (${one.channel})`}
			</option>
		{/each}
	</SelectField>
	{#if versions?.length === 0}
		<p class="text-[13px] text-warning">No version fits this server.</p>
	{/if}

	{#if plan}
		<div class="flex flex-col gap-3 text-[13px]">
			{#if plan.items.length > 0}
				<div>
					<h3 class="font-medium">Will be installed</h3>
					<ul aria-label="Will be installed" class="flex flex-col gap-1.5">
						{#each plan.items as one (`${one.version.source}:${one.version.id}`)}
							<li class="wrap-anywhere">
								<UntrustedText text={one.title} />
								<span class="font-mono text-text-secondary">
									<UntrustedText text={one.version.name} />
								</span>
								<span class="text-text-secondary">
									{fileSize(one.version.size_bytes)}{one.dependency ? ', needed by it' : ''}
								</span>
								{#if one.replaces}
									<span class="block text-warning">
										Replaces <UntrustedText text={one.replaces} />
									</span>
								{/if}
								{#if one.version.blocked || one.version.external_url}
									{const link = $derived(secure(one.version.external_url ?? one.version.page_url))}
									<span class="block text-danger">
										{one.version.blocked
											? 'Its author does not let others download it.'
											: 'Its file is on another site.'}
										Get it there and upload it in Files.
										{#if link}
											<a
												href={link}
												target="_blank"
												rel="noreferrer"
												class="underline underline-offset-2"
											>
												Open its page
											</a>
										{/if}
									</span>
								{/if}
							</li>
						{/each}
					</ul>
				</div>
			{/if}
			{#if plan.conflicts.length > 0}
				<div class="text-warning">
					<h3 class="font-medium">Conflicts</h3>
					<ul aria-label="Conflicts">
						{#each plan.conflicts as one, index (index)}
							<li class="wrap-anywhere">
								<UntrustedText text={one.title} /> cannot run beside
								<UntrustedText text={one.with} />.
							</li>
						{/each}
					</ul>
				</div>
			{/if}
			{#if plan.client_only.length > 0}
				<div class="text-text-secondary">
					<h3 class="font-medium">Left out: only does something on players' computers</h3>
					<ul>
						{#each plan.client_only as one, index (index)}
							<li class="wrap-anywhere"><UntrustedText text={one.title} /></li>
						{/each}
					</ul>
				</div>
			{/if}
			<p class="text-text-secondary">
				{replaces
					? 'This replaces what is there, so it is a change: the server is stopped, backed up unless an admin turned that off, and restarted.'
					: 'Nothing is replaced. The server has to restart to load it.'}
			</p>
		</div>
	{/if}
</FormDialog>
