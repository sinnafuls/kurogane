<!--
	What is decided before a pack is installed, from a source or from a file: the world, what
	happens to what is there, and the EULA.
-->
<script lang="ts">
	import type { CurrentPack } from '#lib/api/content.js';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Field from '#lib/components/ui/field/index.js';

	interface Props {
		current: CurrentPack | null;
		/** Whether it is the installed pack that is put in again, in another version. */
		same: boolean;
		/** Whether the EULA has to be accepted. */
		eula: boolean;
		newWorld: boolean;
		accept: boolean;
		error?: string;
	}

	let {
		current,
		same,
		eula,
		newWorld = $bindable(false),
		accept = $bindable(false),
		error
	}: Props = $props();

	const uid = $props.id();
</script>

<div class="flex flex-col gap-1">
	<span class="font-medium">World</span>
	<Segments
		label="World"
		options={[
			{ value: 'keep', label: 'Keep current world' },
			{ value: 'new', label: 'Start a new world' }
		]}
		bind:value={() => (newWorld ? 'new' : 'keep'), (next) => (newWorld = next === 'new')}
	/>
	{#if newWorld}
		<p class="text-text-secondary">The old worlds are moved into the trash.</p>
	{:else if !same}
		<p class="text-warning">A world made without this pack can break with it.</p>
	{/if}
</div>

<ol class="flex list-decimal flex-col gap-1 pl-5">
	<li>The server is stopped and backed up, unless an admin turned that off.</li>
	{#if same}
		<li>
			Files of the old version that the new one does not have are removed. Worlds and player data
			stay, and the pack's config files are replaced.
		</li>
	{:else}
		<li>
			Everything in <code>mods</code> and <code>plugins</code> is removed, also what you added.
		</li>
	{/if}
	<li>The loader and the pack are installed, and the server is started.</li>
	<li>
		If it does not start, its owner or an admin can roll it back. Only they can cancel or roll back.
	</li>
</ol>

{#if same && current && current.changed_files.length > 0}
	<div class="text-warning">
		<p>Changed since the pack was installed. Their content is kept only in the backup:</p>
		<ul aria-label="Changed files" class="max-h-40 list-disc overflow-y-auto pl-5 font-mono">
			{#each current.changed_files as file (file)}
				<li class="wrap-anywhere"><UntrustedText text={file} /></li>
			{/each}
		</ul>
	</div>
{/if}

{#if eula}
	<div class="flex flex-col gap-1">
		<Field.Field orientation="horizontal">
			<Checkbox id="{uid}-eula" bind:checked={accept} aria-invalid={error ? 'true' : undefined} />
			<Field.Label for="{uid}-eula">I accept the Minecraft EULA</Field.Label>
		</Field.Field>
		<a
			href="https://www.minecraft.net/en-us/eula"
			target="_blank"
			rel="noreferrer"
			class="underline underline-offset-2"
		>
			Read the EULA
		</a>
		{#if error}<Field.Error>{error}</Field.Error>{/if}
	</div>
{/if}
