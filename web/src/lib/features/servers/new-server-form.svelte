<!--
	The form of design 02 that creates a server: template, details, limits, the template's own
	settings and a summary. It is given the templates and the nodes and asks for a node's ports.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import UnplugIcon from '@lucide/svelte/icons/unplug';
	import { tick, untrack } from 'svelte';
	import {
		createServer,
		listAllocations,
		type CreateServer,
		type Failure,
		type Node,
		type Template,
		type TemplateGroup
	} from '#lib/api/panel.js';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import * as Select from '#lib/components/ui/select/index.js';
	import { Slider } from '#lib/components/ui/slider/index.js';
	import { freePorts } from '#lib/features/nodes/ports.js';
	import { sections } from '#lib/features/templates/groups.js';
	import { cores, gigabytes } from './helpers.js';
	import {
		checkVariable,
		limitRules,
		newKey,
		parseLimit,
		portsText,
		sliderRange,
		type LimitKind
	} from './new-server.js';
	import VariableField from './variable-field.svelte';

	interface Props {
		/** The default first: its group is the one that is open at first. */
		templates: Template[];
		/** In their order. */
		groups: TemplateGroup[];
		nodes: Node[];
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
	}

	let { templates, groups, nodes, onFailure }: Props = $props();

	const uid = $props.id();
	const nodesHref = resolve('/(app)/admin/nodes');
	const MAX_NAME = 64;

	/** What a template's settings start as. Terms that must be accepted start unticked. */
	function defaults(template: Template | undefined) {
		const values: Record<string, string> = {};
		for (const variable of template?.variables ?? []) {
			if (!variable.editable) continue;
			const rules = variable.rules;
			if (rules.type !== 'boolean') values[variable.key] = variable.default;
			else {
				const [yes, no] = rules.digits ? ['1', '0'] : ['true', 'false'];
				values[variable.key] = !rules.must_be_true && variable.default === yes ? yes : no;
			}
		}
		return values;
	}

	// svelte-ignore state_referenced_locally
	const first = templates[0];

	let templateId = $state(first?.id ?? '');
	let image = $state(first?.images[0]?.image ?? '');
	/** The template's settings by key, as the text the panel takes. */
	let values = $state(defaults(first));
	let name = $state('');
	// svelte-ignore state_referenced_locally
	let nodeId = $state(nodes.find((node) => node.state === 'online')?.id ?? '');
	let port = $state('');
	let limits = $state<Record<LimitKind, string>>({ memory: '4', cpu: '2', disk: '20' });

	/** Where the sliders are: at the last number each field held. */
	let positions = $state<Record<LimitKind, number>>({ memory: 4, cpu: 2, disk: 20 });

	let pending = $state(false);
	/** Messages by the field's name in the request, as a 422 names them. */
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let portsStatus = $state<'idle' | 'loading' | 'ready' | 'error'>('idle');
	let free = $state.raw<number[]>([]);

	const template = $derived(templates.find((item) => item.id === templateId));
	const node = $derived(nodes.find((item) => item.id === nodeId));
	/** The groups that hold a template, those in none last. */
	const grouped = $derived(sections(templates, groups));
	/** The group that is open, which is always the chosen template's. */
	const open = $derived(
		grouped.find((section) => section.templates.some((item) => item.id === templateId))
	);
	const offered = $derived((open ?? grouped[0])?.templates ?? []);
	/** What was last chosen in each group, so that going back to one finds it again. */
	const picked: Record<string, string> = {};

	/** Opening a group chooses one of its templates, so none that is out of sight stays chosen. */
	function openGroup(section: (typeof grouped)[number]) {
		if (open) picked[open.id] = templateId;
		const last = section.templates.find((item) => item.id === picked[section.id]);
		pick(last ?? section.templates[0]);
	}

	const variables = $derived(template?.variables.filter((variable) => variable.editable) ?? []);
	/** A template with one image leaves nothing to choose. */
	const choosesImage = $derived((template?.images.length ?? 0) > 1);
	const anyOnline = $derived(nodes.some((item) => item.state === 'online'));
	const noFreePort = $derived(portsStatus === 'ready' && free.length === 0);

	const limitFields: { kind: LimitKind; name: string; unit: string; field: string }[] = [
		{ kind: 'memory', name: 'Memory', unit: 'GB', field: limitRules.memory.field },
		{ kind: 'cpu', name: 'CPU', unit: 'cores', field: limitRules.cpu.field },
		{ kind: 'disk', name: 'Disk', unit: 'GB', field: limitRules.disk.field }
	];

	/** The template's settings, each with its name in the request and the id of its control. */
	const settings = $derived(
		variables.map((variable) => ({
			variable,
			field: `variables.${variable.key}`,
			id: `${uid}-var-${variable.key}`
		}))
	);

	/** What the chosen node has of each, as a guide to what a server can be given. */
	const capacity = $derived.by((): Partial<Record<LimitKind, string>> => {
		const system = node?.system;
		if (!node || !system) return {};
		const count = system.cpu_cores;
		return {
			memory: `${node.name} has ${gigabytes(system.memory_bytes)} GB`,
			cpu: `${node.name} has ${count} ${count === 1 ? 'core' : 'cores'}`,
			disk: `${node.name} has ${gigabytes(system.disk_bytes)} GB`
		};
	});

	/** Where each slider ends: at what the chosen node has. More can still be typed. */
	const ranges = $derived.by(() => {
		const system = node?.system;
		return {
			memory: sliderRange('memory', system?.memory_bytes),
			cpu: sliderRange('cpu', system && system.cpu_cores * 100),
			disk: sliderRange('disk', system?.disk_bytes)
		};
	});

	const memoryFree = $derived.by(() => {
		if (!node?.system) return '';
		const left = node.system.memory_bytes - node.memory_allocated_bytes;
		return left > 0 ? `${gigabytes(left)} GB memory free` : 'No memory free';
	});

	const portHint = $derived.by(() => {
		if (!node) return 'Choose a node first.';
		if (portsStatus === 'loading') return 'Looking up free ports';
		if (portsStatus === 'error')
			return 'The free ports could not be loaded. Empty uses the lowest.';
		if (free.length === 0) return '';
		return `Empty uses the lowest free port. Free: ${portsText(free)}.`;
	});

	/** A typed port as a number, or nothing when it is not one a server can have. */
	function validPort(typed: string): number | undefined {
		const number = /^\d{1,5}$/.test(typed) ? Number(typed) : 0;
		return number >= 1024 && number <= 65_535 ? number : undefined;
	}

	/** As the panel writes a server's address. */
	function addressOf(on: { public_ip: string | null; public_address: string }, port: number) {
		const host = on.public_ip ?? on.public_address;
		return host.includes(':') ? `[${host}]:${port}` : `${host}:${port}`;
	}

	const summary = $derived.by(() => {
		const memory = parseLimit('memory', limits.memory);
		const cpu = parseLimit('cpu', limits.cpu);
		const disk = parseLimit('disk', limits.disk);
		// A typed port that no server can have gives no address, rather than a wrong one.
		const typedPort = port.trim();
		const shownPort = typedPort ? validPort(typedPort) : free[0];
		const count = 'value' in cpu ? cpu.value / 100 : 0;
		return {
			game: template?.name ?? '',
			name: name.trim(),
			address: node && shownPort !== undefined ? addressOf(node, shownPort) : '',
			memory: 'value' in memory ? `${gigabytes(memory.value)} GB` : '',
			cpu: 'value' in cpu ? `${cores(count)} ${count === 1 ? 'core' : 'cores'}` : '',
			disk: 'value' in disk ? `${gigabytes(disk.value)} GB` : ''
		};
	});

	const summaryRows = $derived([
		{ label: 'Game', value: summary.game, mono: false },
		{ label: 'Name', value: summary.name, mono: false },
		{ label: 'Address', value: summary.address, mono: true },
		{ label: 'Memory', value: summary.memory, mono: true },
		{ label: 'CPU', value: summary.cpu, mono: true },
		{ label: 'Disk', value: summary.disk, mono: true }
	]);

	let portsRequest: AbortController | undefined;

	async function loadPorts(id: string) {
		portsRequest?.abort();
		free = [];
		if (!id) {
			portsStatus = 'idle';
			return;
		}
		const own = (portsRequest = new AbortController());
		portsStatus = 'loading';
		const result = await listAllocations(id, own.signal);
		if (own.signal.aborted) return;
		if (!result.ok) {
			onFailure?.(result);
			portsStatus = 'error';
			return;
		}
		free = freePorts(result.data.items);
		portsStatus = 'ready';
	}

	// Each node has its own ports.
	$effect(() => {
		const id = nodeId;
		untrack(() => void loadPorts(id));
		return () => portsRequest?.abort();
	});

	function pick(item: Template) {
		if (item.id === templateId) return;
		templateId = item.id;
		image = item.images[0]?.image ?? '';
		values = defaults(item);
		// What was wrong with the other template's settings is no longer true.
		errors = Object.fromEntries(
			Object.entries(errors).filter(
				([field]) => !field.startsWith('variables.') && field !== 'image' && field !== 'template_id'
			)
		);
	}

	/** The fields in the order they are on the page. */
	const order = $derived([
		'template_id',
		'name',
		'node_id',
		'port',
		...limitFields.map((limit) => limit.field),
		'image',
		...settings.map((setting) => setting.field)
	]);

	function control(field: string): HTMLElement | null {
		let suffix = field;
		if (field === 'template_id') suffix = 'template-0';
		else if (field === 'node_id') suffix = 'node';
		else if (field.startsWith('limits.')) suffix = field.slice(7).split('_')[0];
		else if (field.startsWith('variables.')) suffix = `var-${field.slice(10)}`;
		return document.getElementById(`${uid}-${suffix}`);
	}

	/** Shows what went wrong and puts focus in the first field it is about. */
	async function fail(found: Record<string, string>, text = '') {
		pending = false;
		errors = found;
		message = text;
		attempt += 1;
		await tick();
		const field = order.find((candidate) => found[candidate]);
		if (field) control(field)?.focus();
	}

	/** A field that changes loses its own error. It is checked again when the form is sent. */
	function clear(field: string) {
		if (errors[field]) delete errors[field];
	}

	function limitTyped(kind: LimitKind) {
		clear(limitRules[kind].field);
		const typed = limits[kind].trim();
		if (/^\d+(\.\d+)?$/.test(typed)) positions[kind] = Number(typed);
	}

	function limitMoved(kind: LimitKind, value: number) {
		clear(limitRules[kind].field);
		positions[kind] = value;
		limits[kind] = String(value);
	}

	function nodeChanged() {
		clear('node_id');
		// What was wrong with a port on the other node, such as none being free, is no longer
		// known. A port that no server can have stays wrong on every node.
		const typed = port.trim();
		if (!typed || validPort(typed) !== undefined) clear('port');
	}

	function describedBy(field: string, hint?: string | false): string | undefined {
		const ids = [hint || undefined, errors[field] ? `${uid}-${field}-error` : undefined];
		return ids.filter(Boolean).join(' ') || undefined;
	}

	// The same form sent again carries the same key, so a retry cannot create a second server.
	let sentBody = '';
	let sentKey = '';

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const found: Record<string, string> = {};
		const typedName = name.trim();
		const typedPort = port.trim();

		if (!template) found.template_id = 'Choose a template.';
		if (!typedName) found.name = 'Enter a name.';
		else if ([...typedName].length > MAX_NAME) found.name = `Use at most ${MAX_NAME} characters.`;
		if (!node) found.node_id = 'Choose a node.';

		if (typedPort) {
			if (validPort(typedPort) === undefined) found.port = 'Use a port from 1024 to 65535.';
		} else if (node && noFreePort) {
			found.port = `${node.name} has no free port.`;
		}

		const amounts = {} as Record<LimitKind, number>;
		for (const { kind } of limitFields) {
			const parsed = parseLimit(kind, limits[kind]);
			if ('error' in parsed) found[limitRules[kind].field] = parsed.error;
			else amounts[kind] = parsed.value;
		}

		const sent: Record<string, string> = {};
		for (const variable of variables) {
			const value = values[variable.key] ?? '';
			const wrong = checkVariable(variable, value);
			if (wrong) found[`variables.${variable.key}`] = wrong;
			sent[variable.key] = value;
		}

		if (Object.keys(found).length > 0 || !template || !node) {
			await fail(found);
			return;
		}

		const body: CreateServer = {
			name: typedName,
			template_id: template.id,
			node_id: node.id,
			image,
			limits: {
				memory_bytes: amounts.memory,
				cpu_percent: amounts.cpu,
				disk_bytes: amounts.disk
			},
			variables: sent,
			...(typedPort ? { port: Number(typedPort) } : {})
		};
		const text = JSON.stringify(body);
		if (text !== sentBody) {
			sentBody = text;
			sentKey = newKey();
		}

		pending = true;
		errors = {};
		message = '';
		const result = await createServer(body, sentKey);
		if (result.ok) {
			await goto(resolve('/(app)/servers/[id]', { id: result.data.server.id }));
			return;
		}

		onFailure?.(result);
		const known: Record<string, string> = {};
		const other: string[] = [];
		for (const [field, problem] of Object.entries(result.fields)) {
			if (order.includes(field)) known[field] = problem;
			else other.push(`${field}: ${problem}`);
		}
		if (result.code === 'port_taken') {
			known.port ??= result.message;
			void loadPorts(node.id);
		} else if (result.code === 'node_offline' || result.code === 'node_full')
			known.node_id ??= result.message;
		else if (result.code === 'name_taken') known.name ??= result.message;
		// The panel holds this key for another request, so the next try needs a new one.
		else if (result.code === 'idempotency_mismatch') sentBody = '';

		const named = Object.keys(known).length > 0;
		await fail(known, other.join(' ') || (named ? '' : result.message));
	}
</script>

{#snippet problem(field: string)}
	{#if errors[field]}
		{#key attempt}
			<Field.Error id="{uid}-{field}-error">{errors[field]}</Field.Error>
		{/key}
	{/if}
{/snippet}

<form novalidate onsubmit={submit} class="flex flex-wrap items-start gap-6">
	<div class="flex min-w-0 flex-[2_1_520px] flex-col gap-8">
		{#if grouped.length > 1}
			<fieldset class="flex flex-col">
				<legend class="mb-3 text-[15px] leading-[22px] font-semibold">Group</legend>
				<div class="flex flex-wrap gap-2">
					{#each grouped as section (section.id)}
						<label
							class="flex min-h-9 max-w-full cursor-pointer items-center rounded-lg border border-border bg-surface px-3 py-1.5 text-[13px] hover:border-border-strong has-checked:border-copper has-checked:bg-selected has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-copper pointer-coarse:min-h-11"
						>
							<input
								type="radio"
								class="sr-only"
								name="{uid}-group"
								value={section.id}
								checked={open === section}
								onchange={() => openGroup(section)}
							/>
							<span class="min-w-0 wrap-anywhere">
								<UntrustedText text={section.name || 'Other templates'} />
							</span>
						</label>
					{/each}
				</div>
			</fieldset>
		{/if}

		<fieldset class="flex flex-col gap-3">
			<legend class="mb-3 text-[15px] leading-[22px] font-semibold">Template</legend>
			<div class="grid grid-cols-[repeat(auto-fill,minmax(min(190px,100%),1fr))] gap-2.5">
				{#each offered as item, index (item.id)}
					<label
						class="flex min-h-[104px] cursor-pointer flex-col justify-between gap-3 rounded-lg border border-border bg-surface p-3 hover:border-border-strong has-checked:border-copper has-checked:bg-selected has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-copper"
					>
						<input
							type="radio"
							class="sr-only"
							id="{uid}-template-{index}"
							name="template_id"
							value={item.id}
							checked={templateId === item.id}
							onchange={() => pick(item)}
							aria-describedby={describedBy('template_id')}
						/>
						<span
							class={[
								'font-mono text-xl leading-6 font-semibold',
								templateId === item.id && 'text-copper'
							]}
							aria-hidden="true"
						>
							{item.symbol}
						</span>
						<span class="flex min-w-0 flex-col">
							<span class="font-medium wrap-anywhere">{item.name}</span>
							<span class="text-xs leading-4 text-text-secondary">
								{item.images.map((option) => option.label).join(', ')}
							</span>
						</span>
					</label>
				{/each}
			</div>
			{@render problem('template_id')}
		</fieldset>

		<section aria-labelledby="{uid}-details" class="flex flex-col gap-3.5">
			<h2 id="{uid}-details" class="text-[15px] leading-[22px] font-semibold">Details</h2>

			{#if !anyOnline}
				<Alert.Root>
					<UnplugIcon class="text-warning" aria-hidden="true" />
					<Alert.Title>No node is online</Alert.Title>
					<Alert.Description>
						A server can only be created on a node that is connected. See what the nodes are doing
						on the <a href={nodesHref}>nodes page</a>.
					</Alert.Description>
				</Alert.Root>
			{:else if node && noFreePort}
				<Alert.Root>
					<UnplugIcon class="text-warning" aria-hidden="true" />
					<Alert.Title>{node.name} has no free port</Alert.Title>
					<Alert.Description>
						Every server needs a port of its own. Add ports to this node on the
						<a href={nodesHref}>nodes page</a>, or choose another node.
					</Alert.Description>
				</Alert.Root>
			{/if}

			<!-- Name, node and port share a row wherever three fields of 180 px fit, as in design 02. -->
			<div class="grid grid-cols-[repeat(auto-fit,minmax(min(180px,100%),1fr))] items-start gap-4">
				<Field.Field>
					<Field.Label for="{uid}-name">Name</Field.Label>
					<Input
						bind:value={name}
						oninput={() => clear('name')}
						id="{uid}-name"
						name="name"
						autocomplete="off"
						autocapitalize="none"
						autocorrect="off"
						spellcheck={false}
						aria-required="true"
						aria-invalid={errors.name ? 'true' : undefined}
						aria-describedby={describedBy('name')}
					/>
					{@render problem('name')}
				</Field.Field>

				<Field.Field>
					<Field.Label for="{uid}-node">Node</Field.Label>
					<Select.Root type="single" bind:value={nodeId} onValueChange={nodeChanged}>
						<Select.Trigger
							id="{uid}-node"
							class="w-full"
							data-placeholder={node ? undefined : ''}
							aria-required="true"
							aria-invalid={errors.node_id ? 'true' : undefined}
							aria-describedby={describedBy('node_id', memoryFree && `${uid}-node-hint`)}
						>
							{node?.name ?? 'Choose a node'}
						</Select.Trigger>
						<Select.Content>
							{#each nodes as item (item.id)}
								<Select.Item value={item.id} label={item.name} disabled={item.state !== 'online'}>
									{item.name}
									{#if item.state !== 'online'}
										<span class="text-text-secondary">
											{item.state === 'offline' ? 'offline' : 'not enrolled'}
										</span>
									{/if}
								</Select.Item>
							{/each}
						</Select.Content>
					</Select.Root>
					{#if memoryFree}
						<Field.Description id="{uid}-node-hint">{memoryFree}</Field.Description>
					{/if}
					{@render problem('node_id')}
				</Field.Field>

				<Field.Field>
					<Field.Label for="{uid}-port">Port</Field.Label>
					<Input
						bind:value={port}
						oninput={() => clear('port')}
						id="{uid}-port"
						name="port"
						inputmode="numeric"
						autocomplete="off"
						placeholder={free.length > 0 ? String(free[0]) : undefined}
						class="font-mono"
						aria-invalid={errors.port ? 'true' : undefined}
						aria-describedby={describedBy('port', portHint && `${uid}-port-hint`)}
					/>
					{#if portHint}
						<Field.Description id="{uid}-port-hint">{portHint}</Field.Description>
					{/if}
					{@render problem('port')}
				</Field.Field>
			</div>
		</section>

		<section aria-labelledby="{uid}-limits" class="flex flex-col gap-3.5">
			<h2 id="{uid}-limits" class="text-[15px] leading-[22px] font-semibold">Limits</h2>
			<div
				class="grid grid-cols-[repeat(auto-fit,minmax(min(180px,100%),1fr))] items-start gap-x-8 gap-y-4 rounded-lg border border-border bg-surface p-5"
			>
				{#each limitFields as { kind, name: limit, unit, field } (kind)}
					<Field.Field>
						<div class="flex items-center justify-between gap-3">
							<Field.Label for="{uid}-{kind}">{limit} ({unit})</Field.Label>
							<Input
								bind:value={limits[kind]}
								oninput={() => limitTyped(kind)}
								id="{uid}-{kind}"
								name={field}
								inputmode="decimal"
								autocomplete="off"
								class="w-20 text-right font-mono"
								aria-required="true"
								aria-invalid={errors[field] ? 'true' : undefined}
								aria-describedby={describedBy(field, capacity[kind] && `${uid}-${kind}-hint`)}
							/>
						</div>
						<Slider
							value={positions[kind]}
							{...ranges[kind]}
							aria-label={limit}
							aria-valuetext="{positions[kind]} {unit}"
							onValueChange={(value) => limitMoved(kind, value)}
						/>
						<div class="flex justify-between gap-3 text-xs leading-4 text-text-secondary">
							<span class="flex-none font-mono" aria-hidden="true">{ranges[kind].min}</span>
							{#if capacity[kind]}
								<span id="{uid}-{kind}-hint" class="min-w-0 text-right wrap-anywhere">
									{capacity[kind]}
								</span>
							{:else}
								<span class="font-mono" aria-hidden="true">{ranges[kind].max}</span>
							{/if}
						</div>
						{@render problem(field)}
					</Field.Field>
				{/each}
			</div>
		</section>

		{#if variables.length > 0 || choosesImage}
			<section aria-labelledby="{uid}-settings" class="flex flex-col gap-3.5">
				<h2 id="{uid}-settings" class="text-[15px] leading-[22px] font-semibold">Settings</h2>
				<div class="flex flex-col gap-4">
					<!-- The image is the template's to offer, so it sits with the template's settings. -->
					{#if template && choosesImage}
						<Field.Field class="max-w-sm">
							<Field.Label for="{uid}-image">Image</Field.Label>
							<Select.Root type="single" bind:value={image} onValueChange={() => clear('image')}>
								<Select.Trigger
									id="{uid}-image"
									class="w-full"
									aria-invalid={errors.image ? 'true' : undefined}
									aria-describedby={describedBy('image')}
								>
									{template.images.find((option) => option.image === image)?.label ??
										'Choose an image'}
								</Select.Trigger>
								<Select.Content>
									{#each template.images as option (option.image)}
										<Select.Item value={option.image} label={option.label}>
											{option.label}
										</Select.Item>
									{/each}
								</Select.Content>
							</Select.Root>
							{@render problem('image')}
						</Field.Field>
					{/if}
					{#each settings as { variable, field, id } (variable.key)}
						<VariableField
							{variable}
							bind:value={values[variable.key]}
							{id}
							error={errors[field]}
							{attempt}
							onchange={() => clear(field)}
						/>
					{/each}
				</div>
			</section>
		{/if}
	</div>

	<aside
		aria-labelledby="{uid}-summary"
		class="flex min-w-0 flex-[1_1_300px] flex-col gap-4 rounded-lg border border-border bg-surface p-5"
	>
		<h2 id="{uid}-summary" class="text-[15px] leading-[22px] font-semibold">Summary</h2>
		<dl class="text-[13px]">
			{#each summaryRows as row (row.label)}
				<div class="flex justify-between gap-4 border-t border-border py-2.5">
					<dt class="text-text-secondary">{row.label}</dt>
					<dd class={['min-w-0 text-right wrap-anywhere', row.mono && 'font-mono']}>
						{#if row.value}
							<span data-private={row.label === 'Address' ? true : undefined}>{row.value}</span>
						{:else}
							<span class="text-text-tertiary" aria-hidden="true">–</span>
							<span class="sr-only">Not set</span>
						{/if}
					</dd>
				</div>
			{/each}
		</dl>

		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}

		<Button type="submit" loading={pending} class="w-full">Create and install</Button>
		<p class="text-xs leading-[18px] text-text-secondary">
			The server starts once the install finishes. You can watch progress in the console.
		</p>
	</aside>
</form>
