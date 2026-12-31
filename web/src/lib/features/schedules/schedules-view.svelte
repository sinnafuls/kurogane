<!--
	The schedules page of design 13: a card for each, with when it runs, its tasks and its latest
	runs. It asks the panel through `api`.
-->
<script lang="ts">
	import ClockIcon from '@lucide/svelte/icons/clock';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type { Schedule, ScheduleRun, SchedulesApi, ScheduleTask } from '#lib/api/data.js';
	import type { ExtensionAction } from '#lib/api/extensions.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import CopyField from '#lib/features/sftp/copy-field.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill, { type Tone } from '#lib/components/app/pill.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import { cronInWords, inZone } from './cron.js';
	import { conditionInWords, triggerLabel } from './events.js';
	import ScheduleDialog from './schedule-dialog.svelte';
	import { missing, POWER, reason } from './tasks.js';

	interface Props {
		api: SchedulesApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
		/** What extensions offer this server's schedules. Left out while that is not known. */
		actions?: ExtensionAction[];
	}

	let { api: calls, server, onFailure, actions: offered }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let schedules = $state.raw<Schedule[]>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	let now = $state(Date.now());
	/** The runs of the cards that show them. Null while they are asked for. */
	let runs = $state.raw<Record<string, ScheduleRun[] | Failure | null>>({});
	let busy = $state<string>();

	let editing = $state.raw<Schedule>();
	let editorOpen = $state(false);
	let deleting = $state.raw<Schedule>();
	let confirming = $state(false);
	let newButton = $state<HTMLElement | null>(null);
	/** The signing secrets of webhooks whose address was just set, which are shown this once. */
	let secrets = $state.raw<{ task: number; value: string }[]>([]);

	let poller: Poller | undefined;

	const mayWrite = $derived(server.permissions.includes('schedules.write'));
	const offline = $derived(server.status.state === 'unknown');

	async function loadRuns(id: string, signal?: AbortSignal) {
		const result = await api.runs(id, signal);
		if (signal?.aborted || !(id in runs)) return;
		runs = { ...runs, [id]: result.ok ? result.data : result };
	}

	async function load(signal?: AbortSignal) {
		const result = await api.list(signal);
		if (signal?.aborted) return;
		now = Date.now();
		if (result.ok) {
			schedules = result.data;
			failure = undefined;
			stale = '';
			await Promise.all(Object.keys(runs).map((id) => loadRuns(id, signal)));
		} else if (schedules) stale = result.message;
		else failure = result;
	}

	onMount(() => {
		poller = pollWhileVisible(load, () =>
			schedules?.some((schedule) => schedule.last_run?.status === 'running') ? 2000 : 15_000
		);
		return () => poller?.stop();
	});

	function showRuns(id: string) {
		if (id in runs) {
			const { [id]: _, ...rest } = runs;
			runs = rest;
		} else {
			runs = { ...runs, [id]: null };
			void loadRuns(id);
		}
	}

	/** Why the person may not turn it on or run it. */
	const lacking = (schedule: Schedule) => {
		const permission = schedule.tasks
			.map((task) => missing(task, server.permissions))
			.find(Boolean);
		return permission && reason(permission);
	};

	const replace = (next: Schedule) =>
		(schedules = schedules?.map((other) => (other.id === next.id ? next : other)));

	async function toggle(schedule: Schedule, enabled: boolean) {
		busy = schedule.id;
		const result = await api.update(schedule.id, { enabled });
		busy = undefined;
		if (result.ok) replace(result.data);
		else {
			toast.error(
				`Could not ${enabled ? 'turn on' : 'pause'} ${visibleText(schedule.name)}. ${result.message}`
			);
		}
		poller?.now();
	}

	async function run(schedule: Schedule) {
		busy = schedule.id;
		const result = await api.run(schedule.id);
		busy = undefined;
		if (result.ok) toast(`${visibleText(schedule.name)} is running`);
		else if (result.code === 'conflict')
			toast.error(`${visibleText(schedule.name)} is running already.`);
		else toast.error(`Could not run ${visibleText(schedule.name)}. ${result.message}`);
		poller?.now();
	}

	function edit(schedule?: Schedule) {
		editing = schedule;
		editorOpen = true;
	}

	function saved(answer: Schedule) {
		secrets = answer.tasks.flatMap((task, index) =>
			task.secret ? [{ task: index + 1, value: task.secret }] : []
		);
		// The secrets are for their dialog only.
		const tasks = answer.tasks.map(({ secret: _, ...task }) => task);
		const schedule = { ...answer, tasks };
		if (schedules?.some((other) => other.id === schedule.id)) replace(schedule);
		else schedules = [...(schedules ?? []), schedule];
		toast(editing ? 'Schedule saved' : 'Schedule created');
		poller?.now();
	}

	const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
	const zones = $derived([...new Set(schedules?.flatMap((schedule) => schedule.time_zone ?? []))]);
	const description = $derived(
		zones.length === 1
			? `Times are in ${zones[0]}.`
			: 'Work the server does at set times, or when something happens.'
	);

	const statuses: Record<ScheduleRun['status'], { tone: Tone; label: string }> = {
		running: { tone: 'warning', label: 'Running' },
		succeeded: { tone: 'running', label: 'Succeeded' },
		failed: { tone: 'danger', label: 'Failed' },
		missed: { tone: 'neutral', label: 'Missed' }
	};
	const why = (run: ScheduleRun) =>
		run.error ??
		(run.status === 'missed' ? 'The panel was off, or the schedule was still running.' : undefined);
	const ran = (run: ScheduleRun, zone: string | null) =>
		inZone(Date.parse(run.scheduled_for ?? run.created_at), now, zone ?? browserZone) +
		(run.scheduled_for ? '' : ', by hand');

	const powerLabel = (task: ScheduleTask) =>
		POWER.find((action) => action.value === task.value)?.label ?? task.value;
	const actionOf = (task: ScheduleTask) => offered?.find((action) => action.value === task.value);
	const next = (schedule: Schedule) =>
		!schedule.enabled
			? 'Paused'
			: schedule.next_at
				? inZone(Date.parse(schedule.next_at), now, schedule.time_zone ?? browserZone)
				: 'Not set';
</script>

{#snippet actions()}
	{#if mayWrite}
		<Button bind:ref={newButton} disabled={!schedules} onclick={() => edit()}>
			<PlusIcon aria-hidden="true" />New schedule
		</Button>
	{/if}
{/snippet}

<PageHeader title="Schedules" {description} {actions} level={2} />

{#if offline}
	<Alert.Root>
		<Alert.Title>The node is offline</Alert.Title>
		<Alert.Description>Runs that need it fail until it is back.</Alert.Description>
	</Alert.Root>
{/if}
{#if stale}
	<p class="text-[13px] text-warning" role="status">Could not refresh. {stale}</p>
{/if}

<LoadState
	what="schedules"
	{failure}
	loading={!schedules}
	onRetry={() => {
		failure = undefined;
		poller?.now();
	}}
>
	{#if schedules?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><ClockIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No schedules</h3></Empty.Title>
				<Empty.Description>
					A schedule runs commands, restarts the server, makes backups or sends webhooks, at set
					times or when something happens.
				</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul class="grid items-start gap-4 lg:grid-cols-2">
			{#each schedules ?? [] as schedule (schedule.id)}
				{const byTime = $derived(schedule.trigger === 'time')}
				{const words = $derived(cronInWords(schedule.cron ?? ''))}
				{const blocked = $derived(lacking(schedule))}
				{const history = $derived(runs[schedule.id])}
				{const shownName = $derived(visibleText(schedule.name))}
				<li
					class="flex min-w-0 flex-col gap-4 rounded-lg border border-border bg-surface p-4 sm:p-5"
				>
					<div class="flex items-start justify-between gap-3">
						<div class="flex min-w-0 flex-col gap-0.5">
							<h3 class="text-[15px] leading-[22px] font-semibold wrap-anywhere">
								<UntrustedText text={schedule.name} />
							</h3>
							<p class="text-[13px] wrap-anywhere text-text-secondary">
								{#if !byTime}{triggerLabel(schedule.trigger)}
								{:else if words}{words}{:else}<span class="font-mono">{schedule.cron}</span>{/if}
								{#if byTime && zones.length > 1}<span>({schedule.time_zone})</span>{/if}
							</p>
						</div>
						<Switch
							checked={schedule.enabled}
							disabled={!mayWrite || busy === schedule.id || (!schedule.enabled && !!blocked)}
							aria-label="{shownName} turned on"
							onCheckedChange={(checked) => toggle(schedule, checked)}
						/>
					</div>

					<dl class="flex flex-wrap gap-x-6 gap-y-1 text-[13px]">
						{#if byTime}
							{#if words}
								<div class="flex gap-2">
									<dt class="text-text-secondary">Cron</dt>
									<dd class="font-mono wrap-anywhere">{schedule.cron}</dd>
								</div>
							{/if}
							<div class="flex gap-2">
								<dt class="text-text-secondary">Next</dt>
								<dd>{next(schedule)}</dd>
							</div>
						{:else}
							{#if schedule.conditions.length > 0}
								<div class="flex w-full gap-2">
									<dt class="shrink-0 text-text-secondary">Only if</dt>
									<dd class="min-w-0 wrap-anywhere">
										{schedule.conditions.map(conditionInWords).join('; ')}
									</dd>
								</div>
							{/if}
							<div class="flex gap-2">
								<dt class="text-text-secondary">Cooldown</dt>
								<dd>{schedule.cooldown_seconds} s</dd>
							</div>
							<div class="flex gap-2">
								<dt class="text-text-secondary">At most</dt>
								<dd>{schedule.runs_per_hour} an hour</dd>
							</div>
							{#if !schedule.enabled}
								<div class="flex gap-2">
									<dt class="text-text-secondary">State</dt>
									<dd>Paused</dd>
								</div>
							{/if}
						{/if}
					</dl>

					{#if schedule.held}
						<div class="flex flex-wrap items-center gap-2 text-[13px]">
							<Pill tone="warning" label="Held" />
							<span class="w-full text-text-secondary">
								The server crashed again each of the last 3 times this schedule started it, so it
								runs nothing for now. It goes on once the server has been running for 10 minutes, or
								when someone saves or runs it.
							</span>
						</div>
					{/if}

					<ol class="border-t border-border">
						{#each schedule.tasks as task, index (index)}
							<li class="flex gap-3 border-b border-border-subtle py-3 text-[13px] last:border-0">
								<span class="w-5 shrink-0 font-mono text-text-tertiary">{index + 1}</span>
								<span class="min-w-0 flex-1 wrap-anywhere">
									{#if task.kind === 'command'}
										Run command <span class="font-mono"><UntrustedText text={task.value} /></span>
									{:else if task.kind === 'backup'}
										Create backup <UntrustedText text={task.value} />
									{:else if task.kind === 'extension'}
										{const action = $derived(actionOf(task))}
										{#if action}
											<UntrustedText text={action.title} />
											<span class="text-text-secondary">
												(<UntrustedText text={action.extension_name} />)
											</span>
										{:else}
											Extension action <span class="font-mono">
												<UntrustedText text={task.value} />
											</span>
											{#if offered}
												<span class="text-warning">Its extension is off or removed.</span>
											{/if}
										{/if}
									{:else if task.kind === 'webhook'}
										Send webhook to <span class="font-mono">
											<UntrustedText text={task.address_hint ?? ''} />
										</span>
									{:else}
										{powerLabel(task)}
									{/if}
								</span>
								<span class="shrink-0 font-mono text-text-secondary">
									{index > 0 || task.delay_seconds > 0 ? '+' : ''}{task.delay_seconds} s
								</span>
							</li>
						{/each}
					</ol>

					{#if schedule.last_run}
						<div class="flex flex-wrap items-center gap-2 text-[13px]">
							<span class="text-text-secondary">Last run</span>
							<Pill
								tone={statuses[schedule.last_run.status].tone}
								label={statuses[schedule.last_run.status].label}
							/>
							<span>{ran(schedule.last_run, schedule.time_zone)}</span>
							{#if why(schedule.last_run)}
								<span class="w-full wrap-anywhere text-text-secondary">
									<UntrustedText text={why(schedule.last_run) ?? ''} />
								</span>
							{/if}
						</div>
					{/if}

					<div class="flex flex-wrap gap-2">
						{#if mayWrite}
							<Button variant="secondary" onclick={() => edit(schedule)}>
								Edit<span class="sr-only"> {shownName}</span>
							</Button>
							<Button
								aria-label="Run now, {shownName}"
								variant="secondary"
								disabled={!!blocked ||
									busy === schedule.id ||
									schedule.last_run?.status === 'running'}
								onclick={() => run(schedule)}
							>
								Run now
							</Button>
						{/if}
						<Button
							variant="ghost"
							aria-expanded={schedule.id in runs}
							onclick={() => showRuns(schedule.id)}
						>
							Latest runs<span class="sr-only"> of {shownName}</span>
						</Button>
						{#if mayWrite}
							<Button
								variant="destructive"
								onclick={() => {
									deleting = schedule;
									confirming = true;
								}}
							>
								Delete<span class="sr-only"> {shownName}</span>
							</Button>
						{/if}
					</div>
					{#if mayWrite && blocked}
						<p class="text-xs text-text-secondary">{blocked}</p>
					{/if}

					{#if schedule.id in runs}
						<div class="border-t border-border pt-3 text-[13px]">
							{#if !history}
								<p role="status" class="text-text-secondary">Loading the runs</p>
							{:else if !Array.isArray(history)}
								<p role="alert" class="text-danger">{history.message}</p>
							{:else if history.length === 0}
								<p class="text-text-secondary">It has not run yet.</p>
							{:else}
								<ul class="flex flex-col gap-2" aria-label="Latest runs of {shownName}">
									{#each history as item (item.id)}
										<li class="flex flex-wrap items-center gap-2">
											<Pill tone={statuses[item.status].tone} label={statuses[item.status].label} />
											<span>{ran(item, schedule.time_zone)}</span>
											{#if why(item)}
												<span class="w-full wrap-anywhere text-text-secondary">
													<UntrustedText text={why(item) ?? ''} />
												</span>
											{/if}
										</li>
									{/each}
								</ul>
							{/if}
						</div>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</LoadState>

<ScheduleDialog
	bind:open={editorOpen}
	schedule={editing}
	{api}
	permissions={server.permissions}
	actions={offered}
	onSaved={saved}
/>
<Dialog.Root bind:open={() => secrets.length > 0, (open) => !open && (secrets = [])}>
	<Dialog.Content class="sm:max-w-[560px]">
		<Dialog.Header>
			<Dialog.Title class="pr-8">Signing secret</Dialog.Title>
			<Dialog.Description>
				Copy it now: it is not shown again. Your receiver uses it to check that a message is from
				this panel.
			</Dialog.Description>
		</Dialog.Header>
		{#each secrets as secret (secret.task)}
			<CopyField label="Secret of task {secret.task}" value={secret.value} />
		{/each}
		<Dialog.Footer>
			<Button onclick={() => (secrets = [])}>Done</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(deleting?.name ?? '')}?"
	description="It stops running and its list of runs goes with it."
	action="Delete schedule"
	run={async () => {
		const result = await api.remove(deleting?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		schedules = schedules?.filter((other) => other.id !== deleting?.id);
		toast('Schedule deleted');
	}}
	focusAfter={() => newButton}
/>
