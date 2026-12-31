<!--
	Where messages go when something is wrong: the panel's targets, on its admin page, or a
	person's own, on their account. An address is never sent back, only a hint of it.
-->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type {
		Channel,
		NotificationEvent,
		NotificationsApi,
		NotificationTarget
	} from '#lib/api/notifications.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import CopyField from '#lib/features/sftp/copy-field.svelte';
	import { ago } from '#lib/time.js';

	interface Props {
		api: NotificationsApi;
		title: string;
		description: string;
		level?: 1 | 2;
		/** A person's own hear about their servers, and mail goes to their account's address. */
		own?: boolean;
		/** Whether the panel can send email. */
		email?: boolean;
	}

	let { api, title, description, level = 2, own = false, email }: Props = $props();

	const uid = $props.id();

	const channels: Record<Channel, string> = {
		discord: 'Discord',
		email: 'Email',
		webhook: 'Webhook'
	};
	const addresses: Record<Channel, { label: string; hint: string }> = {
		discord: {
			label: 'Discord webhook address',
			hint: 'From the channel’s settings in Discord, under Integrations.'
		},
		email: { label: 'Email address', hint: '' },
		webhook: {
			label: 'Webhook address',
			hint: 'An https address. Messages are signed with a secret.'
		}
	};
	const happenings: [NotificationEvent, string][] = [
		['server.crashed', 'A server crashed'],
		['backup.failed', 'A backup failed'],
		['disk.low', 'A disk is nearly full'],
		['resource.high', 'A server stays near one of its limits'],
		['maintenance', 'Maintenance begins'],
		['node.offline', 'A node went offline']
	];
	const offered = $derived(happenings.filter(([event]) => !own || event !== 'node.offline'));

	let targets = $state.raw<NotificationTarget[]>();
	let failure = $state.raw<Failure>();
	let now = $state(Date.now());
	let tests = $state<Record<string, { ok: boolean; text: string } | null>>({});
	/** The target being switched on or off. */
	let busy = $state<string>();

	let editing = $state.raw<NotificationTarget>();
	let editorOpen = $state(false);
	let name = $state('');
	let channel = $state<string>('discord');
	let address = $state('');
	let events = $state<NotificationEvent[]>([]);
	let errors = $state<Record<string, string>>({});
	/** A webhook's signing secret, which is shown this once. */
	let secret = $state('');
	let removing = $state.raw<NotificationTarget>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	const kind = $derived(channel as Channel);
	/** Mail to a person goes to their account, so there is nothing to enter. */
	const fixed = $derived(own && kind === 'email');

	let request: AbortController | undefined;

	async function load(quiet = false) {
		request?.abort();
		const mine = (request = new AbortController());
		if (!quiet) failure = undefined;
		const result = await api.list(mine.signal);
		if (mine.signal.aborted) return;
		now = Date.now();
		if (result.ok) targets = result.data;
		else if (!quiet) failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	// An address that was typed and not sent is not kept.
	$effect(() => {
		if (!editorOpen) address = '';
	});

	function edit(target?: NotificationTarget) {
		editing = target;
		name = target?.name ?? '';
		channel = target?.channel ?? 'discord';
		address = '';
		events = target ? [...target.events] : offered.map(([event]) => event);
		editorOpen = true;
	}

	function choose(event: NotificationEvent, chosen: boolean) {
		events = chosen ? [...events, event] : events.filter((other) => other !== event);
	}

	function replace(saved: NotificationTarget) {
		// The secret is for the dialog only.
		const { secret: _, ...kept } = saved;
		targets = targets?.map((other) => (other.id === kept.id ? kept : other));
	}

	async function save() {
		const wrong: Record<string, string> = {};
		if (!name.trim()) wrong.name = 'Fill this in.';
		if (!editing && !fixed && !address.trim()) wrong.address = 'Fill this in.';
		if (events.length === 0) wrong.events = 'Choose at least one.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}

		const before = editing;
		const typed = fixed ? '' : address.trim();
		const result: Result<NotificationTarget> = before
			? await api.update(before.id, {
					name: name.trim(),
					events,
					...(typed ? { address: typed } : {})
				})
			: await api.create({
					name: name.trim(),
					channel: kind,
					address: fixed ? null : typed,
					events,
					enabled: true
				});
		address = '';

		if (result.ok) {
			secret = result.data.secret ?? '';
			if (before) replace(result.data);
			else {
				const { secret: _, ...kept } = result.data;
				targets = [...(targets ?? []), kept];
			}
			delete tests[result.data.id];
			toast('Notification saved');
		}
		return result;
	}

	async function toggle(target: NotificationTarget, enabled: boolean) {
		busy = target.id;
		const result = await api.update(target.id, { enabled });
		busy = undefined;
		if (result.ok) {
			secret = result.data.secret ?? '';
			replace(result.data);
		} else if (result.code !== 'unauthenticated') {
			toast.error(`Could not change ${visibleText(target.name)}. ${result.message}`);
		}
	}

	async function test(target: NotificationTarget) {
		tests[target.id] = null;
		const result = await api.test(target.id);
		tests[target.id] = !result.ok
			? { ok: false, text: result.message }
			: result.data.ok
				? { ok: true, text: 'The test message was sent.' }
				: { ok: false, text: result.data.problem ?? 'It did not work.' };
		// A test can turn off a webhook that is gone.
		await load(true);
	}

	const heard = (target: NotificationTarget) =>
		happenings
			.filter(([event]) => target.events.includes(event))
			.map(([, words]) => words)
			.join(', ');
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
		<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
			<svelte:element
				this={`h${level}`}
				bind:this={heading}
				id="{uid}-title"
				tabindex="-1"
				class={level === 1
					? 'text-2xl font-semibold tracking-tight outline-none'
					: 'text-[15px] leading-[22px] font-semibold outline-none'}
			>
				{title}
			</svelte:element>
			<p class="text-[13px] text-text-secondary">{description}</p>
		</div>
		<Button disabled={!targets} onclick={() => edit()}>
			<PlusIcon aria-hidden="true" />Add notification
		</Button>
	</div>

	<div class={failure || !targets ? 'border-t border-border p-4' : ''}>
		<LoadState what="notifications" {failure} loading={!targets} onRetry={() => load()}>
			{#if targets?.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No notifications yet.
				</p>
			{:else}
				<ul aria-label={title}>
					{#each targets ?? [] as target (target.id)}
						{const shown = $derived(visibleText(target.name))}
						{const tested = $derived(tests[target.id])}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
								<span class="text-sm font-medium wrap-anywhere">
									<UntrustedText text={target.name} />
								</span>
								<span class="break-all text-text-secondary">
									{channels[target.channel]} · <UntrustedText text={target.address_hint} />
								</span>
								<span class="text-text-secondary">
									{heard(target)}. {target.last_sent_at
										? `Last sent ${ago(Date.parse(target.last_sent_at), now)}.`
										: 'Nothing sent yet.'}
								</span>
								{#if target.problem}
									<span class="wrap-anywhere text-danger">
										<UntrustedText text={target.problem} />
									</span>
								{/if}
								<span role="status" class={tested?.ok ? 'text-running' : 'text-danger'}>
									{#if tested}
										<span class="wrap-anywhere"><UntrustedText text={tested.text} /></span>
									{:else if tested === null}
										<span class="text-text-secondary">Testing…</span>
									{/if}
								</span>
							</div>
							<div class="flex flex-wrap items-center gap-2">
								<Switch
									checked={target.enabled}
									disabled={busy === target.id}
									aria-label="{shown} turned on"
									onCheckedChange={(checked) => toggle(target, checked)}
								/>
								<Button variant="secondary" disabled={tested === null} onclick={() => test(target)}>
									Test<span class="sr-only"> {shown}</span>
								</Button>
								<Button variant="secondary" onclick={() => edit(target)}>
									Edit<span class="sr-only"> {shown}</span>
								</Button>
								<Button
									variant="destructive"
									onclick={() => {
										removing = target;
										confirming = true;
									}}
								>
									Delete<span class="sr-only"> {shown}</span>
								</Button>
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		</LoadState>
	</div>
</section>

<FormDialog
	bind:open={editorOpen}
	bind:errors
	title={editing ? 'Edit notification' : 'Add notification'}
	action={editing ? 'Save changes' : 'Add notification'}
	submit={save}
	class="sm:max-w-[560px]"
>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />
	{#if !editing}
		<SelectField
			label="Send by"
			bind:value={channel}
			error={errors.channel}
			hint={email === false ? 'Email is not set up on this panel.' : undefined}
		>
			<option value="discord">Discord</option>
			{#if email}
				<option value="email">Email</option>
			{/if}
			<option value="webhook">Webhook</option>
		</SelectField>
	{/if}
	{#if fixed}
		<p class="text-[13px] text-text-secondary">
			Mail goes to your account’s email address, which has to be confirmed.
		</p>
	{:else}
		<TextField
			label={editing ? `New address (optional)` : addresses[kind].label}
			type={kind === 'email' ? 'text' : 'password'}
			bind:value={address}
			error={errors.address}
			hint={editing ? 'Leave this empty to keep the one that is set.' : addresses[kind].hint}
		/>
	{/if}
	<fieldset
		class="flex flex-col gap-2"
		aria-describedby={errors.events ? `${uid}-events-error` : undefined}
	>
		<legend class="mb-2 text-sm font-medium">Tell me when</legend>
		{#each offered as [event, words] (event)}
			<div class="flex items-center gap-2">
				<Checkbox
					id="{uid}-{event}"
					checked={events.includes(event)}
					aria-invalid={errors.events ? 'true' : undefined}
					onCheckedChange={(checked) => choose(event, checked)}
				/>
				<label for="{uid}-{event}" class="text-sm">{words}</label>
			</div>
		{/each}
		{#if errors.events}
			<p id="{uid}-events-error" class="text-[13px] text-danger">{errors.events}</p>
		{/if}
	</fieldset>
</FormDialog>

<Dialog.Root bind:open={() => secret !== '', (open) => !open && (secret = '')}>
	<Dialog.Content class="sm:max-w-[560px]">
		<Dialog.Header>
			<Dialog.Title class="pr-8">Signing secret</Dialog.Title>
			<Dialog.Description>
				Copy it now: it is not shown again. Your receiver uses it to check that a message is from
				this panel.
			</Dialog.Description>
		</Dialog.Header>
		<CopyField label="Secret" value={secret} />
		<Dialog.Footer>
			<Button onclick={() => (secret = '')}>Done</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>

<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="Nothing more is sent to it, also not what is still waiting."
	action="Delete notification"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		targets = targets?.filter((other) => other.id !== removing?.id);
		toast('Notification deleted');
	}}
	focusAfter={() => heading}
/>
