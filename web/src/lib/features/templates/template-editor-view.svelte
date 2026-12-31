<!--
	Writing a template or changing one, as YAML. Saving a template that exists adds its next
	version, and a version never changes, so an older version and a built-in template are shown
	read only. Nothing about this page is drawn in the designs; it follows design 21.
-->
<script lang="ts">
	import TriangleIcon from '@lucide/svelte/icons/triangle-exclamation-point';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Failure, Template, TemplateDetails } from '#lib/api/panel.js';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import {
		MAX_BYTES,
		plural,
		sourceLabel,
		tileSymbol,
		yamlName,
		type TemplateHrefs,
		type TemplatesApi
	} from './api.js';
	import GroupField from './group-field.svelte';
	import { starter } from './starter.js';
	import TemplateSource from './template-source.svelte';

	interface Props {
		api: TemplatesApi;
		hrefs: TemplateHrefs;
		/** The version to open. Left out, a new template is written. */
		id?: string;
		/** For a new template: the version it starts as a copy of. */
		from?: string;
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
		/** Called with a new template once it is stored. It is where the page goes next. */
		onCreated: (details: TemplateDetails) => void | Promise<void>;
		/** Called when another version is on screen than the one asked for, as after saving. */
		onShown?: (id: string) => void | Promise<void>;
	}

	let { api, hrefs, id, from, onFailure, onCreated, onShown }: Props = $props();

	const uid = $props.id();

	let status = $state<'loading' | 'ready' | 'error' | 'missing'>('loading');
	let failure = $state.raw<Failure>();
	/** The version on screen. A new template has none yet. */
	let template = $state.raw<Template>();
	/** What a new template is a copy of. */
	let copied = $state.raw<Template>();
	/** The latest version of the same template, when the list could be read. */
	let latest = $state.raw<Template>();
	let initial = $state('');
	/** Changes with every load, so that the editor starts again from the new text. */
	let loaded = $state(0);

	let dirty = $state(false);
	/** Of a new template. */
	let group = $state<string | null>();
	let groupProblem = $state('');
	let saving = $state(false);
	let problem = $state('');
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	/** Set when the panel refused a save because the version on screen is not the latest. */
	let conflict = $state.raw<{ latest?: Template }>();

	let source = $state<ReturnType<typeof TemplateSource>>();
	let guard = $state<ReturnType<typeof LeaveGuard>>();

	const older = $derived(
		template !== undefined && latest !== undefined && latest.id !== template.id
	);
	const builtIn = $derived(template?.source === 'native');
	/** The version that was saved while this one was being edited. */
	const newer = $derived(conflict?.latest);
	const readOnly = $derived(older || builtIn);
	const name = $derived(visibleText(template?.name ?? ''));

	const description = $derived.by(() => {
		if (status === 'loading') return 'Loading the template';
		if (status !== 'ready') return 'The template could not be loaded';
		if (!template) {
			return copied
				? `Starts as a copy of ${visibleText(copied.name)}, version ${copied.version}.`
				: 'Describe how a game is installed and run.';
		}
		return `${sourceLabel[template.source]}, version ${template.version}.`;
	});

	let request: AbortController | undefined;

	async function load(target: string | undefined) {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		conflict = undefined;
		problem = '';
		message = '';

		const wanted = target ?? from;
		let text = starter;
		let shown: Template | undefined;
		let source_: Template | undefined;
		let newest: Template | undefined;

		if (wanted !== undefined) {
			const [details, list, doc] = await Promise.all([
				api.get(wanted, own.signal),
				target === undefined ? undefined : api.list(own.signal),
				target === undefined ? import('./yaml-doc.js').catch(() => undefined) : undefined
			]);
			if (own.signal.aborted) return;
			if (!details.ok) {
				onFailure?.(details);
				failure = details;
				status = details.code === 'not_found' ? 'missing' : 'error';
				return;
			}
			text = details.data.yaml;
			if (target === undefined) {
				source_ = details.data.template;
				text = doc?.withName(text, `${source_.name} copy`) ?? text;
			} else {
				shown = details.data.template;
				const slug = shown.slug;
				newest = list?.ok ? list.data.items.find((item) => item.slug === slug) : undefined;
			}
		}

		template = shown;
		copied = source_;
		latest = newest;
		initial = text;
		dirty = false;
		loaded += 1;
		status = 'ready';
	}

	// The page asks for another version when its address changes. After a save the version
	// on screen is already the one the address names.
	$effect(() => {
		const target = id;
		void from;
		untrack(() => {
			if (target !== undefined && target === template?.id && status === 'ready') return;
			void load(target);
		});
		return () => request?.abort();
	});

	/** Opens another version in place of the one on screen. What was typed is dropped. */
	async function open(version: Template) {
		await load(version.id);
		await guard?.pass(async () => onShown?.(version.id));
	}

	const encoder = new TextEncoder();

	/** `onto` is the version to save on top of, when it is not the one on screen. */
	async function save(onto?: Template) {
		if (saving || !source || readOnly || status !== 'ready') return;
		const target = onto ?? template;
		// A template that exists and was not changed has nothing to save.
		if (target && !dirty && !onto) return;
		const yaml = source.text();
		if (encoder.encode(yaml).length > MAX_BYTES) {
			problem = '';
			message = 'The YAML is over 1 MB, which is the most the panel takes for a template.';
			attempt += 1;
			return;
		}
		if (!source.cleared(() => void save(onto))) return;

		saving = true;
		groupProblem = '';
		problem = '';
		message = '';
		const body = { yaml, accept_root: source.acceptRoot() };
		const answer = target
			? await api.update(target.id, body)
			: await api.create({ ...body, source: 'custom', group_id: group });
		saving = false;

		if (answer.ok) {
			conflict = undefined;
			if (!target) {
				await guard?.pass(async () => onCreated(answer.data));
				return;
			}
			const stored = answer.data.template;
			toast(
				stored.id === target.id
					? 'Nothing changed, so there is no new version'
					: `Saved as version ${stored.version}`
			);
			template = stored;
			latest = stored;
			// What comes back is the template as the panel holds it, without the comments.
			source.reset(answer.data.yaml, stored.install_root);
			await guard?.pass(async () => onShown?.(stored.id));
			return;
		}

		onFailure?.(answer);
		if (answer.fields.accept_root && !answer.fields.yaml) {
			source.askRoot(() => void save(onto));
			return;
		}
		if (target && (answer.code === 'conflict' || answer.code === 'not_found')) {
			const list = await api.list();
			const slug = target.slug;
			const found = list.ok ? list.data.items.find((item) => item.slug === slug) : undefined;
			conflict = { latest: found && found.id !== target.id ? found : undefined };
			attempt += 1;
			return;
		}
		problem = answer.fields.yaml ?? '';
		groupProblem = answer.fields.group_id ?? '';
		message = problem || groupProblem ? '' : answer.message;
		attempt += 1;
	}

	const facts = $derived.by(() => {
		if (!template) return [];
		const outdated = template.outdated_servers;
		return [
			{ label: 'Source', value: sourceLabel[template.source], mono: false },
			{ label: 'Version', value: `v${template.version}`, mono: true },
			{
				label: 'Servers',
				value:
					outdated > 0
						? `${template.servers}, ${outdated} on an older version`
						: String(template.servers),
				mono: outdated === 0
			},
			{ label: 'Variables', value: String(template.variables.length), mono: true },
			{
				label: 'Install script',
				value: template.install_root ? 'Runs as root' : 'Runs without root',
				mono: false
			}
		];
	});

	const placeholders = [
		{ name: '{{SERVER_PORT}}', text: 'The port the server was given.' },
		{ name: '{{SERVER_IP}}', text: 'The address it listens on.' },
		{ name: '{{SERVER_MEMORY}}', text: 'Its memory limit in MB.' }
	];
</script>

{#snippet actions()}
	<Button variant="secondary" href={hrefs.list}>{readOnly ? 'Back' : 'Cancel'}</Button>
	{#if status === 'ready'}
		{#if template && older && latest}
			<Button onclick={() => latest && void open(latest)}>Open version {latest.version}</Button>
		{:else if template && builtIn}
			<Button href={hrefs.copy(template.id)}>Copy as new template</Button>
		{:else if template}
			<Button loading={saving} disabled={!dirty} onclick={() => void save()}>
				Save as version {template.version + 1}
			</Button>
		{:else}
			<Button loading={saving} onclick={() => void save()}>Create template</Button>
		{/if}
	{/if}
{/snippet}

<PageHeader
	title={template ? name : status === 'ready' || id === undefined ? 'New template' : 'Template'}
	{description}
	{actions}
/>

{#if status === 'missing'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Title><h2>No such template</h2></Empty.Title>
			<Empty.Description>It may have been deleted since the list was loaded.</Empty.Description>
		</Empty.Header>
		<Empty.Content>
			<Button variant="secondary" href={hrefs.list}>Back to templates</Button>
		</Empty.Content>
	</Empty.Root>
{:else if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Title><h2>Could not load the template</h2></Empty.Title>
			<Empty.Description>{failure?.message}</Empty.Description>
		</Empty.Header>
		<Empty.Content>
			<Button variant="secondary" onclick={() => void load(id)}>Retry</Button>
		</Empty.Content>
	</Empty.Root>
{:else if status === 'loading'}
	<div class="flex flex-wrap items-start gap-4" aria-busy="true">
		<span class="sr-only" role="status">Loading the template</span>
		<div
			class="flex flex-[1_1_300px] flex-col gap-3 rounded-lg border border-border bg-surface p-5"
		>
			<Skeleton class="h-11 w-48" />
			{#each [0, 1, 2, 3] as row (row)}<Skeleton class="h-5" />{/each}
		</div>
		<div
			class="flex min-h-[420px] flex-[2_1_520px] flex-col gap-3 rounded-lg border border-border bg-well p-4"
		>
			{#each ['w-44', 'w-56', 'w-32', 'w-60', 'w-40', 'w-48'] as width (width)}
				<Skeleton class={['h-3 max-w-full', width]} />
			{/each}
		</div>
	</div>
{:else}
	{#if conflict}
		{#key attempt}
			<Alert.Root role="alert">
				<TriangleIcon class="text-warning" aria-hidden="true" />
				{#if newer}
					<Alert.Title>Version {newer.version} was saved while you were editing</Alert.Title>
					<Alert.Description>
						<p>
							Your text is not saved. Save it as version {newer.version + 1}, which replaces what
							version {newer.version} changed, or open version {newer.version} and lose what you typed.
						</p>
						<div class="mt-2.5 flex flex-wrap gap-2">
							<Button variant="secondary" loading={saving} onclick={() => void save(newer)}>
								Save mine as version {newer.version + 1}
							</Button>
							<Button variant="outline" disabled={saving} onclick={() => void open(newer)}>
								Open version {newer.version}
							</Button>
						</div>
					</Alert.Description>
				{:else}
					<Alert.Title>The template changed and your text is not saved</Alert.Title>
					<Alert.Description>
						It may have been deleted. Copy the YAML if you want to keep it, then go back to the
						list.
					</Alert.Description>
				{/if}
			</Alert.Root>
		{/key}
	{:else if template && older && latest}
		<Alert.Root>
			<TriangleIcon class="text-warning" aria-hidden="true" />
			<Alert.Title>
				This is version {template.version}, and version {latest.version} is the latest
			</Alert.Title>
			<Alert.Description>
				A version never changes, so this one can only be read. Servers made with it stay on it until
				they are upgraded.
			</Alert.Description>
		</Alert.Root>
	{:else if template && builtIn}
		<Alert.Root>
			<TriangleIcon class="text-text-secondary" aria-hidden="true" />
			<Alert.Title>Built-in templates cannot be changed</Alert.Title>
			<Alert.Description>
				They come with the panel and are replaced when it is updated. Copy this one as a new
				template to make your own.
			</Alert.Description>
		</Alert.Root>
	{/if}

	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}

	<div class="flex flex-wrap items-start gap-4">
		<section
			aria-labelledby="{uid}-about"
			class="flex min-w-0 flex-[1_1_300px] flex-col gap-4 rounded-lg border border-border bg-surface p-5"
		>
			{#if template}
				<div class="flex items-center gap-3.5">
					<ElementTile symbol={tileSymbol(template.symbol)} size={44} />
					<div class="flex min-w-0 flex-col gap-0.5">
						<h2 id="{uid}-about" class="text-[15px] leading-[22px] font-semibold wrap-anywhere">
							<UntrustedText text={template.name} />
						</h2>
						{#if template.description}
							<p class="text-[13px] wrap-anywhere text-text-secondary">
								<UntrustedText text={template.description} />
							</p>
						{/if}
					</div>
				</div>
				<dl class="text-[13px]">
					{#each facts as row (row.label)}
						<div class="flex justify-between gap-4 border-t border-border py-2.5">
							<dt class="text-text-secondary">{row.label}</dt>
							<dd class={['min-w-0 text-right wrap-anywhere', row.mono && 'font-mono']}>
								{row.value}
							</dd>
						</div>
					{/each}
				</dl>
				{#if !readOnly}
					<p class="text-[13px] leading-5 text-text-secondary">
						Saving adds version {template.version + 1}.
						{template.servers > 0
							? `The ${plural(template.servers, 'server')} on this template ${template.servers === 1 ? 'stays' : 'stay'} on the version ${template.servers === 1 ? 'it has' : 'they have'} until an admin upgrades ${template.servers === 1 ? 'it' : 'them'} on the Startup page.`
							: 'New servers are made with the latest version.'}
					</p>
				{/if}
			{:else}
				<div class="flex flex-col gap-1">
					<h2 id="{uid}-about" class="text-[15px] leading-[22px] font-semibold">
						Writing a template
					</h2>
					<p class="text-[13px] leading-5 text-text-secondary">
						{copied
							? 'Change the name and whatever else should differ. The copy is a template of its own, with its own versions.'
							: 'The text on the right is a template that works. Replace its values with those of your game.'}
					</p>
				</div>
				<GroupField {api} bind:value={group} error={groupProblem} />
				<dl class="text-[13px]">
					{#each placeholders as row (row.name)}
						<div class="flex flex-col gap-0.5 border-t border-border py-2.5">
							<dt class="font-mono">{row.name}</dt>
							<dd class="text-text-secondary">{row.text}</dd>
						</div>
					{/each}
				</dl>
				<p class="text-[13px] leading-5 text-text-secondary">
					These and the template's own variables can be used in the startup command and in the
					values of config files.
				</p>
			{/if}
			{#if !readOnly}
				<p class="text-[13px] leading-5 text-text-secondary">
					Comments are not kept. The panel stores what the YAML says, not its text.
				</p>
			{/if}
		</section>

		<div class="flex min-w-0 flex-[2_1_520px] flex-col">
			{#key loaded}
				<TemplateSource
					bind:this={source}
					bind:dirty
					name={yamlName(template?.name ?? copied?.name ?? 'template')}
					{initial}
					{readOnly}
					allowed={template?.install_root ?? false}
					{problem}
					{attempt}
					onSave={() => void save()}
					level={2}
				/>
			{/key}
		</div>
	</div>
{/if}

<LeaveGuard bind:this={guard} when={dirty && !readOnly}>
	Your changes to the YAML have not been saved.
</LeaveGuard>
