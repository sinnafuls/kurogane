<!-- The resource alerts of a server: list, add, change, switch and delete. -->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { resolve } from '$app/paths';
	import { watching } from '#lib/api/accounts.js';
	import type { Alert, AlertMetric, HistoryApi } from '#lib/api/history.js';
	import type { NotificationsApi } from '#lib/api/notifications.js';
	import type { User } from '#lib/api/client.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	interface Props {
		api: HistoryApi;
		server: Server;
		user: User;
		/** The person's own targets, and for admins the panel's: whom to ask about messages. */
		own: NotificationsApi;
		panel: NotificationsApi;
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, user, own, panel, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	const names: Record<AlertMetric, string> = { cpu: 'CPU', memory: 'Memory', disk: 'Disk' };
	const describe = (alert: Alert) =>
		`${names[alert.metric]} at ${alert.percent}% or more of the limit ` +
		`for ${alert.minutes} ${alert.minutes === 1 ? 'minute' : 'minutes'}`;

	let list = $state.raw<Alert[]>();
	let failure = $state.raw<Failure>();
	/** Unknown until asked, so that nothing is claimed before. */
	let heard = $state<boolean>();

	let target = $state.raw<Alert>();
	let editing = $state(false);
	let removing = $state(false);
	let metric = $state('cpu');
	let percent = $state('');
	let minutes = $state('');
	let errors = $state<Record<string, string>>({});
	let heading = $state<HTMLElement | null>(null);
	let poller: Poller | undefined;

	const mayWrite = $derived(server.permissions.includes('alerts.write'));
	// The owner's and the panel's targets hear about a server.
	const owns = $derived(server.owner_id === user.id);

	async function load(signal?: AbortSignal) {
		const result = await api.alerts(signal);
		if (signal?.aborted) return;
		if (result.ok) {
			list = result.data;
			failure = undefined;
		} else if (!list) failure = result;
	}

	async function ask() {
		const asked = [owns ? own : undefined, user.is_admin ? panel : undefined].filter(
			(api) => api !== undefined
		);
		if (asked.length === 0) return;
		const answers = await Promise.all(asked.map((api) => api.list()));
		if (!answers.every((answer) => answer.ok)) return;
		heard = answers.some((answer) =>
			answer.data.some((one) => one.enabled && one.events.includes('resource.high'))
		);
	}

	onMount(() => {
		poller = pollWhileVisible(load, 30_000);
		void ask();
		return () => poller?.stop();
	});

	function open(alert?: Alert) {
		target = alert;
		metric = alert?.metric ?? 'cpu';
		percent = String(alert?.percent ?? 90);
		minutes = String(alert?.minutes ?? 5);
		editing = true;
	}

	function whole(text: string, most: number): number | undefined {
		const number = Number(text.trim());
		return /^\d+$/.test(text.trim()) && number >= 1 && number <= most ? number : undefined;
	}

	async function save() {
		const share = whole(percent, 100);
		const time = whole(minutes, 60);
		if (share === undefined || time === undefined) {
			errors = {
				...(share === undefined && { percent: 'A whole number from 1 to 100.' }),
				...(time === undefined && { minutes: 'A whole number from 1 to 60.' })
			};
			return undefined;
		}
		const body = { metric: metric as AlertMetric, percent: share, minutes: time };
		const result = target
			? await api.update(target.id, body)
			: await api.add({ ...body, enabled: true });
		if (result.ok) {
			toast(target ? 'Alert saved' : 'Alert added');
			poller?.now();
		}
		return result;
	}

	async function set(alert: Alert, enabled: boolean) {
		const result = await api.update(alert.id, { enabled });
		if (!result.ok && result.code !== 'unauthenticated') {
			toast.error(`Could not switch the alert. ${result.message}`);
		}
		poller?.now();
	}
</script>

{#snippet actions()}
	{#if mayWrite}
		<Button disabled={!list || list.length >= 10} onclick={() => open()}>
			<PlusIcon aria-hidden="true" />Add alert
		</Button>
	{/if}
{/snippet}

<div bind:this={heading} tabindex="-1" class="outline-none">
	<PageHeader
		title="Alerts"
		description="A notification when the server stays near one of its limits."
		{actions}
		level={2}
	/>
</div>

{#if heard === false}
	<p class="text-[13px] text-warning">
		No notification target of {owns ? 'yours' : 'the panel'} wants these alerts.
		<a
			class="underline underline-offset-2"
			href={resolve(owns ? '/(app)/account' : '/(app)/admin/notifications')}
		>
			Add one
		</a>.
	</p>
{:else if !owns && !user.is_admin}
	<p class="text-[13px] text-text-secondary">
		Messages go to the notification targets of the server’s owner and of the panel.
	</p>
{/if}

<LoadState
	what="alerts"
	{failure}
	loading={!list}
	onRetry={() => {
		failure = undefined;
		poller?.now();
	}}
>
	{#if list?.length === 0}
		<p class="text-[13px] text-text-secondary">This server has no alerts.</p>
	{:else}
		<ul aria-label="Alerts" class="rounded-lg border border-border bg-surface">
			{#each list as alert (alert.id)}
				<li
					class="flex flex-wrap items-center gap-x-4 gap-y-3 border-b border-border px-4 py-3.5 text-[13px] last:border-0"
				>
					<span class="min-w-48 flex-1">{describe(alert)}</span>
					{#if alert.active_since}
						<Pill tone="warning" label="Active" />
					{:else if alert.enabled}
						<Pill tone="neutral" label="Not active" />
					{:else}
						<Pill tone="neutral" label="Off" />
					{/if}
					{#if mayWrite}
						<span class="flex flex-wrap items-center gap-2">
							<Switch
								checked={alert.enabled}
								aria-label="On: {describe(alert)}"
								onCheckedChange={(on) => set(alert, on)}
							/>
							<Button variant="secondary" onclick={() => open(alert)}>
								Edit<span class="sr-only"> alert on {describe(alert)}</span>
							</Button>
							<Button
								variant="destructive"
								onclick={() => {
									target = alert;
									removing = true;
								}}
							>
								Delete<span class="sr-only"> alert on {describe(alert)}</span>
							</Button>
						</span>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</LoadState>

<FormDialog
	bind:open={editing}
	bind:errors
	title={target ? 'Edit alert' : 'Add alert'}
	action={target ? 'Save' : 'Add alert'}
	submit={save}
>
	<SelectField label="Metric" bind:value={metric} error={errors.metric}>
		<option value="cpu">CPU</option>
		<option value="memory">Memory</option>
		<option value="disk">Disk</option>
	</SelectField>
	<TextField
		label="Percent of the limit"
		type="number"
		mono
		bind:value={percent}
		error={errors.percent}
	/>
	<TextField
		label="Minutes"
		type="number"
		mono
		bind:value={minutes}
		error={errors.minutes}
		hint="How long it has to stay there."
	/>
</FormDialog>

<ConfirmDialog
	bind:open={removing}
	title="Delete this alert?"
	description={target ? describe(target) : ''}
	action="Delete alert"
	run={async () => {
		const result = await api.remove(target?.id ?? '');
		if (result.ok) {
			toast('Alert deleted');
			poller?.now();
		}
		return result;
	}}
	focusAfter={() => heading}
/>
