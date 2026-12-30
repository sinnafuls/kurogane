<!--
	The files of a pack that their authors let nobody else download. People get them from their
	pages and bring them here; the change goes on by itself when all are there.
-->
<script lang="ts">
	import type { Change } from '#lib/api/changes.js';
	import { bringFile } from '#lib/api/content.js';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { secure } from '#lib/features/content/words.js';
	import { heardChange } from './state.svelte.js';

	interface Props {
		serverId: string;
		change: Change;
		/** Whether the viewer may upload them. */
		bring: boolean;
	}

	let { serverId, change, bring }: Props = $props();

	const files = $derived(change.blocked ?? []);
	let sending = $state('');
	let errors = $state<Record<string, string>>({});
	let unwanted = $state.raw<string[]>([]);
	let over = $state(false);
	let many = $state<HTMLInputElement>();
	const single: HTMLInputElement[] = $state([]);

	// One after another, so that each answer is newer than the one before.
	let queue = Promise.resolve();

	function send(name: string, file: File) {
		queue = queue.then(async () => {
			sending = name;
			delete errors[name];
			const result = await bringFile(serverId, change.id, name, file);
			sending = '';
			if (result.ok) heardChange(serverId, result.data);
			else errors[name] = result.fields.name ?? result.message;
		});
	}

	/** Each file is taken for the one that has its name. */
	function take(list: FileList | null | undefined) {
		const given = [...(list ?? [])];
		unwanted = given
			.filter((file) => !files.some((one) => one.name === file.name))
			.map((file) => file.name);
		for (const file of given) {
			if (files.some((one) => one.name === file.name && !one.received)) send(file.name, file);
		}
	}

	function picked(event: Event & { currentTarget: HTMLInputElement }, name?: string) {
		const input = event.currentTarget;
		if (name === undefined) take(input.files);
		else if (input.files?.[0]) send(name, input.files[0]);
		input.value = '';
	}

	function drop(event: DragEvent) {
		event.preventDefault();
		over = false;
		take(event.dataTransfer?.files);
	}
</script>

<div
	role="group"
	aria-label="Files to download by hand"
	class="flex flex-col gap-2 rounded-lg border border-dashed p-3 {over
		? 'border-border-strong bg-well'
		: 'border-border'}"
	ondragover={bring
		? (event) => {
				event.preventDefault();
				over = true;
			}
		: undefined}
	ondragleave={() => (over = false)}
	ondrop={bring ? drop : undefined}
>
	<p>
		These files have to be downloaded by hand, from their own pages.
		{bring
			? 'Then drop them here, all at once if you like. The change goes on when all are here.'
			: 'Someone who may install on this server has to upload them.'}
	</p>
	<ul class="flex flex-col">
		{#each files as file, index (index)}
			<li class="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-border py-2">
				<span class="min-w-0 flex-1 basis-48 wrap-anywhere">
					{#if secure(file.page_url)}
						<a
							href={secure(file.page_url)}
							target="_blank"
							rel="noreferrer"
							class="underline underline-offset-2"
						>
							<UntrustedText text={file.name} />
						</a>
					{:else}
						<UntrustedText text={file.name} />
					{/if}
				</span>
				<span class={file.received ? 'text-text-secondary' : 'text-warning'}>
					{file.received ? 'Received' : sending === file.name ? 'Uploading…' : 'Missing'}
				</span>
				{#if bring && !file.received}
					<input
						type="file"
						class="hidden"
						bind:this={single[index]}
						aria-label="File for {visibleText(file.name)}"
						onchange={(event) => picked(event, file.name)}
					/>
					<Button
						variant="secondary"
						disabled={sending === file.name}
						onclick={() => single[index]?.click()}
					>
						Choose file<span class="sr-only"> for {visibleText(file.name)}</span>
					</Button>
				{/if}
				{#if errors[file.name]}
					<p role="alert" class="basis-full text-danger">{errors[file.name]}</p>
				{/if}
			</li>
		{/each}
	</ul>
	{#if bring}
		<input
			type="file"
			multiple
			class="hidden"
			bind:this={many}
			aria-label="Files that were downloaded"
			onchange={(event) => picked(event)}
		/>
		<Button variant="secondary" class="self-start" onclick={() => many?.click()}>
			Choose several files
		</Button>
	{/if}
	{#if unwanted.length > 0}
		<p role="alert" class="wrap-anywhere text-warning">
			Not waited for under this name: <UntrustedText text={unwanted.join(', ')} />. If it is one of
			these, choose it at its row.
		</p>
	{/if}
</div>
