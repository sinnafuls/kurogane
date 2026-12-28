<!--
	What moving a server to the latest version of its template changes, shown before it is
	done. Settings the new version adds, and ones whose value it no longer allows, are asked for
	here. Not drawn in the designs.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { Failure, Startup, Template, TemplateVariable } from '#lib/api/panel.js';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { checkVariable } from '#lib/features/servers/new-server.js';
	import VariableField from '#lib/features/servers/variable-field.svelte';
	import type { StartupApi } from './api.js';

	interface Props {
		open: boolean;
		api: StartupApi;
		startup: Startup;
		onUpgraded: (next: Startup) => void;
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
	}

	let { open = $bindable(false), api, startup, onUpgraded, onFailure }: Props = $props();

	const uid = $props.id();

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let loadMessage = $state('');
	let next = $state.raw<Template>();
	/** The settings that are asked for, with why. */
	let asked = $state.raw<{ variable: TemplateVariable; added: boolean }[]>([]);
	let values = $state<Record<string, string>>({});
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	let pending = $state(false);
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let request: AbortController | undefined;

	/** What a setting starts as. Terms that must be accepted start unticked. */
	function initial(variable: TemplateVariable): string {
		const rules = variable.rules;
		if (rules.type !== 'boolean' || !rules.must_be_true) return variable.default;
		return rules.digits ? '0' : 'false';
	}

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		errors = {};
		message = '';
		pending = false;
		const id = startup.latest_template_id;
		if (!id) return;
		const result = await api.template(id, own.signal);
		if (own.signal.aborted) return;
		if (!result.ok) {
			onFailure?.(result);
			loadMessage = result.message;
			status = 'error';
			return;
		}
		const found = result.data.template;
		const current = new Map(startup.variables.map((variable) => [variable.key, variable]));
		const rows: typeof asked = [];
		const start: Record<string, string> = {};
		for (const variable of found.variables) {
			const had = current.get(variable.key);
			// A value the new rules still allow is kept, and is not asked about.
			if (had && checkVariable(variable, had.value) === undefined) continue;
			rows.push({ variable, added: !had });
			start[variable.key] = initial(variable);
		}
		next = found;
		asked = rows;
		values = start;
		status = 'ready';
	}

	$effect(() => {
		if (!open) return;
		untrack(() => void load());
		return () => request?.abort();
	});

	const removed = $derived.by(() => {
		const kept = new Set(next?.variables.map((variable) => variable.key));
		return startup.variables.filter((variable) => !kept.has(variable.key));
	});
	const imageKept = $derived(next?.images.some((option) => option.image === startup.image));
	const ownCommand = $derived(startup.command !== startup.default_command);

	async function fail(found: Record<string, string>, text = '') {
		pending = false;
		errors = found;
		message = text;
		attempt += 1;
		await tick();
		const first = asked.find((row) => found[`variables.${row.variable.key}`]);
		if (first) document.getElementById(`${uid}-var-${first.variable.key}`)?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending || !next) return;
		const found: Record<string, string> = {};
		for (const { variable } of asked) {
			const wrong = checkVariable(variable, values[variable.key] ?? '');
			if (wrong) found[`variables.${variable.key}`] = wrong;
		}
		if (Object.keys(found).length > 0) {
			await fail(found);
			return;
		}
		pending = true;
		errors = {};
		message = '';
		const result = await api.upgrade({ template_id: next.id, variables: { ...values } });
		if (!open) return;
		if (result.ok) {
			pending = false;
			open = false;
			onUpgraded(result.data);
			return;
		}
		onFailure?.(result);
		const known: Record<string, string> = {};
		const other: string[] = [];
		for (const [field, problem] of Object.entries(result.fields)) {
			if (asked.some((row) => `variables.${row.variable.key}` === field)) known[field] = problem;
			else if (field === 'command') {
				other.push(`The server's own startup command cannot be kept: ${problem}`);
			} else if (field === 'template_id') {
				other.push('A newer version was saved meanwhile. Close this and review it again.');
			} else other.push(`${field}: ${problem}`);
		}
		const named = Object.keys(known).length > 0;
		await fail(known, other.join(' ') || (named ? '' : result.message));
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
		<Dialog.Header>
			<Dialog.Title>
				{next && status === 'ready' ? `Upgrade to version ${next.version}?` : 'Upgrade the server'}
			</Dialog.Title>
			<Dialog.Description>
				This server is on version {startup.template_version} of its template. The upgrade applies the
				next time the server starts.
			</Dialog.Description>
		</Dialog.Header>

		{#if status === 'loading'}
			<div class="flex flex-col gap-3" aria-busy="true">
				<span class="sr-only" role="status">Loading the new version</span>
				{#each [0, 1, 2] as row (row)}<Skeleton class="h-5" />{/each}
			</div>
		{:else if status === 'error'}
			<Alert.Root variant="destructive" role="alert">
				<Alert.Title>Could not load the new version</Alert.Title>
				<Alert.Description class="text-text">{loadMessage}</Alert.Description>
			</Alert.Root>
			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Close</Button>
				<Button variant="secondary" onclick={() => void load()}>Retry</Button>
			</Dialog.Footer>
		{:else if next}
			<form novalidate onsubmit={submit} class="flex flex-col gap-4">
				<ul
					class="flex flex-col gap-2 rounded-lg border border-border bg-surface p-3.5 text-[13px] leading-5"
				>
					{#if asked.length === 0 && removed.length === 0}
						<li>Every setting keeps its value.</li>
					{:else}
						<li>Settings keep their values where the new version still allows them.</li>
					{/if}
					{#each removed as variable (variable.key)}
						<li class="wrap-anywhere">
							<UntrustedText text={variable.label} />
							<span class="font-mono text-xs text-text-tertiary">{variable.key}</span> is removed.
						</li>
					{/each}
					{#if !imageKept}
						<li class="wrap-anywhere">
							The image is no longer offered, so the server changes to
							{visibleText(next.images[0]?.label ?? 'the default')}.
						</li>
					{/if}
					{#if ownCommand}
						<li>The server's own startup command is kept.</li>
					{/if}
					<li class="text-text-secondary">
						Files are not touched. The install script runs only on a reinstall.
					</li>
				</ul>

				{#if asked.length > 0}
					<fieldset class="flex flex-col gap-4">
						<legend class="mb-3 font-medium">Settings to choose</legend>
						{#each asked as { variable, added } (variable.key)}
							<div class="flex flex-col gap-1">
								<VariableField
									{variable}
									bind:value={values[variable.key]}
									id="{uid}-var-{variable.key}"
									error={errors[`variables.${variable.key}`]}
									{attempt}
									onchange={() => {
										delete errors[`variables.${variable.key}`];
									}}
								/>
								<p class="text-xs text-text-tertiary">
									{added ? 'New in this version.' : 'The value it had is no longer allowed.'}
								</p>
							</div>
						{/each}
					</fieldset>
				{/if}

				{#if message}
					{#key attempt}
						<Alert.Root variant="destructive">
							<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
						</Alert.Root>
					{/key}
				{/if}

				<Dialog.Footer>
					<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
					<Button type="submit" loading={pending}>Upgrade server</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
