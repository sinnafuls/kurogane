<!--
	New and edit schedule, by time or on an event. What the person may not do by hand cannot be given to a schedule, so
	it is shown disabled, with the reason. The panel says when it fires.
-->
<script lang="ts">
	import ArrowDownIcon from '@lucide/svelte/icons/arrow-down';
	import ArrowUpIcon from '@lucide/svelte/icons/arrow-up';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import Trash2Icon from '@lucide/svelte/icons/trash-2';
	import { tick, untrack } from 'svelte';
	import type {
		Schedule,
		ScheduleBody,
		ScheduleTask,
		ScheduleTrigger,
		SchedulesApi,
		TaskKind
	} from '#lib/api/data.js';
	import type { ExtensionAction } from '#lib/api/extensions.js';
	import type { Permission } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { cronInWords, cronOf, timingOf, WEEKDAYS, type Timing } from './cron.js';
	import { conditionsForm, conditionsOf, TRIGGERS, type Conditions } from './events.js';
	import { missing, POWER, reason } from './tasks.js';

	interface Props {
		open: boolean;
		/** Left out for a new one. */
		schedule?: Schedule;
		api: Pick<SchedulesApi, 'create' | 'update'>;
		permissions: Permission[];
		/** What extensions offer this server's schedules. Left out while that is not known. */
		actions?: ExtensionAction[];
		onSaved: (schedule: Schedule) => void;
	}

	let { open = $bindable(false), schedule, api, permissions, actions, onSaved }: Props = $props();

	const uid = $props.id();

	interface Draft {
		key: number;
		kind: TaskKind;
		value: string;
		delay: string;
		/** Of a task that is saved. */
		id?: string;
		/** Of a saved webhook, whose address an empty value keeps. */
		hint?: string;
	}

	let name = $state('');
	let timing = $state<Timing>(timingOf('0 4 * * *'));
	let zone = $state('UTC');
	let trigger = $state<ScheduleTrigger>('time');
	let when = $state<Conditions>(conditionsForm([], 'UTC'));
	let cooldown = $state('600');
	let perHour = $state('3');
	let enabled = $state(true);
	let tasks = $state<Draft[]>([]);
	let errors = $state<Record<string, string>>({});
	let keys = 0;

	const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
	const zones = $derived([
		...new Set(['UTC', zone, when.zone, ...Intl.supportedValuesOf('timeZone')])
	]);

	const may = (kind: TaskKind, value: string) => !missing({ kind, value }, permissions);
	const mayAdd = (kind: TaskKind) => {
		if (kind === 'power') return POWER.some((action) => may(kind, action.value));
		if (kind === 'extension') return Boolean(actions?.length);
		return may(kind, '');
	};
	// The kind of extensions is there only where it has something to offer or a task uses it.
	const kinds = $derived<{ value: TaskKind; label: string }[]>([
		{ value: 'command', label: 'Run command' },
		{ value: 'power', label: 'Power' },
		{ value: 'backup', label: 'Create backup' },
		{ value: 'webhook', label: 'Send webhook' },
		...(actions?.length || tasks.some((task) => task.kind === 'extension')
			? [{ value: 'extension' as const, label: 'Extension action' }]
			: [])
	]);
	const actionLabel = (action: ExtensionAction) =>
		`${visibleText(action.title)} (${visibleText(action.extension_name)})`;
	/** The first kind of task the person may add, with a value it can have. */
	function fresh(kind?: TaskKind): Draft {
		const chosen = kind ?? kinds.find((option) => mayAdd(option.value))?.value ?? 'command';
		const value =
			chosen === 'power'
				? (POWER.find((action) => may('power', action.value))?.value ?? 'restart')
				: chosen === 'backup'
					? 'Scheduled'
					: chosen === 'extension'
						? (actions?.[0]?.value ?? '')
						: '';
		return { key: keys++, kind: chosen, value, delay: '0' };
	}

	// Opening starts afresh.
	$effect(() => {
		if (!open) return;
		untrack(() => {
			name = schedule?.name ?? '';
			timing = timingOf(schedule?.cron ?? '0 4 * * *');
			zone = schedule?.time_zone ?? browserZone ?? 'UTC';
			enabled = schedule?.enabled ?? true;
			trigger = schedule?.trigger ?? 'time';
			when = conditionsForm(schedule?.conditions ?? [], browserZone ?? 'UTC');
			cooldown = String(schedule?.cooldown_seconds ?? 600);
			perHour = String(schedule?.runs_per_hour ?? 3);
			tasks = schedule
				? schedule.tasks.map((task) => ({
						key: keys++,
						kind: task.kind,
						value: task.value,
						delay: String(task.delay_seconds),
						id: task.id,
						hint: task.address_hint
					}))
				: [fresh()];
		});
	});

	/** Why it cannot be saved at all: the schedule already does something the person may not. */
	const blocked = $derived.by(() => {
		const lacking = tasks.map((task) => missing(task, permissions)).find(Boolean);
		if (lacking) return `${reason(lacking)} Remove that task to save, or ask someone who may.`;
		return undefined;
	});

	const cron = $derived(cronOf(timing));
	const words = $derived(cron && cronInWords(cron));

	let list = $state<HTMLElement | null>(null);
	/** After a move or a removal the focus stays with the tasks. */
	async function refocus(index: number, control: string) {
		await tick();
		const item = list?.children[Math.max(0, Math.min(index, tasks.length - 1))];
		const target = item?.querySelector<HTMLButtonElement>(`[data-control="${control}"]`);
		if (target && !target.disabled) target.focus();
		else item?.querySelector<HTMLElement>('select, input')?.focus();
	}

	function move(index: number, by: number) {
		const next = [...tasks];
		[next[index], next[index + by]] = [next[index + by], next[index]];
		tasks = next;
		void refocus(index + by, by < 0 ? 'up' : 'down');
	}

	function remove(index: number) {
		tasks = tasks.filter((_, other) => other !== index);
		void refocus(index, 'remove');
	}

	/** A refusal of the panel, named as the fields here are. */
	function here(field: string) {
		return field
			.replace(/^tasks\.(\d+)\.value$/, 'task-$1')
			.replace(/^tasks\.(\d+)\.delay_seconds$/, 'delay-$1')
			.replace(/^conditions\.0\.(from|to|time_zone)$/, 'hours_$1');
	}

	const whole = (text: string, min: number, max: number) => {
		const number = Number(text.trim() || NaN);
		return Number.isInteger(number) && number >= min && number <= max ? number : undefined;
	};

	/** What says when it runs, or nothing where `wrong` now says what is missing. */
	function timed(wrong: Record<string, string>) {
		if (trigger === 'time') {
			if (!cron) {
				const field = { hour: 'minute', month: 'date', custom: 'cron' }[timing.repeat as string];
				wrong[field ?? 'time'] =
					timing.repeat === 'custom' ? 'Enter the five fields.' : 'Fill in when it runs.';
				return undefined;
			}
			const body = { cron, time_zone: zone };
			// One that ran on an event before has to lose what only events use.
			if (!schedule || schedule.trigger === 'time') return body;
			const none = { conditions: [], cooldown_seconds: null, runs_per_hour: null };
			return { ...body, ...none, trigger };
		}
		const cooldown_seconds = whole(cooldown, 60, 86400);
		const runs_per_hour = whole(perHour, 1, 20);
		if (when.hours && !when.from) wrong.hours_from = 'Enter a time.';
		if (when.hours && !when.to) wrong.hours_to = 'Enter a time.';
		if (!cooldown_seconds) wrong.cooldown_seconds = 'Whole seconds from 60 to 86400.';
		if (!runs_per_hour) wrong.runs_per_hour = 'A whole number from 1 to 20.';
		return {
			trigger,
			cron: null,
			time_zone: null,
			conditions: conditionsOf(when, trigger),
			cooldown_seconds,
			runs_per_hour
		};
	}

	async function submit() {
		const wrong: Record<string, string> = {};
		if (!name.trim()) wrong.name = 'Enter a name.';
		const fires = timed(wrong);
		const made: ScheduleTask[] = [];
		tasks.forEach((task, index) => {
			const delay = Number(task.delay.trim() || '0');
			const value = task.value.trim();
			if (task.kind === 'webhook') {
				if (!value && !task.hint) wrong[`task-${index}`] = 'Enter the address.';
				else if (value && !value.startsWith('https://')) {
					wrong[`task-${index}`] = 'Enter an https address.';
				}
			} else if (!value) wrong[`task-${index}`] = 'Fill this in.';
			if (!Number.isInteger(delay) || delay < 0 || delay > 3600) {
				wrong[`delay-${index}`] = 'Whole seconds from 0 to 3600.';
			}
			made.push({ id: task.id, kind: task.kind, value, delay_seconds: delay });
		});
		if (made.length === 0) wrong.tasks = 'Add at least one task.';
		if (Object.keys(wrong).length > 0 || !fires) {
			errors = wrong;
			return undefined;
		}
		const body: ScheduleBody = { name: name.trim(), ...fires, enabled, tasks: made };
		const result = schedule ? await api.update(schedule.id, body) : await api.create(body);
		if (result.ok) {
			onSaved(result.data);
			return result;
		}
		const fields = Object.entries(result.fields).map(([field, text]) => [here(field), text]);
		return { ...result, fields: Object.fromEntries(fields) as Record<string, string> };
	}
</script>

<FormDialog
	bind:open
	bind:errors
	title={schedule ? 'Edit schedule' : 'New schedule'}
	action={schedule ? 'Save changes' : 'Create schedule'}
	{blocked}
	{submit}
	class="sm:max-w-[600px]"
>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />

	<SelectField label="Runs" bind:value={trigger} error={errors.trigger}>
		{#each TRIGGERS as option (option.value)}
			<option value={option.value}>{option.label}</option>
		{/each}
	</SelectField>

	{#if trigger === 'time'}
		<div class="grid gap-4 sm:grid-cols-2">
			<SelectField label="Repeats" bind:value={timing.repeat}>
				<option value="hour">Every hour</option>
				<option value="day">Every day</option>
				<option value="week">Every week</option>
				<option value="month">Every month</option>
				<option value="custom">Custom (cron)</option>
			</SelectField>
			{#if timing.repeat === 'hour'}
				<TextField
					label="Minutes past the hour"
					type="number"
					bind:value={timing.minute}
					error={errors.minute}
				/>
			{:else if timing.repeat === 'custom'}
				<TextField label="Cron" mono bind:value={timing.custom} error={errors.cron} />
			{:else}
				{#if timing.repeat === 'week'}
					<SelectField label="Day of the week" bind:value={timing.weekday}>
						{#each WEEKDAYS as day, index (day)}
							<option value={String(index)}>{day}</option>
						{/each}
					</SelectField>
				{:else if timing.repeat === 'month'}
					<TextField
						label="Day of the month"
						type="number"
						bind:value={timing.date}
						error={errors.date}
					/>
				{/if}
				<TextField label="Time" type="time" bind:value={timing.time} error={errors.time} />
			{/if}
		</div>
		<p class="-mt-2 text-[13px] text-text-secondary" role="status">
			{#if words}
				{words}.
			{:else if timing.repeat === 'custom'}
				Minute, hour, day of month, month, day of week.
			{:else if timing.repeat === 'month'}
				Months without that day are skipped.
			{/if}
		</p>

		<SelectField label="Time zone" bind:value={zone} error={errors.time_zone}>
			{#each zones as option (option)}
				<option value={option}>{option}</option>
			{/each}
		</SelectField>
	{:else}
		<fieldset class="flex min-w-0 flex-col gap-3">
			<legend class="mb-2 text-[13px] font-medium">Only if</legend>
			<div class="flex items-center gap-2">
				<Checkbox id="{uid}-hours" bind:checked={when.hours} />
				<label for="{uid}-hours" class="text-sm">It is between certain hours</label>
			</div>
			{#if when.hours}
				<div class="grid gap-3 sm:grid-cols-[1fr_1fr_2fr]">
					<TextField label="From" type="time" bind:value={when.from} error={errors.hours_from} />
					<TextField label="To" type="time" bind:value={when.to} error={errors.hours_to} />
					<SelectField
						label="Time zone of the hours"
						bind:value={when.zone}
						error={errors.hours_time_zone}
					>
						{#each zones as option (option)}
							<option value={option}>{option}</option>
						{/each}
					</SelectField>
				</div>
			{/if}
			{#if trigger === 'server.crashed'}
				<div class="grid gap-3 sm:grid-cols-2">
					<SelectField label="Exit code" bind:value={when.exit}>
						<option value="">Any</option>
						<option value="nonzero">Not 0</option>
						<option value="zero">0</option>
					</SelectField>
					<SelectField label="Out of memory" bind:value={when.memory}>
						<option value="">Either way</option>
						<option value="yes">It ran out of memory</option>
						<option value="no">It did not</option>
					</SelectField>
				</div>
			{/if}
			{#if when.more.length > 0}
				<p class="text-xs text-text-secondary">
					Further conditions, set through the API, are kept as they are.
				</p>
			{/if}
		</fieldset>

		<div class="grid gap-4 sm:grid-cols-2">
			<TextField
				label="Cooldown (s)"
				type="number"
				bind:value={cooldown}
				error={errors.cooldown_seconds}
			/>
			<TextField
				label="Most runs in an hour"
				type="number"
				bind:value={perHour}
				error={errors.runs_per_hour}
			/>
		</div>
		<p class="-mt-2 text-[13px] text-text-secondary">
			After a run, events are ignored for the cooldown.
			{#if trigger === 'server.crashed'}
				If the server crashes again each time this starts it, the schedule is held after 3 times.
			{/if}
		</p>
	{/if}

	<fieldset class="flex min-w-0 flex-col gap-3">
		<legend class="mb-2 text-[13px] font-medium">Tasks</legend>
		<ol bind:this={list} class="flex flex-col gap-3">
			{#each tasks as task, index (task.key)}
				<li class="flex flex-col gap-3 rounded-lg border border-border p-3">
					<div class="flex items-center justify-between gap-2">
						<span class="text-[13px] font-medium">Task {index + 1}</span>
						<span class="flex gap-1">
							<Button
								variant="ghost"
								size="icon-sm"
								data-control="up"
								disabled={index === 0}
								aria-label="Move task {index + 1} up"
								onclick={() => move(index, -1)}
							>
								<ArrowUpIcon aria-hidden="true" />
							</Button>
							<Button
								variant="ghost"
								size="icon-sm"
								data-control="down"
								disabled={index === tasks.length - 1}
								aria-label="Move task {index + 1} down"
								onclick={() => move(index, 1)}
							>
								<ArrowDownIcon aria-hidden="true" />
							</Button>
							<Button
								variant="ghost"
								size="icon-sm"
								data-control="remove"
								aria-label="Remove task {index + 1}"
								onclick={() => remove(index)}
							>
								<Trash2Icon aria-hidden="true" />
							</Button>
						</span>
					</div>
					<div class="grid gap-3 sm:grid-cols-[10rem_1fr_6rem]">
						<SelectField
							label="Action"
							value={task.kind}
							onchange={(event) => {
								const next = fresh(event.currentTarget.value as TaskKind);
								tasks[index] = { ...next, key: task.key, delay: task.delay };
							}}
						>
							{#each kinds as option (option.value)}
								<option value={option.value} disabled={!mayAdd(option.value)}>
									{option.label}{mayAdd(option.value) || option.value === 'extension'
										? ''
										: ' (not allowed)'}
								</option>
							{/each}
						</SelectField>
						{#if task.kind === 'power'}
							<SelectField
								label="Power action"
								bind:value={task.value}
								error={errors[`task-${index}`]}
							>
								{#each POWER as action (action.value)}
									<option value={action.value} disabled={!may('power', action.value)}>
										{action.label}{may('power', action.value) ? '' : ' (not allowed)'}
									</option>
								{/each}
							</SelectField>
						{:else if task.kind === 'extension'}
							<SelectField
								label="Extension action"
								bind:value={task.value}
								error={errors[`task-${index}`]}
							>
								{#each actions ?? [] as action (action.value)}
									<option value={action.value}>{actionLabel(action)}</option>
								{/each}
								<!-- One that is gone or off stays, so that the schedule can still be edited. -->
								{#if !actions?.some((action) => action.value === task.value)}
									<option value={task.value}>
										{visibleText(task.value)}{actions ? ' (not available)' : ''}
									</option>
								{/if}
							</SelectField>
						{:else if task.kind === 'webhook'}
							<div class="flex min-w-0 flex-col gap-1">
								<TextField
									label="Address"
									type="url"
									mono
									autocomplete="off"
									bind:value={task.value}
									error={errors[`task-${index}`]}
								/>
								<p class="text-xs wrap-anywhere text-text-secondary">
									{#if task.hint}
										Leave empty to keep <UntrustedText text={task.hint} />.
									{:else}
										An https address. Messages are signed with a secret.
									{/if}
								</p>
							</div>
						{:else}
							<TextField
								label={task.kind === 'command' ? 'Command' : 'Backup name'}
								mono={task.kind === 'command'}
								maxlength={task.kind === 'backup' ? 64 : undefined}
								bind:value={task.value}
								error={errors[`task-${index}`]}
							/>
						{/if}
						<TextField
							label="Delay (s)"
							type="number"
							bind:value={task.delay}
							error={errors[`delay-${index}`]}
						/>
					</div>
				</li>
			{/each}
		</ol>
		{#if errors.tasks}
			<p class="text-[13px] text-danger" role="alert">{errors.tasks}</p>
		{/if}
		<p class="text-xs text-text-secondary">
			Delays count from when the task before it began, the first from when the schedule fires.
		</p>
		{#each kinds.map((k) => k.value).filter((k) => k !== 'extension' && !mayAdd(k)) as kind (kind)}
			<p class="text-xs text-text-secondary">
				{reason(missing({ kind, value: 'restart' }, permissions) ?? 'console.write')}
			</p>
		{/each}
		<Button
			variant="secondary"
			class="self-start"
			disabled={tasks.length >= 20 || !kinds.some((option) => mayAdd(option.value))}
			onclick={() => (tasks = [...tasks, fresh()])}
		>
			<PlusIcon aria-hidden="true" />Add task
		</Button>
	</fieldset>

	<div class="flex items-center gap-2">
		<Checkbox id="{uid}-enabled" bind:checked={enabled} />
		<label for="{uid}-enabled" class="text-sm">Turned on</label>
	</div>
</FormDialog>
