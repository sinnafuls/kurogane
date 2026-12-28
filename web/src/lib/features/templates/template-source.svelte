<!--
	A template's YAML with what belongs to it: the switch that lets its install script run as
	root, the warning that goes with it, and a way to read the script. The import and the
	editor pages both use it.
-->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import RootDialog from './root-dialog.svelte';
	import ScriptDialog from './script-dialog.svelte';
	import YamlPane from './yaml-pane.svelte';

	interface Props {
		/** Shown above the text, such as `valheim.yaml`. */
		name: string;
		initial: string;
		readOnly?: boolean;
		dirty?: boolean;
		/** Root was allowed for the text as it is stored, so it is not asked about again. */
		allowed?: boolean;
		/** What the panel said about the text. */
		problem?: string;
		attempt?: number;
		onSave?: () => void;
		level?: 2 | 3;
	}

	let {
		name,
		initial,
		readOnly = false,
		dirty = $bindable(false),
		allowed = false,
		problem,
		attempt = 0,
		onSave,
		level = 2
	}: Props = $props();

	const uid = $props.id();

	let pane = $state<ReturnType<typeof YamlPane>>();
	let root = $state(false);
	// svelte-ignore state_referenced_locally
	let accepted = $state(allowed);
	let asking = $state(false);
	/** What follows the warning: the switch, or the saving that was waiting for it. */
	let after: (() => void) | undefined;
	let waiting = $state(false);

	let reading = $state(false);
	let script = $state('');

	// Root that is taken out of the text has to be allowed again when it comes back.
	$effect(() => {
		if (!root && !asking) accepted = false;
	});

	export function text(): string {
		return pane?.text() ?? initial;
	}

	/** Replaces the text with one that counts as saved. */
	export function reset(next: string, rootAllowed: boolean) {
		pane?.reset(next);
		accepted = rootAllowed;
	}

	/** Selects a part of the template in the editor, once there is an editor. */
	export function reveal(field: string) {
		pane?.whenReady(() => pane?.reveal(field));
	}

	/** What goes to the panel as `accept_root`. */
	export function acceptRoot(): boolean {
		return root && accepted;
	}

	/**
	 * Whether the text can be sent as it is. When it asks for root and nobody has allowed
	 * that, the warning opens, and `then` runs once it is confirmed.
	 */
	export function cleared(then: () => void): boolean {
		if (!root || accepted) return true;
		askRoot(then);
		return false;
	}

	/** Opens the warning whatever is known here, as when the panel asks for it. */
	export function askRoot(then: () => void) {
		after = then;
		waiting = true;
		asking = true;
	}

	function toggle(on: boolean) {
		if (!on) {
			pane?.setRoot(false);
			return;
		}
		// Until the YAML has been read, nobody knows whether it asks for root already.
		pane?.whenReady(() => {
			if (root) return;
			after = undefined;
			waiting = false;
			asking = true;
		});
	}

	function confirmed() {
		const then = after;
		after = undefined;
		// The panel can ask for this while the editor still loads. Writing it moves no focus.
		pane?.whenReady(() => {
			if (!root && !pane?.setRoot(true)) {
				toast.error('The YAML has no install block to add it to');
				return;
			}
			accepted = true;
			then?.();
		}, false);
	}

	export function viewScript() {
		// Whether there is a script is known only once the YAML can be read.
		pane?.whenReady(() => {
			const found = pane?.script();
			if (!found) {
				toast.error('The YAML has no install script that can be read');
				return;
			}
			if (found.inPlace && pane?.reveal('install.script')) return;
			script = found.text;
			reading = true;
		});
	}
</script>

<div class="flex min-w-0 flex-col gap-4">
	<YamlPane
		bind:this={pane}
		bind:dirty
		bind:root
		{name}
		{initial}
		{readOnly}
		{problem}
		{attempt}
		{onSave}
		{level}
		class="min-h-[420px] flex-1"
	/>

	<section
		aria-labelledby="{uid}-install"
		class="flex flex-col rounded-lg border border-border bg-surface"
	>
		<div class="flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 px-5 py-3.5">
			<div class="flex min-w-0 flex-[1_1_220px] flex-col gap-px">
				<svelte:element this={`h${level}`} id="{uid}-install" class="font-medium">
					Install script
				</svelte:element>
				<p class="text-[13px] text-text-secondary">
					Runs once in its own container when a server is installed.
				</p>
			</div>
			<Button variant="secondary" onclick={viewScript}>View script</Button>
		</div>
		<div
			class="flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 border-t border-border-subtle px-5 py-3.5"
		>
			<div class="flex min-w-0 flex-[1_1_220px] flex-col gap-px">
				<label for="{uid}-root" class="font-medium">Run the install script as root</label>
				<p id="{uid}-root-hint" class="text-[13px] text-text-secondary">
					{root
						? 'On. The server itself never runs as root.'
						: 'Off. Turn it on only for a script that has to install system packages.'}
				</p>
			</div>
			<!-- The switch shows what the YAML says, so it stays off until the warning is confirmed. -->
			<Switch
				id="{uid}-root"
				bind:checked={() => root, toggle}
				disabled={readOnly}
				aria-describedby="{uid}-root-hint"
			/>
		</div>
	</section>
</div>

<RootDialog
	bind:open={asking}
	action={waiting ? 'Allow root and save' : 'Allow root'}
	onConfirm={confirmed}
/>
<ScriptDialog bind:open={reading} {script} {root} />
