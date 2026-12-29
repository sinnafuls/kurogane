<!--
	Choosing servers of one node of the other panel, and where they go. Nothing is copied until
	the admin has compared the source node's host key.
-->
<script lang="ts">
	import { untrack } from 'svelte';
	import type {
		Copying,
		CopyServers,
		Migration,
		MigrationsApi,
		SourceServer
	} from '#lib/api/admin.js';
	import type { Node, Result } from '#lib/api/panel.js';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { limitRules, parseLimit, portsText, type LimitKind } from '../servers/new-server.js';
	import CopyField from '../sftp/copy-field.svelte';

	interface Props {
		api: MigrationsApi;
		migration: Migration;
		nodes: Node[];
		send: (body: CopyServers) => Promise<Result<Copying>>;
	}

	let { api, migration, nodes, send }: Props = $props();

	const uid = $props.id();
	const MOST = 50;
	const kinds = [
		['memory', 'memory_bytes', 'Memory (GB)', 'GB memory'],
		['cpu', 'cpu_percent', 'CPU (cores)', 'CPU cores'],
		['disk', 'disk_bytes', 'Disk (GB)', 'GB disk']
	] as const;

	const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
	const zones = [...new Set(['UTC', browserZone, ...Intl.supportedValuesOf('timeZone')])];

	let sourceNode = $state(
		untrack(() => (migration.nodes.length === 1 ? String(migration.nodes[0].id) : ''))
	);
	let target = $state('');
	let zone = $state(browserZone || 'UTC');
	let chosen = $state<string[]>([]);
	let running = $state<Record<string, boolean>>({});
	/** Typed limits, by server and kind. */
	let typed = $state<Record<string, string>>({});
	let hostKey = $state('');
	let keyProblem = $state('');
	let asking = $state(false);
	let confirmed = $state(false);
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let pending = $state(false);
	let formElement = $state<HTMLFormElement | null>(null);

	const source = $derived(migration.nodes.find((node) => String(node.id) === sourceNode));
	const listed = $derived(migration.available.filter((server) => server.node_id === source?.id));
	const underWay = $derived(
		new Set(
			migration.servers
				.filter((item) => item.status === 'waiting' || item.status === 'copying')
				.map((item) => item.source_id)
		)
	);
	const copied = $derived(
		new Set(
			migration.servers.filter((item) => item.status === 'done').map((item) => item.source_id)
		)
	);
	const picked = $derived(
		listed.filter(
			(server) =>
				chosen.includes(server.id) && server.problems.length === 0 && !underWay.has(server.id)
		)
	);

	/** The limits the source does not have, or has outside what is accepted here. */
	const needed = (server: SourceServer) =>
		kinds.filter(([kind, key]) => {
			const { min, max } = limitRules[kind];
			return server.limits[key] < min || server.limits[key] > max;
		});

	const amount = (kind: LimitKind, value: number, unit: string) => {
		if (value === 0) return `no ${unit.slice(unit.indexOf(' ') + 1)} limit`;
		const count = Math.round((value / limitRules[kind].unit) * 100) / 100;
		return `${count} ${kind === 'cpu' && count === 1 ? 'CPU core' : unit}`;
	};

	function forgetKey() {
		hostKey = '';
		keyProblem = '';
		confirmed = false;
	}

	async function askHostKey() {
		errors = {};
		if (!source) errors.source_node_id = 'Choose the node to copy from.';
		if (!target) errors.node_id = 'Choose a node.';
		if (!source || !target) return;
		forgetKey();
		const [from, to] = [source.id, target];
		asking = true;
		const result = await api.hostKey(migration.id, { source_node_id: from, node_id: to });
		asking = false;
		// Another pair was chosen meanwhile.
		if (source?.id !== from || target !== to) return;
		if (result.ok) hostKey = result.data.fingerprint;
		else if (result.code !== 'unauthenticated') {
			errors = result.fields;
			keyProblem = result.message;
		}
	}

	async function copy(event: SubmitEvent) {
		event.preventDefault();
		if (pending || !confirmed) return;
		const wrong: Record<string, string> = {};
		if (picked.length === 0) wrong.servers = 'Choose at least one server.';
		if (picked.length > MOST) wrong.servers = `Choose at most ${MOST} servers at a time.`;
		const servers: CopyServers['servers'] = picked.map((server) => {
			if (server.state && server.state !== 'offline' && !running[server.id]) {
				wrong[`${server.id}.running`] = 'Stop it on the other panel, or tick this.';
			}
			const limits = { ...server.limits };
			for (const [kind, key] of needed(server)) {
				const parsed = parseLimit(kind, typed[`${server.id}.${kind}`] ?? '');
				if ('error' in parsed) wrong[`${server.id}.${key}`] = parsed.error;
				else limits[key] = parsed.value;
			}
			return {
				source_id: server.id,
				limits: needed(server).length > 0 ? limits : undefined,
				accept_running: running[server.id] ?? false
			};
		});
		errors = wrong;
		message = '';
		if (Object.keys(wrong).length === 0) {
			pending = true;
			const result = await send({
				node_id: target,
				fingerprint: hostKey,
				time_zone: zone,
				servers
			});
			pending = false;
			if (result.ok) {
				chosen = [];
				running = {};
				return;
			}
			if (result.code === 'unauthenticated') return;
			// The panel names a server by its place in the request.
			const rest: string[] = [];
			for (const [field, text] of Object.entries(result.fields)) {
				const at = /^servers\.(\d+)\.limits\.(\w+)$/.exec(field);
				const server = at && picked[Number(at[1])];
				if (server && needed(server).some(([, key]) => key === at[2])) {
					errors[`${server.id}.${at[2]}`] = text;
				} else rest.push(text);
			}
			message = rest.join(' ') || (Object.keys(errors).length > 0 ? '' : result.message);
			attempt += 1;
		}
		queueMicrotask(() => formElement?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
	}
</script>

<form bind:this={formElement} novalidate onsubmit={copy} class="flex flex-col gap-4">
	<div class="max-w-[560px]">
		<SelectField
			label="Copy from node"
			bind:value={sourceNode}
			error={errors.source_node_id}
			onchange={() => {
				chosen = [];
				forgetKey();
			}}
		>
			<option value="">Choose a node of the other panel</option>
			{#each migration.nodes as node (node.id)}
				<option value={String(node.id)}>
					{visibleText(node.name)} ({visibleText(node.host)})
				</option>
			{/each}
		</SelectField>
	</div>

	{#if source}
		<fieldset
			class="flex min-w-0 flex-col gap-2"
			aria-describedby={errors.servers ? `${uid}-servers-error` : undefined}
		>
			<legend class="mb-2 text-[13px] font-medium">Servers to copy</legend>
			{#if listed.length === 0}
				<p class="text-[13px] text-text-secondary">This node has no servers.</p>
			{:else}
				<ul class="overflow-hidden rounded-lg border border-border bg-surface">
					{#each listed as server (server.id)}
						{const blocked = $derived(server.problems.length > 0 || underWay.has(server.id))}
						{const on = $derived(chosen.includes(server.id) && !blocked)}
						<li class="flex flex-col gap-3 border-b border-border px-4 py-3 last:border-0 sm:px-5">
							<div class="flex items-start gap-3">
								<Checkbox
									id="{uid}-{server.id}"
									class="mt-0.5"
									checked={on}
									disabled={blocked}
									onCheckedChange={(value) => {
										chosen = value
											? [...chosen, server.id]
											: chosen.filter((id) => id !== server.id);
									}}
									aria-describedby="{uid}-{server.id}-facts"
									aria-invalid={errors.servers ? 'true' : undefined}
								/>
								<div class="flex min-w-0 flex-col gap-0.5 text-[13px] wrap-anywhere">
									<label for="{uid}-{server.id}" class="font-medium">
										<UntrustedText text={server.name} />
									</label>
									<div id="{uid}-{server.id}-facts" class="flex flex-col gap-0.5">
										<span class="text-text-secondary">
											<UntrustedText text={server.template} />, owned by
											<UntrustedText text={server.owner_email || 'nobody known'} />.
											{#if server.state}
												State: <UntrustedText text={server.state} />.
											{:else if server.problems.length === 0}
												State not known yet.
											{/if}
										</span>
										<span class="text-text-secondary">
											{kinds
												.map(([kind, key, , unit]) => amount(kind, server.limits[key], unit))
												.join(', ')}. Ports {portsText(server.ports) || 'none'}.
										</span>
										{#each server.problems as problem, index (index)}
											<span class="text-danger"><UntrustedText text={problem} /></span>
										{/each}
										{#if underWay.has(server.id)}
											<span>Being copied now.</span>
										{:else if copied.has(server.id)}
											<span class="text-warning">Copied once already.</span>
										{/if}
									</div>
								</div>
							</div>
							{#if on && needed(server).length > 0}
								<fieldset class="flex flex-col gap-2 pl-7">
									<legend class="mb-2 text-[13px] text-text-secondary">
										Set the limits it cannot take over, for
										<UntrustedText text={server.name} />
									</legend>
									<div class="grid gap-3 sm:grid-cols-3">
										{#each needed(server) as [kind, key, label] (kind)}
											<TextField
												{label}
												type="number"
												mono
												bind:value={
													() => typed[`${server.id}.${kind}`] ?? '',
													(value) => (typed[`${server.id}.${kind}`] = value)
												}
												error={errors[`${server.id}.${key}`]}
											/>
										{/each}
									</div>
								</fieldset>
							{/if}
							{#if on && server.state !== 'offline'}
								{const error = $derived(errors[`${server.id}.running`])}
								<div class="flex flex-col gap-1 pl-7 text-[13px]">
									<div class="flex items-start gap-2 pointer-coarse:min-h-11">
										<Checkbox
											id="{uid}-{server.id}-running"
											class="mt-0.5"
											bind:checked={
												() => running[server.id] ?? false, (value) => (running[server.id] = value)
											}
											aria-invalid={error ? 'true' : undefined}
											aria-describedby={error ? `${uid}-${server.id}-why` : undefined}
										/>
										<label for="{uid}-{server.id}-running" class="wrap-anywhere">
											Copy <UntrustedText text={server.name} /> even if it is not off. Files that change
											while they are read may not fit together.
										</label>
									</div>
									{#if error}
										<p id="{uid}-{server.id}-why" class="text-danger">{error}</p>
									{/if}
								</div>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
			{#if errors.servers}
				<p id="{uid}-servers-error" class="text-[13px] text-danger">{errors.servers}</p>
			{/if}
		</fieldset>
	{/if}

	<div class="grid max-w-[560px] gap-4 sm:grid-cols-2">
		<SelectField
			label="Copy to node"
			bind:value={target}
			error={errors.node_id}
			onchange={forgetKey}
		>
			<option value="">Choose a node</option>
			{#each nodes as node (node.id)}
				<option value={node.id} disabled={node.state !== 'online'}>
					{visibleText(node.name)}{node.state === 'online' ? '' : ' (not connected)'}
				</option>
			{/each}
		</SelectField>
		<SelectField label="Time zone of the schedules" bind:value={zone} error={errors.time_zone}>
			{#each zones as name (name)}
				<option value={name}>{name}</option>
			{/each}
		</SelectField>
	</div>

	<div class="flex max-w-[560px] flex-col items-start gap-3 text-[13px]">
		<Button variant="secondary" loading={asking} onclick={askHostKey}>Get host key</Button>
		{#if keyProblem}
			<p class="text-danger wrap-anywhere" role="alert"><UntrustedText text={keyProblem} /></p>
		{/if}
		{#if hostKey && source}
			<div class="flex w-full flex-col gap-2">
				<p>The new node sees this host key on the source node:</p>
				<CopyField label="Fingerprint" value={hostKey} />
				<p>
					Run this on the source node itself, and compare the <code class="font-mono">SHA256:</code>
					part of the ED25519 line:
				</p>
				<CopyField
					label="Command"
					value="ssh-keyscan -p {source.sftp_port} localhost | ssh-keygen -lf -"
				/>
				<p class="text-text-secondary">
					The password is sent only to a server with this key. If they differ, do not go on.
				</p>
				<div class="flex items-start gap-2 pointer-coarse:min-h-11">
					<Checkbox id="{uid}-confirmed" class="mt-0.5" bind:checked={confirmed} />
					<label for="{uid}-confirmed">The source node shows the same fingerprint.</label>
				</div>
			</div>
		{/if}
	</div>

	<div class="flex max-w-[560px] flex-col gap-1 text-[13px] text-text-secondary">
		<p>Not copied: databases, backups, SSH keys, two-factor, API keys and activity.</p>
		<p>Schedules arrive paused, so that nothing happens twice. Servers are not started.</p>
	</div>

	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive" class="max-w-[560px]">
				<Alert.Description class="text-text wrap-anywhere">
					<UntrustedText text={message} />
				</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}
	<div class="flex flex-col items-start gap-2">
		<Button
			type="submit"
			loading={pending}
			disabled={!confirmed}
			aria-describedby={confirmed ? undefined : `${uid}-why`}
		>
			{picked.length === 0
				? 'Copy servers'
				: picked.length === 1
					? 'Copy 1 server'
					: `Copy ${picked.length} servers`}
		</Button>
		{#if !confirmed}
			<p id="{uid}-why" class="text-[13px] text-text-secondary">
				Get the host key and confirm it first.
			</p>
		{/if}
	</div>
</form>
