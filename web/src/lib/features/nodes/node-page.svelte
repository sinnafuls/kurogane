<!-- One node: what it is, what can be changed about it and what can be done to it. -->
<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import UnplugIcon from '@lucide/svelte/icons/unplug';
	import WifiOffIcon from '@lucide/svelte/icons/wifi-off';
	import { onMount } from 'svelte';
	import {
		deleteNode,
		getNode,
		revokeNode,
		type Failure,
		type Node,
		type Result
	} from '#lib/api/panel.js';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import EditNodeForm from './edit-node-form.svelte';
	import EnrollmentStep from './enrollment-step.svelte';
	import NodeConfirmDialog from './node-confirm-dialog.svelte';
	import NodePill from './node-pill.svelte';
	import { lastSeen } from './node-text.js';
	import PortsDialog from './ports-dialog.svelte';
	import UpdateNodeDialog from './update-node-dialog.svelte';

	let { id }: { id: string } = $props();

	const session = getSession();
	const admin = session.user.is_admin;
	const nodesHref = resolve('/(app)/admin/nodes');
	const POLL_MS = 5000;

	/** `missing` when the panel says there is no such page for this viewer. */
	let status = $state<'loading' | 'ready' | 'error' | 'missing'>('loading');
	let node = $state.raw<Node>();
	/** When refreshing fails, the time of the last answer that is still on screen. */
	let staleSince = $state<number | null>(null);
	let sampledAt = 0;
	let poller: Poller | undefined;
	// While the node is being deleted, an answer that it is gone is not news.
	let removing = false;

	async function load(signal: AbortSignal) {
		const result = await getNode(id, signal);
		if (signal.aborted || removing) return;
		if (!result.ok) {
			if (result.code === 'unauthenticated') session.ended();
			else if (result.code === 'not_found') status = 'missing';
			else if (status === 'ready') staleSince ??= sampledAt;
			else status = 'error';
			return;
		}
		saved(result.data);
		staleSince = null;
		status = 'ready';
	}

	function saved(next: Node) {
		sampledAt = Date.now();
		node = next;
	}

	/** Asks now, after something changed. */
	const refresh = () => poller?.now();

	function retry() {
		status = 'loading';
		refresh();
	}

	// "3 s ago" has to move on between answers from the panel.
	let now = $state(Date.now());

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	onMount(() => {
		if (!admin) return;
		const own = (poller = pollWhileVisible(load, POLL_MS));
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => {
			own.stop();
			clearInterval(timer);
		};
	});

	const missing = $derived(!admin || status === 'missing');
	const name = $derived(node ? visibleText(node.name) : 'Node');
	const enrolled = $derived(node !== undefined && node.state !== 'pending');

	let dirty = $state(false);
	let guarding = $state(false);
	// The step stays once a token was asked for, to say that the node has connected.
	let asked = $state(false);
	// A revoked node starts its enrollment afresh.
	let revocations = $state(0);
	let portsOpen = $state(false);
	// The node as it was when the ports were opened: the dialog starts afresh when its node is
	// replaced, which each poll does, and would clear what is being typed.
	let portsFor = $state.raw<Node>();
	let updating = $state(false);
	let revoking = $state(false);
	let deleting = $state(false);
	let guard = $state<LeaveGuard>();

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}

	async function revoke(): Promise<Result<void>> {
		const result = await revokeNode(id);
		if (result.ok) {
			asked = false;
			revocations += 1;
			refresh();
		} else watchSession(result);
		return result;
	}

	async function remove(): Promise<Result<void>> {
		removing = true;
		const result = await deleteNode(id);
		if (result.ok) {
			// The list, whatever is left unsaved: there is no node to save it to.
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			await guard?.pass(() => goto(nodesHref));
		} else {
			removing = false;
			watchSession(result);
		}
		return result;
	}

	const clock = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' });
	const facts = 'flex justify-between gap-4 border-t border-border py-2.5';
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle(name, 'Nodes')}</title>
	{/if}
</svelte:head>

{#snippet actions()}
	<Button variant="outline" onclick={() => ((portsFor = node), (portsOpen = true))}>Ports</Button>
	{#if enrolled}
		<Button variant="outline" onclick={() => (updating = true)}>Update</Button>
		<Button variant="destructive" onclick={() => (revoking = true)}>Revoke</Button>
	{/if}
	<Button variant="destructive" onclick={() => (deleting = true)}>Delete</Button>
{/snippet}

{#snippet unknown()}
	<span class="text-text-tertiary" aria-hidden="true">–</span><span class="sr-only">Unknown</span>
{/snippet}

{#if missing}
	<NotFound />
{:else}
	<PageHeader
		title={name}
		description="Its name, addresses and limits."
		actions={node ? actions : undefined}
	/>

	{#if status === 'error'}
		<Empty.Root class="border" role="alert">
			<Empty.Header>
				<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>Could not load the node</h2></Empty.Title>
				<Empty.Description>
					The panel did not answer. Check your connection and try again.
				</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				<Button variant="secondary" onclick={retry}>Retry</Button>
			</Empty.Content>
		</Empty.Root>
	{:else if !node}
		<div class="flex flex-wrap items-start gap-6" aria-busy="true">
			<div class="flex min-w-0 flex-[2_1_520px] flex-col gap-8">
				<Skeleton class="h-16 w-full rounded-lg" />
				<Skeleton class="h-40 w-full rounded-lg" />
				<Skeleton class="h-28 w-full rounded-lg" />
			</div>
			<Skeleton class="h-72 min-w-0 flex-[1_1_300px] rounded-lg" />
			<span class="sr-only" role="status">Loading the node</span>
		</div>
	{:else}
		{#if staleSince !== null}
			<Alert.Root>
				<WifiOffIcon class="text-warning" aria-hidden="true" />
				<Alert.Description class="text-text">
					Cannot reach the panel. This is what it last sent, at {clock.format(staleSince)}.
				</Alert.Description>
			</Alert.Root>
		{/if}
		{#if node.state === 'offline'}
			<Alert.Root>
				<UnplugIcon class="text-warning" aria-hidden="true" />
				<Alert.Description class="text-text">
					This node is offline. What it says about its machine is from when it was last connected.
				</Alert.Description>
			</Alert.Root>
		{/if}

		<div class="flex flex-wrap items-start gap-6">
			<div class="flex min-w-0 flex-[2_1_520px] flex-col gap-8">
				{#if !enrolled || asked}
					{#key revocations}
						<EnrollmentStep
							{node}
							title="Enrollment"
							variant="secondary"
							bind:guarding
							onRequest={() => (asked = true)}
							onConnected={refresh}
							onFailure={watchSession}
						/>
					{/key}
				{/if}
				<EditNodeForm
					{node}
					bind:dirty
					onSaved={(next) => (saved(next), refresh())}
					onFailure={watchSession}
				/>
			</div>

			<section
				aria-labelledby="node-facts"
				class="flex min-w-0 flex-[1_1_300px] flex-col gap-4 rounded-lg border border-border bg-surface p-5"
			>
				<h2 id="node-facts" class="text-[15px] leading-[22px] font-semibold">About this node</h2>
				<dl
					class="text-[13px] [&_dd]:min-w-0 [&_dd]:text-right [&_dd]:wrap-anywhere [&_dt]:text-text-secondary"
				>
					<div class={facts}>
						<dt>State</dt>
						<dd><NodePill state={node.state} /></dd>
					</div>
					<div class={facts}>
						<dt>Version</dt>
						<dd class="font-mono">
							{#if node.system}<UntrustedText
									text={node.system.version}
								/>{:else}{@render unknown()}{/if}
						</dd>
					</div>
					<div class={facts}>
						<dt>OS</dt>
						<dd>
							{#if node.system}<UntrustedText
									text={node.system.os}
								/>{:else}{@render unknown()}{/if}
						</dd>
					</div>
					<div class={facts}>
						<dt>Processor</dt>
						<dd>
							{#if node.system}
								<UntrustedText text={node.system.arch} />, {node.system.cpu_cores}
								{node.system.cpu_cores === 1 ? 'core' : 'cores'}
							{:else}
								{@render unknown()}
							{/if}
						</dd>
					</div>
					<div class={facts}>
						<dt>Servers</dt>
						<dd class="font-mono">{node.server_count}</dd>
					</div>
					<div class={facts}>
						<dt>Last seen</dt>
						<dd>{lastSeen(node, now)}</dd>
					</div>
				</dl>
			</section>
		</div>

		<UpdateNodeDialog bind:open={updating} {node} />

		<PortsDialog bind:open={portsOpen} node={portsFor} onFailure={watchSession} />

		<NodeConfirmDialog
			bind:open={revoking}
			title="Revoke {name}?"
			action="Revoke node"
			run={revoke}
			focusAfter={() => document.querySelector('main')}
		>
			The node is disconnected at once and cannot connect again. To use it afterwards, make a new
			token and enroll it once more.
		</NodeConfirmDialog>

		<NodeConfirmDialog
			bind:open={deleting}
			title="Delete {name}?"
			action="Delete node"
			run={remove}
		>
			The node and its ports are removed from the panel. A node that still has servers cannot be
			deleted.
		</NodeConfirmDialog>
	{/if}
{/if}

<LeaveGuard
	bind:this={guard}
	when={dirty || guarding}
	title={guarding ? 'Leave this page?' : 'Leave without saving?'}
>
	{#if guarding}
		The token cannot be shown again.
	{/if}
	{#if dirty}
		Your changes to this node have not been saved.
	{/if}
</LeaveGuard>
