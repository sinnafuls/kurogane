<!-- Where mods can be installed, by whom, and whether a backup is made first. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { integrationsApi, type Integrations } from '#lib/api/integrations.js';
	import { listTemplates, type Failure, type Template } from '#lib/api/panel.js';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';

	interface Props {
		settings: Integrations;
		onSaved: (settings: Integrations) => void;
		onFailure: (failure: Failure) => void;
	}

	let { settings, onSaved, onFailure }: Props = $props();

	const uid = $props.id();

	let templates = $state.raw<Template[]>();
	let unlisted = $state('');
	let picking = $state(untrack(() => settings.templates !== null));
	let chosen = $state.raw<string[]>(untrack(() => settings.templates ?? []));
	let pending = $state(false);
	let message = $state('');

	async function loadTemplates() {
		unlisted = '';
		const result = await listTemplates();
		if (result.ok) {
			templates = result.data.items.filter((one) => one.capabilities.includes('minecraft-java'));
		} else {
			onFailure(result);
			unlisted = result.message;
		}
	}

	onMount(() => void loadTemplates());

	async function save(body: Parameters<typeof integrationsApi.update>[0]) {
		pending = true;
		message = '';
		const result = await integrationsApi.update(body);
		pending = false;
		if (result.ok) {
			onSaved(result.data);
			toast('Saved');
		} else {
			onFailure(result);
			message = Object.values(result.fields)[0] ?? result.message;
		}
		return result;
	}

	async function scope(value: string) {
		picking = value === 'some';
		if (picking) chosen = settings.templates ?? templates?.map((one) => one.id) ?? [];
		else if (settings.templates !== null) await save({ templates: null });
	}

	const row =
		'flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 border-t border-border px-4 py-4 text-[13px] sm:px-5';
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<h2 id="{uid}-title" class="px-4 py-4 text-[15px] leading-[22px] font-semibold sm:px-5">
		Where it appears
	</h2>

	<div class={row}>
		<div>
			<h3 class="text-sm font-medium">Templates</h3>
			<p class="text-text-secondary">
				{picking ? 'Only the ones ticked below.' : 'Includes templates you add later.'}
			</p>
		</div>
		<Segments
			label="Templates"
			options={[
				{ value: 'all', label: 'All Minecraft' },
				{ value: 'some', label: 'Choose templates' }
			]}
			value={picking ? 'some' : 'all'}
			disabled={pending}
			onChange={(value) => void scope(value)}
		/>
		{#if picking}
			<div class="flex w-full flex-col items-start gap-2">
				{#if unlisted}
					<p role="alert">Could not load the templates. {unlisted}</p>
					<Button variant="secondary" onclick={() => void loadTemplates()}>Retry</Button>
				{:else if !templates}
					<p role="status">Loading the templates…</p>
				{:else}
					{#each templates as template (template.id)}
						<Field.Field orientation="horizontal">
							<Checkbox
								id="{uid}-{template.id}"
								checked={chosen.includes(template.id)}
								onCheckedChange={(on) =>
									(chosen =
										on === true
											? [...chosen, template.id]
											: chosen.filter((id) => id !== template.id))}
							/>
							<Field.Label for="{uid}-{template.id}">
								<UntrustedText text={template.name} />
							</Field.Label>
						</Field.Field>
					{/each}
					<Button
						variant="secondary"
						loading={pending}
						onclick={() => void save({ templates: chosen })}
					>
						Save templates
					</Button>
				{/if}
			</div>
		{/if}
	</div>

	<div class={row}>
		<div>
			<h3 class="text-sm font-medium">Who can install</h3>
			<p class="text-text-secondary">Members also need the mods.install permission.</p>
		</div>
		<Segments
			label="Who can install"
			options={[
				{ value: 'admins', label: 'Admins only' },
				{ value: 'members', label: 'Server members' }
			]}
			value={settings.members_may_install ? 'members' : 'admins'}
			disabled={pending}
			onChange={(value) => void save({ members_may_install: value === 'members' })}
		/>
	</div>

	<div class={row}>
		<div class="min-w-0 flex-1 basis-56">
			<h3 class="text-sm font-medium">Back up before changes</h3>
			<p id="{uid}-backup" class="text-text-secondary">
				Allows a change of software, mods or modpack to be rolled back.
			</p>
		</div>
		<Switch
			checked={settings.backup_first}
			disabled={pending}
			aria-label="Back up before changes"
			aria-describedby="{uid}-backup"
			onCheckedChange={(backup_first) => void save({ backup_first })}
		/>
		{#if !settings.backup_first}
			<Alert.Root variant="destructive" class="w-full">
				<Alert.Title>Nothing can be rolled back</Alert.Title>
				<Alert.Description>
					Changes made while this is off have no backup to return to.
				</Alert.Description>
			</Alert.Root>
		{/if}
	</div>

	{#if message}
		<p class="border-t border-border px-4 py-3 text-[13px] text-danger sm:px-5" role="alert">
			{message}
		</p>
	{/if}
</section>
