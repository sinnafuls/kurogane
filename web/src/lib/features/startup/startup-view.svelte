<!--
	The Startup page of design 16: the command, the image and the template's variables, and
	the reinstall. It asks for the server's startup itself. The switches of the design that
	start a server with its node and restart it after a crash are not here yet, and the upgrade
	to a newer version of the template is not drawn. Labels, descriptions and the command come
	from the template, which may be an imported egg.
-->
<script lang="ts">
	import CircleArrowUpIcon from '@lucide/svelte/icons/circle-arrow-up';
	import LockIcon from '@lucide/svelte/icons/lock';
	import SearchIcon from '@lucide/svelte/icons/search';
	import ServerOffIcon from '@lucide/svelte/icons/server-off';
	import { onMount, tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Failure, Result, Startup, StartupVariable, UpdateStartup } from '#lib/api/panel.js';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { visibleName } from '#lib/features/files/file-name.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import * as Select from '#lib/components/ui/select/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import ReinstallDialog from '#lib/features/console/reinstall-dialog.svelte';
	import { checkVariable, tooLong } from '#lib/features/servers/new-server.js';
	import VariableField from '#lib/features/servers/variable-field.svelte';
	import type { StartupApi } from './api.js';
	import UpgradeDialog from './upgrade-dialog.svelte';

	interface Props {
		api: StartupApi;
		/** Admins change every variable, and upgrade the server. */
		admin: boolean;
		/** Whether the viewer has `startup.write`. */
		canWrite: boolean;
		/** Whether the viewer has `startup.command`. */
		canCommand: boolean;
		/** Why nothing or not everything can be done now. */
		blocked?: 'suspended' | 'offline' | 'installing' | 'changing';
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
		/** Given when the viewer may reinstall the server now. */
		reinstall?: { name: string; run: (name: string) => Promise<Result<unknown>> };
	}

	let { api, admin, canWrite, canCommand, blocked, onFailure, reinstall }: Props = $props();

	const uid = $props.id();
	/** A list this long gets a filter. */
	const FILTER_FROM = 10;
	/** More images than this are a menu, not a row of buttons. */
	const MAX_SEGMENTS = 4;

	let startup = $state.raw<Startup>();
	let loadFailure = $state.raw<Failure>();

	let values = $state<Record<string, string>>({});
	let image = $state('');
	let command = $state('');
	let editing = $state(false);

	let saving = $state(false);
	/** Messages by the field's name in the request, as a 422 names them. */
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let query = $state('');
	let upgrading = $state(false);
	let reinstalling = $state(false);
	let commandPanel = $state<HTMLElement | null>(null);

	function adopt(next: Startup) {
		startup = next;
		values = Object.fromEntries(next.variables.map((variable) => [variable.key, variable.value]));
		image = next.image;
		command = next.command;
		editing = false;
		errors = {};
		message = '';
	}

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		loadFailure = undefined;
		const result = await api.get(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) adopt(result.data);
		else {
			onFailure?.(result);
			loadFailure = result;
		}
	}

	onMount(() => {
		if (blocked !== 'suspended') void load();
		return () => request?.abort();
	});

	const locked = $derived(
		!canWrite || blocked === 'installing' || blocked === 'suspended' || blocked === 'changing'
	);

	// A change leaves other settings behind than were here before it.
	let changing = false;
	$effect(() => {
		const now = blocked === 'changing';
		if (changing && !now) untrack(() => void load());
		changing = now;
	});
	const mayCommand = $derived(canCommand && !locked);

	const dirty = $derived.by(() => {
		if (!startup) return false;
		if (image !== startup.image || command !== startup.command) return true;
		return startup.variables.some((variable) => values[variable.key] !== variable.value);
	});

	const shown = $derived.by(() => {
		const wanted = query.trim().toLowerCase();
		const all = startup?.variables ?? [];
		if (!wanted) return all;
		return all.filter(
			(variable) =>
				variable.label.toLowerCase().includes(wanted) || variable.key.toLowerCase().includes(wanted)
		);
	});

	const choosesImage = $derived((startup?.images.length ?? 0) > 1);
	const imageLabel = $derived(
		visibleText(startup?.images.find((option) => option.image === image)?.label ?? image)
	);
	/** The command with its placeholders at the odd indexes. */
	const parts = $derived(command.split(/(\{\{[A-Z][A-Z0-9_]*\}\})/));

	function mayChange(variable: StartupVariable): boolean {
		return !locked && (admin || variable.editable);
	}

	function note(variable: StartupVariable): string | undefined {
		if (admin) {
			if (variable.hidden) return 'Hidden from members';
			return variable.editable ? undefined : 'Admins only';
		}
		return variable.editable ? undefined : 'Set by an admin';
	}

	function clear(field: string) {
		if (errors[field]) delete errors[field];
	}

	async function editCommand() {
		editing = true;
		await tick();
		document.getElementById(`${uid}-command`)?.focus();
	}

	async function resetCommand() {
		if (!startup) return;
		command = startup.default_command;
		clear('command');
		// The button is gone once the command is the template's own.
		await tick();
		const first = commandPanel?.querySelector<HTMLElement>('textarea, button');
		first?.focus({ preventScroll: true });
	}

	function discard() {
		if (startup) adopt(startup);
	}

	/** Shows what went wrong and puts focus in the first field it is about. */
	async function fail(found: Record<string, string>, text = '') {
		saving = false;
		errors = found;
		message = text;
		attempt += 1;
		if (found.command) editing = true;
		// A field that the filter hides could not be shown its error.
		if (Object.keys(found).some((field) => field.startsWith('variables.'))) query = '';
		await tick();
		const order = [
			'command',
			'image',
			...(startup?.variables.map((variable) => `variables.${variable.key}`) ?? [])
		];
		const field = order.find((candidate) => found[candidate]);
		if (!field) return;
		const suffix = field.startsWith('variables.') ? `var-${field.slice(10)}` : field;
		document.getElementById(`${uid}-${suffix}`)?.focus();
	}

	async function save(event?: SubmitEvent) {
		event?.preventDefault();
		if (saving || !startup || !dirty || locked) return;

		const found: Record<string, string> = {};
		const sent: Record<string, string> = {};
		for (const variable of startup.variables) {
			const value = values[variable.key] ?? '';
			if (value === variable.value) continue;
			const wrong = checkVariable(variable, value);
			if (wrong) found[`variables.${variable.key}`] = wrong;
			sent[variable.key] = value;
		}
		const body: UpdateStartup = {};
		if (image !== startup.image) body.image = image;
		if (Object.keys(sent).length > 0) body.variables = sent;
		if (command !== startup.command) {
			if (command.trim() === '') found.command = 'Enter a command, or reset it to the default.';
			else if (tooLong(command)) found.command = 'Use at most 32 KiB for the command.';
			body.command = command === startup.default_command ? null : command;
		}
		if (Object.keys(found).length > 0) {
			await fail(found);
			return;
		}

		saving = true;
		errors = {};
		message = '';
		const result = await api.update(body);
		if (result.ok) {
			saving = false;
			adopt(result.data);
			toast('Startup saved. It applies the next time the server starts.');
			return;
		}

		onFailure?.(result);
		const known: Record<string, string> = {};
		const other: string[] = [];
		const keys = new Set(startup.variables.map((variable) => `variables.${variable.key}`));
		for (const [field, problem] of Object.entries(result.fields)) {
			if (field === 'command' || field === 'image' || keys.has(field)) known[field] = problem;
			else other.push(`${field}: ${problem}`);
		}
		const named = Object.keys(known).length > 0;
		await fail(known, other.join(' ') || (named ? '' : result.message));
	}

	function upgraded(next: Startup) {
		adopt(next);
		toast(`Upgraded to version ${next.template_version}. It applies at the next start.`);
	}

	const panel = 'overflow-hidden rounded-lg border border-border bg-surface';
	const row =
		'flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 border-t border-border-subtle px-5 py-[13px]';
	const segment =
		'flex h-7 items-center justify-center rounded-md px-[11px] text-[13px] whitespace-nowrap text-text-secondary hover:text-text disabled:cursor-not-allowed disabled:hover:text-text-secondary aria-pressed:bg-border aria-pressed:text-text pointer-coarse:h-11 pointer-coarse:min-w-11';
</script>

<form
	novalidate
	onsubmit={save}
	class="mx-auto flex w-full max-w-[1240px] flex-col gap-5 p-4 md:px-6 md:py-6"
>
	{#if blocked === 'suspended'}
		<Alert.Root>
			<LockIcon aria-hidden="true" />
			<Alert.Title>The server is suspended</Alert.Title>
			<Alert.Description>
				Its startup settings cannot be seen or changed until the suspension is lifted.
			</Alert.Description>
		</Alert.Root>
	{:else if blocked === 'offline'}
		<Alert.Root>
			<ServerOffIcon aria-hidden="true" />
			<Alert.Title>The node is offline</Alert.Title>
			<Alert.Description>
				Changes are still stored. The node gets them when it is back, before the server starts.
			</Alert.Description>
		</Alert.Root>
	{:else if blocked === 'installing'}
		<Alert.Root>
			<LockIcon aria-hidden="true" />
			<Alert.Title>The server is being installed</Alert.Title>
			<Alert.Description>Nothing here can be changed until that has finished.</Alert.Description>
		</Alert.Root>
	{/if}

	{#if blocked === 'suspended'}
		<!-- Nothing to show. -->
	{:else if loadFailure}
		<div
			class="flex flex-col items-center gap-3 rounded-lg border border-border bg-surface p-8 text-center"
			role="alert"
		>
			<h2 class="text-sm font-medium">Could not load the startup settings</h2>
			<p class="text-[13px] text-text-secondary">{loadFailure.message}</p>
			<Button variant="secondary" onclick={() => void load()}>Retry</Button>
		</div>
	{:else if !startup}
		<div class="flex flex-col gap-5" aria-busy="true">
			<span class="sr-only" role="status">Loading the startup settings</span>
			<Skeleton class="h-12 w-64" />
			<div class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-5">
				<Skeleton class="h-4 w-36" />
				<Skeleton class="h-12" />
			</div>
			<div class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-5">
				<Skeleton class="h-4 w-24" />
				{#each [0, 1, 2, 3] as line (line)}<Skeleton class="h-9" />{/each}
			</div>
		</div>
	{:else}
		{#if admin && startup.latest_template_id && blocked !== 'installing' && blocked !== 'changing'}
			<Alert.Root>
				<CircleArrowUpIcon class="text-copper" aria-hidden="true" />
				<Alert.Title>A newer version of the template is ready</Alert.Title>
				<Alert.Description>
					<p>
						This server is on version {startup.template_version}. An upgrade keeps its files and the
						settings that still fit.
					</p>
					<div class="mt-2.5 flex flex-wrap items-center gap-x-3 gap-y-1.5">
						<Button
							variant="secondary"
							disabled={dirty}
							aria-describedby={dirty ? `${uid}-upgrade-hint` : undefined}
							onclick={() => (upgrading = true)}
						>
							Review upgrade
						</Button>
						{#if dirty}
							<span id="{uid}-upgrade-hint" class="text-xs">
								Save or discard your changes first.
							</span>
						{/if}
					</div>
				</Alert.Description>
			</Alert.Root>
		{/if}

		<header
			class="flex flex-wrap items-center justify-between gap-4 border-b border-border pb-4 md:pb-5"
		>
			<div class="flex flex-col gap-1">
				<h2 class="text-2xl leading-[30px] font-semibold tracking-tight">Startup</h2>
				<p class="text-[13px] text-text-secondary">
					{canWrite
						? 'Changes apply the next time the server starts.'
						: 'You can see these settings but not change them.'}
				</p>
			</div>
			{#if !locked}
				<div class="flex flex-wrap gap-2">
					<Button
						variant="ghost"
						class="text-text-secondary"
						disabled={!dirty || saving}
						onclick={discard}
					>
						Discard
					</Button>
					<Button type="submit" loading={saving} disabled={!dirty}>Save changes</Button>
				</div>
			{/if}
		</header>

		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}

		<section bind:this={commandPanel} aria-labelledby="{uid}-command-title" class={panel}>
			<div class="flex flex-wrap items-center justify-between gap-3 px-5 py-4">
				<div class="flex flex-col gap-0.5">
					<h3 id="{uid}-command-title" class="text-[15px] leading-[22px] font-semibold">
						Startup command
					</h3>
					{#if command !== startup.default_command}
						<p class="text-[13px] text-text-secondary">Changed from the template's command.</p>
					{/if}
				</div>
				{#if mayCommand}
					<span class="flex flex-wrap gap-2">
						{#if command !== startup.default_command}
							<Button variant="secondary" onclick={() => void resetCommand()}>
								Reset to default
							</Button>
						{/if}
						{#if !editing}
							<Button variant="secondary" onclick={() => void editCommand()}>Edit</Button>
						{/if}
					</span>
				{/if}
			</div>
			<div class="flex flex-col gap-1.5 px-5 pb-5">
				{#if editing && mayCommand}
					<Textarea
						bind:value={command}
						oninput={() => clear('command')}
						id="{uid}-command"
						rows={2}
						autocomplete="off"
						autocapitalize="none"
						autocorrect="off"
						spellcheck={false}
						class="font-mono text-[13px] leading-[22px]"
						aria-labelledby="{uid}-command-title"
						aria-invalid={errors.command ? 'true' : undefined}
						aria-describedby="{uid}-command-hint{errors.command ? ` ${uid}-command-error` : ''}"
					/>
					<p id="{uid}-command-hint" class="text-[13px] text-text-secondary">
						<span class="font-mono">{'{{NAME}}'}</span> stands for a variable's value. A setting below
						is named by the key beside its label.
					</p>
				{:else}
					<code
						class="block rounded-md border border-border bg-well px-4 py-3.5 font-mono text-[13px] leading-[22px] wrap-anywhere"
					>
						{#each parts as part, index (index)}{#if index % 2}<span class="text-copper">
									{part}
								</span>{:else}{visibleName(part)}{/if}{/each}
					</code>
					{#if canWrite && !canCommand}
						<p class="text-[13px] text-text-secondary">Only an admin can change the command.</p>
					{/if}
				{/if}
				{#if errors.command}
					{#key attempt}
						<Field.Error id="{uid}-command-error" class="wrap-anywhere">
							{errors.command}
						</Field.Error>
					{/key}
				{/if}
			</div>
		</section>

		<section aria-labelledby="{uid}-settings-title" class={panel}>
			<div class="flex flex-wrap items-center justify-between gap-3 px-5 py-4">
				<h3 id="{uid}-settings-title" class="text-[15px] leading-[22px] font-semibold">Settings</h3>
				{#if startup.variables.length > FILTER_FROM}
					<InputGroup.Root class="max-w-[280px] flex-[1_1_200px]">
						<InputGroup.Addon class="pl-2.5 text-text-tertiary">
							<SearchIcon class="size-4" aria-hidden="true" />
						</InputGroup.Addon>
						<InputGroup.Input
							bind:value={query}
							type="search"
							aria-label="Filter settings"
							placeholder="Filter settings"
							autocomplete="off"
							spellcheck={false}
							class="px-2 text-[13px] [&::-webkit-search-cancel-button]:hidden"
						/>
					</InputGroup.Root>
				{/if}
			</div>

			{#if choosesImage && !query.trim()}
				<div class={row}>
					<div class="flex min-w-0 flex-[1_1_260px] flex-col gap-px">
						<span id="{uid}-image-label" class="font-medium">Image</span>
						<span class="font-mono text-xs wrap-anywhere text-text-secondary">
							{visibleText(image)}
						</span>
					</div>
					<div class="flex min-w-0 flex-col items-end gap-1.5">
						{#if startup.images.length <= MAX_SEGMENTS}
							<div
								role="group"
								aria-labelledby="{uid}-image-label"
								aria-describedby={errors.image ? `${uid}-image-error` : undefined}
								class="flex flex-wrap gap-0.5 rounded-lg border border-border bg-well p-0.5"
							>
								{#each startup.images as option, index (option.image)}
									<button
										type="button"
										id={index === 0 ? `${uid}-image` : undefined}
										aria-pressed={image === option.image}
										disabled={locked}
										class={segment}
										onclick={() => {
											image = option.image;
											clear('image');
										}}
									>
										{visibleText(option.label)}
									</button>
								{/each}
							</div>
						{:else}
							<Select.Root
								type="single"
								bind:value={image}
								onValueChange={() => clear('image')}
								disabled={locked}
							>
								<Select.Trigger
									id="{uid}-image"
									class="w-full min-w-0 sm:w-60"
									aria-labelledby="{uid}-image-label"
									aria-invalid={errors.image ? 'true' : undefined}
									aria-describedby={errors.image ? `${uid}-image-error` : undefined}
								>
									<span class="truncate">{imageLabel}</span>
								</Select.Trigger>
								<Select.Content>
									{#each startup.images as option (option.image)}
										<Select.Item value={option.image} label={visibleText(option.label)} />
									{/each}
								</Select.Content>
							</Select.Root>
						{/if}
						{#if errors.image}
							{#key attempt}
								<Field.Error id="{uid}-image-error">{errors.image}</Field.Error>
							{/key}
						{/if}
					</div>
				</div>
			{/if}

			{#each shown as variable (variable.key)}
				<VariableField
					{variable}
					bind:value={values[variable.key]}
					id="{uid}-var-{variable.key}"
					layout="row"
					error={errors[`variables.${variable.key}`]}
					{attempt}
					locked={!mayChange(variable)}
					note={note(variable)}
					onchange={() => clear(`variables.${variable.key}`)}
				/>
			{/each}

			{#if startup.variables.length === 0 && !choosesImage}
				<p class="border-t border-border-subtle px-5 py-4 text-[13px] text-text-secondary">
					This template has no settings.
				</p>
			{:else if shown.length === 0 && query.trim()}
				<p class="border-t border-border-subtle px-5 py-4 text-[13px] text-text-secondary">
					No setting has that name or key.
				</p>
			{/if}
		</section>

		{#if reinstall}
			<section
				aria-labelledby="{uid}-reinstall-title"
				class="{panel} flex flex-wrap items-center justify-between gap-4 px-5 py-4"
			>
				<div class="flex min-w-0 flex-[1_1_260px] flex-col gap-0.5">
					<h3 id="{uid}-reinstall-title" class="text-[15px] leading-[22px] font-semibold">
						Reinstall server
					</h3>
					<p class="text-[13px] text-text-secondary">
						Runs the install script again. Files it creates may be overwritten.
					</p>
				</div>
				<Button variant="destructive" onclick={() => (reinstalling = true)}>Reinstall</Button>
			</section>
		{/if}
	{/if}
</form>

{#if startup}
	<UpgradeDialog bind:open={upgrading} {api} {startup} onUpgraded={upgraded} {onFailure} />
{/if}
{#if reinstall}
	<ReinstallDialog bind:open={reinstalling} name={reinstall.name} reinstall={reinstall.run} />
{/if}

<LeaveGuard when={dirty}>Your changes to the startup settings have not been saved.</LeaveGuard>
