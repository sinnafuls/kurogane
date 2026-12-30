<!--
	What can be done with the selected servers at once. The panel checks each as if it had been
	asked for alone, and says which it refused.
-->
<script lang="ts">
	import type { BulkRequest, BulkResult, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import type { ServerSummary } from './types.js';

	type Action = BulkRequest['action'];

	interface Props {
		/** The selected servers. */
		chosen: ServerSummary[];
		/** How many the list shows, to select them all. */
		shown: number;
		run: (body: BulkRequest) => Promise<Result<BulkResult[]>>;
		onSelectAll: () => void;
		onClear: () => void;
	}

	let { chosen, shown, run, onSelectAll, onClear }: Props = $props();

	const MOST = 100;
	const words: Record<Action, { button: string; done: string }> = {
		start: { button: 'Start', done: 'Started' },
		stop: { button: 'Stop', done: 'Stopped' },
		restart: { button: 'Restart', done: 'Restarted' },
		kill: { button: 'Kill', done: 'Killed' },
		command: { button: 'Command', done: 'Sent the command to' }
	};
	const warnings = {
		stop: 'Players on them are disconnected.',
		restart: 'Players on them are disconnected while they restart.',
		kill: 'They stop at once, without saving. Anything not yet written to disk is lost.'
	};

	/** Offered when at least one of the selected allows it. */
	const actions = $derived(
		(['start', 'stop', 'restart', 'kill', 'command'] as const).filter((action) =>
			chosen.some((server) =>
				action === 'command' ? server.mayCommand : (server.allowed?.includes(action) ?? true)
			)
		)
	);

	let asking = $state(false);
	let asked = $state<'stop' | 'restart' | 'kill'>('stop');
	let commanding = $state(false);
	let command = $state('');
	let errors = $state<Record<string, string>>({});
	let pending = $state<Action>();
	let problem = $state('');
	let outcome = $state.raw<{
		action: Action;
		done: number;
		failed: { id: string; name: string; why: string }[];
	}>();

	const count = (number: number) => `${number} ${number === 1 ? 'server' : 'servers'}`;

	async function send(action: Action, line?: string) {
		// The names are kept: the list may have changed by the time of the answer.
		const targets = chosen.map((server) => ({ id: server.id, name: server.name }));
		problem = '';
		outcome = undefined;
		pending = action;
		const result = await run({
			server_ids: targets.map((server) => server.id),
			action,
			command: line
		});
		pending = undefined;
		if (result.ok) {
			const names = new Map(targets.map((server) => [server.id, server.name]));
			const failed = result.data
				.filter((one) => !one.ok)
				.map((one) => ({
					id: one.server_id,
					name: names.get(one.server_id) ?? one.server_id,
					why: one.problem?.detail || 'The panel refused it.'
				}));
			outcome = { action, done: result.data.length - failed.length, failed };
		}
		return result;
	}

	function press(action: Action) {
		if (action === 'start') {
			void send(action).then((result) => {
				if (!result.ok) problem = result.message;
			});
		} else if (action === 'command') {
			command = '';
			commanding = true;
		} else {
			asked = action;
			asking = true;
		}
	}

	async function sendCommand() {
		// eslint-disable-next-line no-control-regex
		if (!command || command.length > 1024 || /[\u0000-\u001f\u007f-\u009f]/.test(command)) {
			errors = { command: 'One line of at most 1024 characters.' };
			return undefined;
		}
		return send('command', command);
	}
</script>

<div
	role="group"
	aria-label="Selected servers"
	class="sticky top-0 z-20 flex flex-wrap items-center gap-2 border-border bg-selected py-2 pr-2 pl-4 max-md:-mx-4 max-md:border-y md:rounded-lg md:border"
>
	<span class="mr-auto text-[13px]" role="status">{chosen.length} selected</span>
	{#if chosen.length > MOST}
		<span class="text-[13px] text-warning">At most {MOST} at once.</span>
	{:else}
		{#each actions as action (action)}
			<Button
				variant={action === 'kill' ? 'destructive' : 'secondary'}
				loading={pending === action}
				disabled={pending !== undefined && pending !== action}
				onclick={() => press(action)}
			>
				{words[action].button}
			</Button>
		{/each}
	{/if}
	<Button variant="ghost" disabled={chosen.length >= shown} onclick={onSelectAll}>
		Select all
	</Button>
	<Button variant="ghost" disabled={chosen.length === 0} onclick={onClear}>Clear</Button>
</div>

{#if problem}
	<Alert.Root variant="destructive">
		<Alert.Description class="text-text">{problem}</Alert.Description>
	</Alert.Root>
{/if}
{#if outcome}
	<Alert.Root variant={outcome.failed.length ? 'destructive' : 'default'}>
		<Alert.Title>
			{words[outcome.action].done}
			{count(outcome.done)}{outcome.failed.length ? `, ${outcome.failed.length} failed` : ''}.
		</Alert.Title>
		{#if outcome.failed.length}
			<Alert.Description class="text-text">
				<ul aria-label="Failed servers">
					{#each outcome.failed as server (server.id)}
						<li class="wrap-anywhere">
							<span class="font-medium"><UntrustedText text={server.name} /></span>:
							<UntrustedText text={server.why} />
						</li>
					{/each}
				</ul>
			</Alert.Description>
		{/if}
	</Alert.Root>
{/if}

<ConfirmDialog
	bind:open={asking}
	title="{words[asked].button} {count(chosen.length)}?"
	action="{words[asked].button} {count(chosen.length)}"
	run={() => send(asked)}
>
	{warnings[asked]}
	<span class="mt-2 block max-h-40 overflow-y-auto font-medium wrap-anywhere text-text">
		{new Intl.ListFormat('en').format(chosen.map((server) => visibleText(server.name)))}
	</span>
</ConfirmDialog>

<FormDialog
	bind:open={commanding}
	bind:errors
	title="Send a command to {count(chosen.length)}"
	description="It goes to the console of each. Servers that are not running refuse it."
	action="Send command"
	submit={sendCommand}
>
	<TextField label="Command" mono bind:value={command} error={errors.command} maxlength={1024} />
</FormDialog>
