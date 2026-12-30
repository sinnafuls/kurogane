<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { deleteNode, revokeNode, type Failure, type Node, type Result } from '#lib/api/panel.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import AddNodeDialog from '#lib/features/nodes/add-node-dialog.svelte';
	import EditNodeDialog from '#lib/features/nodes/edit-node-dialog.svelte';
	import { LiveNodes } from '#lib/features/nodes/live-nodes.svelte.js';
	import type { NodeAction } from '#lib/features/nodes/node-actions.svelte';
	import NodeConfirmDialog from '#lib/features/nodes/node-confirm-dialog.svelte';
	import NodesView from '#lib/features/nodes/nodes-view.svelte';
	import PortsDialog from '#lib/features/nodes/ports-dialog.svelte';
	import UpdateNodeDialog from '#lib/features/nodes/update-node-dialog.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const admin = session.user.is_admin;

	const live = new LiveNodes({ onSessionEnded: session.ended });
	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	onMount(() => (admin ? live.start() : undefined));

	const missing = $derived(!admin || live.status === 'missing');

	// The node a dialog is about. It stays while the dialog closes, so its text does not blank.
	let target = $state.raw<Node>();
	let adding = $state(false);
	let editing = $state(false);
	let updating = $state(false);
	// As the list has it now, so that the dialog shows when the update has arrived.
	const current = $derived(live.nodes.find((node) => node.id === target?.id) ?? target);
	let tokenFor = $state.raw<Node>();
	let portsOpen = $state(false);
	let revoking = $state(false);
	let deleting = $state(false);

	function act(node: Node, action: NodeAction) {
		target = node;
		if (action === 'edit') editing = true;
		else if (action === 'ports') portsOpen = true;
		else if (action === 'update') updating = true;
		else if (action === 'revoke') revoking = true;
		else if (action === 'delete') deleting = true;
		else {
			tokenFor = node;
			adding = true;
		}
	}

	function addNode() {
		tokenFor = undefined;
		adding = true;
	}

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}

	async function run(request: Promise<Result<void>>, after: () => void): Promise<Result<void>> {
		const result = await request;
		if (result.ok) after();
		else watchSession(result);
		return result;
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>Nodes · Kurogane</title>
	{/if}
</svelte:head>

{#snippet addButton()}
	<Button onclick={addNode}>
		<PlusIcon aria-hidden="true" />
		Add node
	</Button>
{/snippet}

{#if missing}
	<NotFound />
{:else}
	<NodesView
		status={live.status === 'missing' ? 'error' : live.status}
		nodes={live.nodes}
		staleSince={live.staleSince}
		partial={live.partial}
		onRetry={() => live.retry()}
		onAction={act}
		actions={addButton}
	/>

	<AddNodeDialog bind:open={adding} node={tokenFor} onChanged={() => live.refresh()} />

	<EditNodeDialog
		bind:open={editing}
		node={target}
		onSaved={() => live.refresh()}
		onFailure={watchSession}
	/>

	<UpdateNodeDialog bind:open={updating} node={current} />

	<PortsDialog bind:open={portsOpen} node={target} onFailure={watchSession} />

	<NodeConfirmDialog
		bind:open={revoking}
		title="Revoke {target?.name}?"
		action="Revoke node"
		run={() => run(revokeNode(target?.id ?? ''), () => live.refresh())}
	>
		The node is disconnected at once and cannot connect again. To use it afterwards, make a new
		token and enroll it once more.
	</NodeConfirmDialog>

	<NodeConfirmDialog
		bind:open={deleting}
		title="Delete {target?.name}?"
		action="Delete node"
		run={() => run(deleteNode(target?.id ?? ''), () => live.remove(target?.id ?? ''))}
		focusAfter={() => document.querySelector('main')}
	>
		The node and its ports are removed from the panel. A node that still has servers cannot be
		deleted.
	</NodeConfirmDialog>
{/if}
