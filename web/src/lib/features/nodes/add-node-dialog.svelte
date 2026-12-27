<!--
	Adds a node in two steps: its name and address, then the enrollment token. The token is
	shown once, is kept only while the dialog is open, and is typed into the daemon's standard
	input, so it never appears in a command line. With `node` the first step is skipped and a
	new token is made for a node that is not enrolled.
-->
<script lang="ts">
	import CheckIcon from '@lucide/svelte/icons/check';
	import CircleCheckIcon from '@lucide/svelte/icons/circle-check';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import LoaderCircleIcon from '@lucide/svelte/icons/loader-circle';
	import { onDestroy, tick, untrack } from 'svelte';
	import {
		createEnrollment,
		createNode,
		getNode,
		type CreateNode,
		type Enrollment,
		type Node,
		type NodeCreated,
		type Result
	} from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props {
		open: boolean;
		/** A node that is not enrolled. The dialog then only makes it a new token. */
		node?: Pick<Node, 'id' | 'name'>;
		/** Called when the list of nodes is no longer current. */
		onChanged?: () => void;
		create?: (body: CreateNode) => Promise<Result<NodeCreated>>;
		renew?: (nodeId: string) => Promise<Result<Enrollment>>;
		watch?: (nodeId: string, signal?: AbortSignal) => Promise<Result<Node>>;
	}

	let {
		open = $bindable(false),
		node,
		onChanged,
		create = createNode,
		renew = createEnrollment,
		watch = getNode
	}: Props = $props();

	const uid = $props.id();
	const POLL_MS = 2000;
	type FieldName = 'name' | 'public_address';

	let name = $state('');
	let address = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<FieldName, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let target = $state.raw<Pick<Node, 'id' | 'name'>>();
	let enrollment = $state.raw<Enrollment>();
	let connected = $state(false);
	let now = $state(Date.now());

	let nameInput = $state<HTMLInputElement | null>(null);
	let addressInput = $state<HTMLInputElement | null>(null);
	let heading = $state<HTMLElement | null>(null);
	let retryButton = $state<HTMLElement | null>(null);

	const expiresAt = $derived(enrollment ? Date.parse(enrollment.expires_at) : 0);
	const expired = $derived(enrollment !== undefined && !connected && now >= expiresAt);
	const waiting = $derived(enrollment !== undefined && !connected && !expired);
	const command = $derived(
		enrollment ? `akagane enroll --panel ${enrollment.panel_address} --token-stdin` : ''
	);

	const timeFormat = new Intl.DateTimeFormat(undefined, {
		hour: '2-digit',
		minute: '2-digit',
		hourCycle: 'h23'
	});

	const timeLeft = $derived.by(() => {
		const seconds = Math.max(0, Math.ceil((expiresAt - now) / 1000));
		if (seconds >= 60) {
			const minutes = Math.ceil(seconds / 60);
			return minutes === 1 ? '1 minute' : `${minutes} minutes`;
		}
		return seconds === 1 ? '1 second' : `${seconds} seconds`;
	});

	// Opening starts afresh; closing forgets the token.
	$effect(() => {
		const opened = open;
		untrack(() => {
			name = '';
			address = '';
			pending = false;
			message = '';
			fields = {};
			enrollment = undefined;
			connected = false;
			target = opened ? node : undefined;
			if (opened && node) void requestToken(node.id);
		});
	});

	$effect(() => {
		if (!waiting) return;
		now = Date.now();
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	// Asks whether the node has connected, and stops while the tab is hidden.
	$effect(() => {
		if (!waiting || !target) return;
		const nodeId = target.id;
		const abort = new AbortController();
		let timer: ReturnType<typeof setTimeout> | undefined;

		async function ask() {
			timer = undefined;
			if (document.hidden) return;
			const result = await watch(nodeId, abort.signal);
			if (abort.signal.aborted) return;
			if (result.ok && result.data.state === 'online') {
				connected = true;
				onChanged?.();
				return;
			}
			timer = setTimeout(ask, POLL_MS);
		}

		function resume() {
			if (!document.hidden && timer === undefined) void ask();
		}

		timer = setTimeout(ask, POLL_MS);
		document.addEventListener('visibilitychange', resume);
		return () => {
			abort.abort();
			clearTimeout(timer);
			document.removeEventListener('visibilitychange', resume);
		};
	});

	async function fail(text: string, focus?: HTMLElement | null) {
		pending = false;
		message = text;
		attempt += 1;
		await tick();
		focus?.focus();
	}

	async function showToken(issued: Enrollment) {
		pending = false;
		message = '';
		now = Date.now();
		connected = false;
		enrollment = issued;
		await tick();
		heading?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const body = { name: name.trim(), public_address: address.trim() };
		fields = {};
		if (!body.name) fields.name = 'Give the node a name.';
		if (!body.public_address) fields.public_address = 'Enter the address players connect to.';
		if (fields.name || fields.public_address) {
			await fail('', fields.name ? nameInput : addressInput);
			return;
		}

		pending = true;
		const result = await create(body);
		if (!open) return;
		if (result.ok) {
			target = result.data.node;
			onChanged?.();
			await showToken(result.data.enrollment);
			return;
		}

		const known: Partial<Record<FieldName, string>> = {};
		if (result.fields.name) known.name = result.fields.name;
		if (result.fields.public_address) known.public_address = result.fields.public_address;
		if (result.code === 'name_taken') known.name = 'Another node already has this name.';
		fields = known;
		if (known.name) await fail('', nameInput);
		else if (known.public_address) await fail('', addressInput);
		else await fail(result.message);
	}

	async function requestToken(nodeId: string) {
		pending = true;
		message = '';
		const result = await renew(nodeId);
		if (!open || target?.id !== nodeId) return;
		if (result.ok) {
			await showToken(result.data);
			return;
		}
		const text =
			result.code === 'already_enrolled'
				? 'This node is already enrolled. Revoke it before making a new token.'
				: result.message;
		await fail(text);
		// Asking again is the likely next step. The button exists only once the failure is drawn.
		retryButton?.focus();
	}

	let copied = $state<'token' | 'command'>();
	let copiedTimer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => clearTimeout(copiedTimer));

	async function copy(what: 'token' | 'command') {
		const text = what === 'token' ? enrollment?.token : command;
		if (!text) return;
		if (!(await copyText(text, what === 'token' ? 'Token' : 'Command'))) return;
		copied = what;
		clearTimeout(copiedTimer);
		copiedTimer = setTimeout(() => (copied = undefined), 1500);
	}

	const well = 'flex items-start gap-2 rounded-md border border-border bg-well py-1.5 pr-1.5 pl-3';
	const code = 'min-w-0 flex-1 py-1 font-mono text-xs leading-5';
	const stepTitle = 'text-[13px] font-medium';
</script>

{#snippet copyButton(what: 'token' | 'command')}
	<Button
		variant="secondary"
		size="sm"
		class="w-[70px] pointer-coarse:w-[84px]"
		aria-label={what === 'token' ? 'Copy token' : 'Copy command'}
		onclick={() => copy(what)}
	>
		{#if copied === what}
			<CheckIcon aria-hidden="true" />Copied
		{:else}
			<CopyIcon aria-hidden="true" />Copy
		{/if}
	</Button>
{/snippet}

<Dialog.Root bind:open>
	<!-- A stray click must not throw away a token that cannot be shown again. -->
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] overflow-y-auto {target ? 'sm:max-w-[520px]' : ''}"
		interactOutsideBehavior={target ? 'ignore' : 'close'}
	>
		{#if !target}
			<Dialog.Header>
				<Dialog.Title>Add node</Dialog.Title>
				<Dialog.Description>
					A node is a machine that runs game servers. It needs Docker and the Akagane daemon.
				</Dialog.Description>
			</Dialog.Header>

			<form novalidate onsubmit={submit} class="flex flex-col gap-4">
				{#if message}
					{#key attempt}
						<Alert.Root variant="destructive">
							<Alert.Description class="text-text">{message}</Alert.Description>
						</Alert.Root>
					{/key}
				{/if}

				<Field.Field>
					<Field.Label for="{uid}-name">Name</Field.Label>
					<Input
						bind:ref={nameInput}
						bind:value={name}
						oninput={() => delete fields.name}
						id="{uid}-name"
						name="name"
						maxlength={64}
						autocomplete="off"
						autocapitalize="none"
						autocorrect="off"
						spellcheck={false}
						placeholder="london-01"
						class="font-mono"
						aria-required="true"
						aria-invalid={fields.name ? 'true' : undefined}
						aria-describedby={fields.name ? `${uid}-name-error` : undefined}
					/>
					{#if fields.name}
						<Field.Error id="{uid}-name-error">{fields.name}</Field.Error>
					{/if}
				</Field.Field>

				<Field.Field>
					<Field.Label for="{uid}-address">Public address</Field.Label>
					<Input
						bind:ref={addressInput}
						bind:value={address}
						oninput={() => delete fields.public_address}
						id="{uid}-address"
						name="public_address"
						maxlength={253}
						inputmode="url"
						autocomplete="off"
						autocapitalize="none"
						autocorrect="off"
						spellcheck={false}
						placeholder="node1.example.com"
						class="font-mono"
						aria-required="true"
						aria-invalid={fields.public_address ? 'true' : undefined}
						aria-describedby="{uid}-address-hint{fields.public_address
							? ` ${uid}-address-error`
							: ''}"
					/>
					<Field.Description id="{uid}-address-hint">
						The host name or IP address players connect to. It is shown in every server address.
					</Field.Description>
					{#if fields.public_address}
						<Field.Error id="{uid}-address-error">{fields.public_address}</Field.Error>
					{/if}
				</Field.Field>

				<Dialog.Footer>
					<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
					<Button type="submit" loading={pending}>Create node</Button>
				</Dialog.Footer>
			</form>
		{:else}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class="outline-none">
					Enroll {target.name}
				</Dialog.Title>
				<Dialog.Description>
					Run the enroll command on the node's machine. The token works once and cannot be shown
					again after this dialog closes.
				</Dialog.Description>
			</Dialog.Header>

			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}

			{#if enrollment}
				<ol class="flex flex-col gap-4">
					<li class="flex flex-col gap-1.5">
						<h3 id="{uid}-command-title" class={stepTitle}>1. Run this on the node</h3>
						<div class={well}>
							<!-- Each word moves to the next line whole, so an option is never split in two. -->
							<code class={code} aria-labelledby="{uid}-command-title">
								{#each command.split(' ') as word, index (index)}
									<span class="inline-block max-w-full wrap-anywhere">{word}</span>{' '}
								{/each}
							</code>
							{@render copyButton('command')}
						</div>
						<p class="text-[13px] leading-5 text-text-secondary">
							It waits for the token on standard input, so the token stays out of the command line
							and the shell history.
						</p>
					</li>
					<li class="flex flex-col gap-1.5">
						<h3 id="{uid}-token-title" class={stepTitle}>2. Paste the token and press Enter</h3>
						<div class={[well, expired && 'opacity-50']}>
							<code class="{code} break-all" aria-labelledby="{uid}-token-title">
								{enrollment.token}
							</code>
							{#if !expired}
								{@render copyButton('token')}
							{/if}
						</div>
					</li>
				</ol>

				<div
					role="status"
					class="flex min-h-11 flex-wrap items-center justify-between gap-x-4 gap-y-1 rounded-md border border-border-subtle px-3 py-2 text-[13px]"
				>
					{#if connected}
						<span class="flex items-center gap-2">
							<CircleCheckIcon class="size-4 text-running" aria-hidden="true" />
							{target.name} is connected
						</span>
					{:else if expired}
						<span class="text-text-secondary">
							The token expired at {timeFormat.format(expiresAt)} without being used.
						</span>
					{:else}
						<span class="flex items-center gap-2">
							<LoaderCircleIcon
								class="size-4 animate-spin text-text-secondary motion-reduce:animate-none"
								aria-hidden="true"
							/>
							Waiting for the node to connect
						</span>
					{/if}
					{#if waiting}
						<!-- Not announced: it changes every second. -->
						<span class="font-mono text-xs text-text-secondary" aria-live="off">
							expires {timeFormat.format(expiresAt)}, in {timeLeft}
						</span>
					{/if}
				</div>
			{:else if pending}
				<div class="flex min-h-24 items-center justify-center" role="status">
					<LoaderCircleIcon
						class="size-4 animate-spin text-text-secondary motion-reduce:animate-none"
						aria-hidden="true"
					/>
					<span class="sr-only">Making a token</span>
				</div>
			{/if}

			<Dialog.Footer>
				{#if connected}
					<Button onclick={() => (open = false)}>Done</Button>
				{:else if expired || (!enrollment && !pending)}
					<Button variant="outline" onclick={() => (open = false)}>Close</Button>
					<Button
						bind:ref={retryButton}
						loading={pending}
						onclick={() => target && requestToken(target.id)}
					>
						New token
					</Button>
				{:else}
					<Button variant="outline" onclick={() => (open = false)}>Close</Button>
				{/if}
			</Dialog.Footer>
		{/if}
	</Dialog.Content>
</Dialog.Root>
