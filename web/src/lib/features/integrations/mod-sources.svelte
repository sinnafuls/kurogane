<!-- Where mods, plugins and modpacks come from: on or off, and the keys some of them take. -->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { integrationsApi, type IntegrationSource, type Source } from '#lib/api/integrations.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { ago } from '#lib/time.js';

	interface Props {
		sources: IntegrationSource[];
		onSaved: (source: IntegrationSource) => void;
		onFailure: (failure: Failure) => void;
	}

	let { sources, onSaved, onFailure }: Props = $props();

	const uid = $props.id();

	const names: Record<Source, { name: string; symbol: string }> = {
		modrinth: { name: 'Modrinth', symbol: 'Mo' },
		curseforge: { name: 'CurseForge', symbol: 'Cf' },
		ftb: { name: 'FTB', symbol: 'Ft' },
		hangar: { name: 'Hangar', symbol: 'Ha' },
		umod: { name: 'uMod', symbol: 'Um' }
	};
	const provides = { mods: 'Mods', plugins: 'Plugins', modpacks: 'Modpacks' };
	const takesKey = (source: Source) => source === 'curseforge' || source === 'ftb';

	let busy = $state<Partial<Record<Source, boolean>>>({});
	let errors = $state<Partial<Record<Source, string>>>({});
	/** Typed keys, only until they are sent. */
	let keys = $state<Partial<Record<Source, string>>>({});
	let replacing = $state<Partial<Record<Source, boolean>>>({});
	let removing = $state<Source>('curseforge');
	let confirming = $state(false);

	async function run(source: Source, call: () => Promise<Result<IntegrationSource>>) {
		busy[source] = true;
		delete errors[source];
		const result = await call();
		delete busy[source];
		if (result.ok) onSaved(result.data);
		else {
			onFailure(result);
			errors[source] = Object.values(result.fields)[0] ?? result.message;
		}
		return result;
	}

	async function save(event: SubmitEvent, source: Source) {
		event.preventDefault();
		const key = keys[source]?.trim();
		if (busy[source]) return;
		if (!key) {
			errors[source] = 'Enter the API key.';
			return;
		}
		keys[source] = '';
		const result = await run(source, () => integrationsApi.updateSource(source, { key }));
		if (result.ok) {
			delete replacing[source];
			if (!result.data.problem) toast('Key saved and tested');
		}
	}

	async function test(source: Source) {
		const result = await run(source, () => integrationsApi.test(source));
		if (result.ok && !result.data.problem) toast(`${names[source].name} answers`);
	}

	function status(entry: IntegrationSource) {
		if (entry.problem) return { tone: 'danger' as const, label: 'Problem' };
		if (!entry.enabled) return { tone: 'neutral' as const, label: 'Off' };
		return { tone: 'running' as const, label: entry.tested_at ? 'Connected' : 'On' };
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-col gap-0.5 px-4 py-4 sm:px-5">
		<h2 id="{uid}-title" class="text-[15px] leading-[22px] font-semibold">Mod sources</h2>
		<p class="text-[13px] text-text-secondary">Turn on the ones you want people to install from.</p>
	</div>
	<ul aria-labelledby="{uid}-title">
		{#each sources as entry (entry.source)}
			{const source = $derived(entry.source)}
			{const name = $derived(names[source].name)}
			{const locked = $derived(entry.needs_key && !entry.last_four)}
			<li class="flex flex-col gap-3 border-t border-border px-4 py-4 sm:px-5">
				<div class="flex flex-wrap items-center gap-3">
					<ElementTile symbol={names[source].symbol} size={40} />
					<div class="flex min-w-0 flex-1 basis-40 flex-col text-[13px]">
						<h3 class="text-sm font-medium">{name}</h3>
						<span class="text-text-secondary">
							{entry.needs_key
								? 'Needs your own API key'
								: takesKey(source)
									? 'A key is optional'
									: 'No key needed'}
						</span>
					</div>
					<ul aria-label="{name} provides" class="flex flex-wrap gap-1.5">
						{#each entry.provides as one (one)}
							<li class="rounded-md border border-border px-2 py-0.5 text-xs text-text-secondary">
								{provides[one]}
							</li>
						{/each}
					</ul>
					<Pill {...status(entry)} />
					{#if !takesKey(source)}
						<Button variant="secondary" loading={busy[source]} onclick={() => void test(source)}>
							Test<span class="sr-only"> {name}</span>
						</Button>
					{/if}
					<Switch
						checked={entry.enabled}
						disabled={busy[source] || (locked && !entry.enabled)}
						aria-label="Use {name}"
						aria-describedby={locked ? `${uid}-${source}-locked` : undefined}
						onCheckedChange={(enabled) =>
							void run(source, () => integrationsApi.updateSource(source, { enabled }))}
					/>
				</div>

				{#if source === 'umod'}
					<p class="text-xs text-text-secondary">
						Plugins for the game Rust. uMod has not stated whether panels may use these addresses,
						and they may stop working.
					</p>
				{/if}

				{#if takesKey(source)}
					{#if entry.last_four && !replacing[source]}
						<div class="flex flex-wrap items-center gap-2 text-[13px]">
							<span class="min-w-0 flex-1 basis-40">
								API key ending in <span class="font-mono">{entry.last_four}</span>
							</span>
							<Button variant="secondary" loading={busy[source]} onclick={() => void test(source)}>
								Test<span class="sr-only"> {name}</span>
							</Button>
							<Button variant="secondary" onclick={() => (replacing[source] = true)}>
								Replace<span class="sr-only"> the {name} key</span>
							</Button>
							<Button
								variant="destructive"
								onclick={() => {
									removing = source;
									confirming = true;
								}}
							>
								Remove<span class="sr-only"> the {name} key</span>
							</Button>
						</div>
					{:else}
						<form
							novalidate
							onsubmit={(event) => void save(event, source)}
							class="flex flex-col items-start gap-2"
						>
							<div class="w-full">
								<TextField
									label="{name} API key"
									type="password"
									mono
									bind:value={() => keys[source] ?? '', (value) => (keys[source] = value)}
									error={errors[source]}
								/>
							</div>
							<div class="flex flex-wrap gap-2">
								<Button type="submit" variant="secondary" loading={busy[source]}>
									Save key<span class="sr-only"> of {name}</span>
								</Button>
								{#if entry.last_four}
									<Button
										variant="ghost"
										onclick={() => {
											delete replacing[source];
											delete keys[source];
											delete errors[source];
										}}
									>
										Cancel
									</Button>
								{/if}
							</div>
						</form>
					{/if}
					<p class="text-xs text-text-secondary">
						{entry.tested_at ? `Tested ${ago(Date.parse(entry.tested_at), Date.now())}. ` : ''}A key
						is stored encrypted and never shown again.
					</p>
				{/if}
				{#if locked}
					<p id="{uid}-{source}-locked" class="text-xs text-text-secondary">
						It can be turned on once it has a key.
					</p>
				{/if}
				<p role="status" class="text-[13px] wrap-anywhere text-danger empty:hidden">
					{#if errors[source] && entry.last_four && !replacing[source]}
						<UntrustedText text={errors[source] ?? ''} />
					{:else if errors[source] && !takesKey(source)}
						<UntrustedText text={errors[source] ?? ''} />
					{:else if entry.problem}
						<UntrustedText text={entry.problem} />
					{/if}
				</p>
			</li>
		{/each}
	</ul>
</section>

<ConfirmDialog
	bind:open={confirming}
	title="Remove the {names[removing].name} key?"
	description="The panel forgets the key. A source that needs one is turned off."
	action="Remove key"
	run={() => run(removing, () => integrationsApi.updateSource(removing, { key: null }))}
/>
