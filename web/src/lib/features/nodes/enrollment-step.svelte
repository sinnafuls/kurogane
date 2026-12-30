<!--
	The enrollment of one node: the command, the token and whether the node has connected yet.
	The token is shown once, is kept only in this component's memory, and is typed into the
	daemon's standard input, so it never appears in a command line.
-->
<script lang="ts">
	import CheckIcon from '@lucide/svelte/icons/check';
	import CircleCheckIcon from '@lucide/svelte/icons/circle-check';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import LoaderCircleIcon from '@lucide/svelte/icons/loader-circle';
	import { onDestroy, onMount, tick, untrack, type Snippet } from 'svelte';
	import {
		createEnrollment,
		getNode,
		type Enrollment,
		type Failure,
		type Node,
		type Result
	} from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button, type ButtonVariant } from '#lib/components/ui/button/index.js';

	interface Props {
		node: Pick<Node, 'id' | 'name'>;
		title: string;
		/** A token that was made with the node, shown at once. */
		initial?: Enrollment;
		/** Makes a token at once. Left out, the person asks for one: it replaces any earlier one. */
		auto?: boolean;
		/** How the button that makes a token looks. */
		variant?: ButtonVariant;
		/** True while a token that can still be used is on screen: leaving would lose it. */
		guarding?: boolean;
		/** Called when a token is asked for. */
		onRequest?: () => void;
		onConnected?: () => void;
		onFailure?: (failure: Failure) => void;
		renew?: (nodeId: string) => Promise<Result<Enrollment>>;
		watch?: (nodeId: string, signal?: AbortSignal) => Promise<Result<Node>>;
		/** Buttons under the step. */
		actions?: Snippet<[connected: boolean]>;
	}

	let {
		node,
		title,
		initial,
		auto = false,
		variant = 'default',
		guarding = $bindable(false),
		onRequest,
		onConnected,
		onFailure,
		renew = createEnrollment,
		watch = getNode,
		actions
	}: Props = $props();

	const uid = $props.id();
	// By itself, so that a newer copy of the same node does not start the asking over.
	const nodeId = $derived(node.id);
	const POLL_MS = 2000;

	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let enrollment = $state.raw(untrack(() => initial));
	let connected = $state(false);
	let now = $state(Date.now());

	let heading = $state<HTMLElement | null>(null);
	let retryButton = $state<HTMLElement | null>(null);
	// An answer that arrives after the step has gone is dropped.
	let gone = false;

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

	$effect(() => {
		guarding = waiting;
		return () => (guarding = false);
	});

	onMount(() => {
		if (initial) heading?.focus();
		else if (auto) void requestToken();
	});

	$effect(() => {
		if (!waiting) return;
		now = Date.now();
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	// Asks whether the node has connected, and stops while the tab is hidden.
	$effect(() => {
		if (!waiting) return;
		const abort = new AbortController();
		let timer: ReturnType<typeof setTimeout> | undefined;

		async function ask() {
			timer = undefined;
			if (document.hidden) return;
			const result = await watch(nodeId, abort.signal);
			if (abort.signal.aborted) return;
			if (result.ok && result.data.state === 'online') {
				connected = true;
				onConnected?.();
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

	async function requestToken() {
		onRequest?.();
		pending = true;
		message = '';
		const result = await renew(nodeId);
		if (gone) return;
		pending = false;
		if (result.ok) {
			now = Date.now();
			connected = false;
			enrollment = result.data;
			await tick();
			heading?.focus();
			return;
		}
		onFailure?.(result);
		message =
			result.code === 'already_enrolled'
				? 'This node is already enrolled. Revoke it before making a new token.'
				: result.message;
		attempt += 1;
		// Asking again is the likely next step. The button exists only once the failure is drawn.
		await tick();
		retryButton?.focus();
	}

	let copied = $state<'token' | 'command'>();
	let copiedTimer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => {
		gone = true;
		clearTimeout(copiedTimer);
	});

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

<section aria-labelledby="{uid}-title" class="flex min-w-0 flex-col gap-4">
	<div class="flex flex-col gap-1">
		<h2
			id="{uid}-title"
			bind:this={heading}
			tabindex="-1"
			class="text-[15px] leading-[22px] font-semibold wrap-anywhere outline-none"
		>
			{title}
		</h2>
		<p class="text-[13px] leading-5 text-text-secondary">
			{#if enrollment}
				Run the enroll command on the node's machine. The token works once and cannot be shown again
				after you leave this page.
			{:else}
				Make a token, then run the enroll command on the node's machine. A new token replaces any
				earlier one.
			{/if}
		</p>
	</div>

	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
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
					It waits for the token on standard input, so the token stays out of the command line and
					the shell history.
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
					{visibleText(node.name)} is connected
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
	{/if}

	<div class="flex flex-wrap justify-end gap-2">
		{@render actions?.(connected)}
		{#if expired || (!enrollment && !connected)}
			<Button bind:ref={retryButton} {variant} loading={pending} onclick={requestToken}>
				New token
			</Button>
		{/if}
	</div>
</section>
