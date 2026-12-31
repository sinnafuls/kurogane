<!-- What a package is and what it asks for, with the one button that approves it. -->
<script lang="ts">
	import type { Extension, Inspection } from '#lib/api/extensions.js';
	import { extensionsApi } from '#lib/api/extensions.js';
	import type { Failure } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import GrantList from './grant-list.svelte';
	import { eventWords } from './words.js';

	interface Props {
		open: boolean;
		/** It stays while the dialog closes, so that its text does not blank. */
		inspection: Inspection | undefined;
		onInstalled: (extension: Extension) => void;
		onFailure: (failure: Failure) => void;
		focusAfter: () => HTMLElement | null;
	}

	let { open = $bindable(false), inspection, onInstalled, onFailure, focusAfter }: Props = $props();

	const manifest = $derived(inspection?.manifest);
	const update = $derived(typeof inspection?.replaces === 'string');
	const events = $derived(manifest ? eventWords(manifest) : []);
	const places = $derived(
		(manifest?.slots ?? []).map((slot) =>
			slot.slot === 'console.below'
				? 'A row under the console'
				: slot.slot === 'server.tab'
					? 'A page of each server'
					: 'A page for admins'
		)
	);

	async function install() {
		if (!inspection) return undefined;
		const result = await extensionsApi.install(inspection.id, inspection.manifest.grants ?? []);
		if (result.ok) {
			onInstalled(result.data);
			return result;
		}
		onFailure(result);
		if (result.code === 'not_found' || result.code === 'grants_changed') {
			return {
				...result,
				message: 'This package has to be looked at again. Close this and choose it once more.'
			};
		}
		return result;
	}
</script>

<FormDialog
	bind:open
	title="{update ? 'Update' : 'Install'} {visibleText(manifest?.name ?? '')}?"
	action={update ? 'Approve and update' : 'Approve and install'}
	submit={install}
	{focusAfter}
	class="sm:max-w-[560px]"
>
	{#if inspection && manifest}
		<div class="flex flex-col gap-1 text-[13px] wrap-anywhere">
			<p><UntrustedText text={manifest.description} /></p>
			<p class="text-text-secondary">
				Version <span class="font-mono"><UntrustedText text={manifest.version} /></span>
				{#if update}
					(now <span class="font-mono"><UntrustedText text={inspection.replaces ?? ''} /></span>)
				{/if}
				· by <UntrustedText text={manifest.author} /> · <UntrustedText text={manifest.licence} />
			</p>
		</div>
		<div class="flex flex-col gap-1.5">
			<h3 class="text-[13px] font-medium">It may</h3>
			<GrantList
				grants={manifest.grants ?? []}
				added={update ? inspection.new_grants : []}
				label="What it may do"
			/>
			<p class="text-xs text-text-secondary">
				When a person uses it, it can do only what that person may do too. A schedule step runs it
				with all of this.
			</p>
		</div>
		{#if manifest.wipes?.length}
			<div class="flex flex-col gap-1.5 text-[13px]">
				<h3 class="font-medium">Files it can remove</h3>
				<p class="text-xs text-text-secondary">
					Under a server’s folder. <span class="font-mono">*</span> stands for anything within one part
					of a path.
				</p>
				{#each manifest.wipes as wipe (wipe.id)}
					<div class="wrap-anywhere">
						<p>
							<UntrustedText text={wipe.title} />, on servers with
							<span class="font-mono"><UntrustedText text={wipe.capability} /></span>
						</p>
						<ul class="font-mono text-xs text-text-secondary">
							{#each wipe.paths as path, index (index)}
								<li><UntrustedText text={path} /></li>
							{/each}
						</ul>
					</div>
				{/each}
			</div>
		{/if}
		{#if places.length > 0 || events.length > 0}
			<div class="flex flex-col gap-1 text-[13px] text-text-secondary">
				{#if places.length > 0}<p>It adds: {places.join(', ').toLowerCase()}.</p>{/if}
				{#if events.length > 0}<p>It is told when {events.join(', ')}.</p>{/if}
			</div>
		{/if}
	{/if}
</FormDialog>
