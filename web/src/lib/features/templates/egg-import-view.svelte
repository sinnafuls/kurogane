<!--
	Importing an egg, as in design 21: first the egg is chosen or pasted, then the panel's
	report of what it became is shown beside the YAML, which can be changed before the template
	is added. Everything the egg says is shown as untrusted text.
-->
<script lang="ts">
	import CheckIcon from '@lucide/svelte/icons/check';
	import FileUpIcon from '@lucide/svelte/icons/file-up';
	import TriangleIcon from '@lucide/svelte/icons/triangle-exclamation-point';
	import XIcon from '@lucide/svelte/icons/x';
	import { tick } from 'svelte';
	import type { EggImport, Failure, ImportItem, TemplateDetails } from '#lib/api/panel.js';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import { MAX_BYTES, tileSymbol, yamlName, type TemplateHrefs, type TemplatesApi } from './api.js';
	import GroupField from './group-field.svelte';
	import TemplateSource from './template-source.svelte';

	interface Props {
		api: TemplatesApi;
		hrefs: TemplateHrefs;
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
		/** Called with the template once it is added. It is where the page goes next. */
		onAdded: (details: TemplateDetails) => void | Promise<void>;
		/** A report to begin at, in place of choosing an egg. */
		start?: { result: EggImport; from: string };
	}

	let { api, hrefs, onFailure, onAdded, start }: Props = $props();

	const uid = $props.id();

	// svelte-ignore state_referenced_locally
	let result = $state.raw(start?.result);
	/** The file's name, or nothing for pasted text. It is as untrusted as the egg. */
	// svelte-ignore state_referenced_locally
	let from = $state(start?.from ?? '');

	let pasted = $state('');
	let reading = $state(false);
	let dragging = $state(false);
	let readError = $state('');
	let readErrorAt = $state<'file' | 'paste'>('paste');

	let adding = $state(false);
	let group = $state<string | null>();
	let groupProblem = $state('');
	let dirty = $state(false);
	let problem = $state('');
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let picker = $state<HTMLInputElement | null>(null);
	let choose = $state<HTMLButtonElement | null>(null);
	let paste = $state<HTMLTextAreaElement | null>(null);
	let heading = $state<HTMLElement | null>(null);
	let source = $state<ReturnType<typeof TemplateSource>>();
	let guard = $state<ReturnType<typeof LeaveGuard>>();

	const order = { review: 0, dropped: 1, converted: 2 } as const;
	const items = $derived(
		[...(result?.report ?? [])].sort((a, b) => order[a.outcome] - order[b.outcome])
	);
	/** Each line of the report with the button beside it, if it has one. */
	const rows = $derived(items.map((item) => ({ item, action: actionFor(item) })));
	const counts = $derived({
		converted: items.filter((item) => item.outcome === 'converted').length,
		review: items.filter((item) => item.outcome === 'review').length,
		dropped: items.filter((item) => item.outcome === 'dropped').length
	});

	const encoder = new TextEncoder();

	async function refuse(text: string, at: 'file' | 'paste') {
		reading = false;
		readError = text;
		readErrorAt = at;
		attempt += 1;
		await tick();
		(at === 'file' ? choose : paste)?.focus();
	}

	async function read(egg: string, name: string) {
		const at = name ? 'file' : 'paste';
		if (egg.trim() === '') {
			await refuse(name ? 'That file is empty.' : 'Paste the egg, or choose its file.', at);
			return;
		}
		if (encoder.encode(egg).length > MAX_BYTES) {
			await refuse('That is over 1 MB, which is the most the panel takes for an egg.', at);
			return;
		}
		reading = true;
		readError = '';
		const answer = await api.importEgg(egg);
		if (!answer.ok) {
			onFailure?.(answer);
			await refuse(answer.fields.egg ?? answer.message, at);
			return;
		}
		reading = false;
		from = name;
		result = answer.data;
		await tick();
		heading?.focus();
	}

	async function readFile(file: File | undefined) {
		if (!file || reading) return;
		if (file.size > MAX_BYTES) {
			await refuse('That file is over 1 MB, which is the most the panel takes for an egg.', 'file');
			return;
		}
		let text: string;
		try {
			text = await file.text();
		} catch {
			await refuse('The file could not be read.', 'file');
			return;
		}
		await read(text, file.name);
	}

	function dropped(event: DragEvent) {
		event.preventDefault();
		dragging = false;
		void readFile(event.dataTransfer?.files[0]);
	}

	function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!reading) void read(pasted, '');
	}

	/** What the button beside a row that needs review does, and what it says. */
	function actionFor(item: ImportItem): { label: string; run: () => void } | undefined {
		const field = item.field;
		if (item.outcome !== 'review' || !field) return undefined;
		if (field === 'install.script' || field === 'install') {
			return { label: 'View script', run: () => source?.viewScript() };
		}
		return {
			label: field.endsWith('.rules') ? 'Edit rule' : 'Show in YAML',
			run: () => source?.reveal(field)
		};
	}

	async function add() {
		if (adding || !source || !result) return;
		if (!source.cleared(() => void add())) return;
		adding = true;
		problem = '';
		groupProblem = '';
		message = '';
		const answer = await api.create({
			yaml: source.text(),
			source: 'egg',
			accept_root: source.acceptRoot(),
			group_id: group
		});
		if (answer.ok) {
			await guard?.pass(async () => onAdded(answer.data));
			adding = false;
			return;
		}
		adding = false;
		onFailure?.(answer);
		if (answer.fields.accept_root && !answer.fields.yaml) {
			source.askRoot(() => void add());
			return;
		}
		problem = answer.fields.yaml ?? '';
		groupProblem = answer.fields.group_id ?? '';
		message = problem || groupProblem ? '' : answer.message;
		attempt += 1;
	}
</script>

{#snippet actions()}
	<Button variant="secondary" href={hrefs.list}>Cancel</Button>
	{#if result}
		<Button loading={adding} onclick={() => void add()}>Add template</Button>
	{/if}
{/snippet}

<PageHeader
	title="Import egg"
	description={result
		? 'Check what changed before you add this template.'
		: 'Turn a Pterodactyl or Pelican egg into a template.'}
	{actions}
/>

{#if !result}
	<form
		novalidate
		onsubmit={submit}
		class="flex max-w-[720px] flex-col gap-5 rounded-lg border border-border bg-surface p-5"
	>
		<div class="flex flex-col gap-1">
			<h2 class="text-[15px] leading-[22px] font-semibold">Choose the egg</h2>
			<p class="text-[13px] text-text-secondary">
				An egg is shared as a .json file. Nothing is stored until you add the template.
			</p>
		</div>

		<div class="flex flex-col gap-1.5">
			<div
				role="group"
				aria-label="Egg file"
				class={[
					'flex flex-col items-center gap-3 rounded-lg border border-dashed px-4 py-7 text-center',
					dragging ? 'border-copper bg-selected' : 'border-border-strong bg-well'
				]}
				ondragover={(event) => {
					event.preventDefault();
					dragging = true;
				}}
				ondragleave={() => (dragging = false)}
				ondrop={dropped}
			>
				<FileUpIcon class="size-5 text-text-secondary" aria-hidden="true" />
				<input
					bind:this={picker}
					type="file"
					accept=".json,application/json"
					class="hidden"
					tabindex="-1"
					onchange={(event) => {
						const file = event.currentTarget.files?.[0];
						event.currentTarget.value = '';
						void readFile(file);
					}}
				/>
				<Button
					bind:ref={choose}
					variant="secondary"
					loading={reading && readErrorAt === 'file'}
					disabled={reading}
					aria-describedby={readError && readErrorAt === 'file' ? `${uid}-file-error` : undefined}
					onclick={() => {
						readErrorAt = 'file';
						picker?.click();
					}}
				>
					Choose file
				</Button>
				<p class="text-[13px] text-text-secondary">Or drop the file here. Up to 1 MB.</p>
			</div>
			{#if readError && readErrorAt === 'file'}
				{#key attempt}
					<Field.Error id="{uid}-file-error" role="alert" class="wrap-anywhere">
						{readError}
					</Field.Error>
				{/key}
			{/if}
		</div>

		<Field.Field>
			<Field.Label for="{uid}-paste">Or paste the egg's JSON</Field.Label>
			<Textarea
				bind:ref={paste}
				bind:value={pasted}
				oninput={() => {
					if (readErrorAt === 'paste') readError = '';
				}}
				id="{uid}-paste"
				rows={6}
				autocomplete="off"
				autocapitalize="none"
				autocorrect="off"
				spellcheck={false}
				class="max-h-64 min-h-32 overflow-auto font-mono text-[13px]"
				aria-invalid={readError && readErrorAt === 'paste' ? 'true' : undefined}
				aria-describedby={readError && readErrorAt === 'paste' ? `${uid}-paste-error` : undefined}
			/>
			{#if readError && readErrorAt === 'paste'}
				{#key attempt}
					<Field.Error id="{uid}-paste-error" class="wrap-anywhere">{readError}</Field.Error>
				{/key}
			{/if}
		</Field.Field>

		<div>
			<Button
				type="submit"
				loading={reading && readErrorAt === 'paste'}
				disabled={reading}
				onclick={() => (readErrorAt = 'paste')}
			>
				Read egg
			</Button>
		</div>
	</form>
{:else}
	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}

	<div class="flex flex-wrap items-start gap-4">
		<section
			aria-labelledby="{uid}-report"
			class="flex min-w-0 flex-[1.3_1_500px] flex-col gap-[18px] rounded-lg border border-border bg-surface p-5"
		>
			<div class="flex items-center gap-3.5">
				<ElementTile symbol={tileSymbol(result.symbol)} size={44} />
				<div class="flex min-w-0 flex-col gap-0.5">
					<h2
						bind:this={heading}
						id="{uid}-report"
						tabindex="-1"
						class="text-[15px] leading-[22px] font-semibold wrap-anywhere outline-none"
					>
						<UntrustedText text={result.name} />
					</h2>
					<p class="text-[13px] wrap-anywhere text-text-secondary">
						From {from ? visibleText(from) : 'pasted text'}, format
						<UntrustedText text={result.format} />
					</p>
				</div>
			</div>

			<dl class="flex flex-wrap gap-4">
				<div class="flex flex-[1_1_120px] flex-col-reverse gap-0.5">
					<dt class="text-[13px] text-text-secondary">Converted</dt>
					<dd class="font-mono text-2xl leading-[30px] text-running">{counts.converted}</dd>
				</div>
				<div class="flex flex-[1_1_120px] flex-col-reverse gap-0.5">
					<dt class="text-[13px] text-text-secondary">Need review</dt>
					<dd class="font-mono text-2xl leading-[30px] text-warning">{counts.review}</dd>
				</div>
				<div class="flex flex-[1_1_120px] flex-col-reverse gap-0.5">
					<dt class="text-[13px] text-text-secondary">Dropped</dt>
					<dd class="font-mono text-2xl leading-[30px] text-text-secondary">{counts.dropped}</dd>
				</div>
			</dl>

			<div class="max-w-sm">
				<GroupField {api} bind:value={group} error={groupProblem} />
			</div>

			{#if items.length === 0}
				<p class="border-t border-border pt-3.5 text-[13px] text-text-secondary">
					The panel reported nothing about this egg. Read the YAML before you add it.
				</p>
			{:else}
				<ul>
					{#each rows as { item, action }, index (index)}
						<li class="flex flex-wrap items-start gap-3 border-t border-border py-3.5 last:pb-0">
							<span class="flex pt-0.5">
								{#if item.outcome === 'review'}
									<TriangleIcon class="size-4 text-warning" aria-hidden="true" />
									<span class="sr-only">Needs review:</span>
								{:else if item.outcome === 'dropped'}
									<XIcon class="size-4 text-text-secondary" aria-hidden="true" />
									<span class="sr-only">Dropped:</span>
								{:else}
									<CheckIcon class="size-4 text-running" aria-hidden="true" />
									<span class="sr-only">Converted:</span>
								{/if}
							</span>
							<span class="flex min-w-0 flex-[1_1_200px] flex-col gap-0.5">
								<span class="font-medium wrap-anywhere"><UntrustedText text={item.title} /></span>
								<span class="text-[13px] wrap-anywhere text-text-secondary">
									<UntrustedText text={item.detail} />
								</span>
							</span>
							{#if action}
								<Button variant="secondary" onclick={action.run}>{action.label}</Button>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		<div class="flex min-w-0 flex-[1_1_400px] flex-col">
			<TemplateSource
				bind:this={source}
				bind:dirty
				name={yamlName(result.name)}
				initial={result.yaml}
				{problem}
				{attempt}
				onSave={() => void add()}
				level={2}
			/>
		</div>
	</div>
{/if}

<LeaveGuard
	bind:this={guard}
	when={result !== undefined}
	title="Leave without adding the template?"
>
	The egg has been read but nothing is stored yet.
	{dirty ? 'Your changes to the YAML are lost too.' : ''}
</LeaveGuard>
