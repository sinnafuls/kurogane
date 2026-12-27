<!-- The command line under the terminal. Up and down walk through the commands sent before. -->
<script lang="ts">
	import ArrowRightIcon from '@lucide/svelte/icons/arrow-right';
	import { Button } from '#lib/components/ui/button/index.js';

	interface Props {
		onSend: (command: string) => void;
		/** Why commands cannot be sent, shown in place of the hint. */
		unavailable?: string;
		/** The phone layout. */
		compact: boolean;
	}

	let { onSend, unavailable, compact }: Props = $props();

	const HISTORY_LIMIT = 100;

	let value = $state('');
	let history = $state.raw<string[]>([]);
	/** Where in the history the field is. At the end it shows what is being typed. */
	let position = $state(0);
	let draft = '';

	function submit(event: SubmitEvent) {
		event.preventDefault();
		const command = value.trim();
		if (!command || unavailable) return;
		if (history.at(-1) !== command) history = [...history, command].slice(-HISTORY_LIMIT);
		position = history.length;
		value = '';
		draft = '';
		onSend(command);
	}

	function recall(event: KeyboardEvent) {
		if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing) {
			return;
		}
		const step = event.key === 'ArrowUp' ? -1 : event.key === 'ArrowDown' ? 1 : 0;
		if (step === 0) return;
		const next = position + step;
		if (next < 0 || next > history.length) return;
		event.preventDefault();
		if (position === history.length) draft = value;
		position = next;
		value = next === history.length ? draft : history[next];
	}

	const placeholder = $derived(
		unavailable ?? (compact ? 'Type a command' : 'Type a command, for example: list')
	);
</script>

<form
	class="flex shrink-0 items-center gap-2.5 border-t border-border py-2 pr-2 pl-4 max-md:pt-2.5 max-md:pr-2.5 max-md:pb-[max(24px,env(safe-area-inset-bottom))]"
	onsubmit={submit}
>
	<span class="font-mono text-copper max-md:text-[15px]" aria-hidden="true">&gt;</span>
	<input
		bind:value
		aria-label="Console command"
		{placeholder}
		disabled={unavailable !== undefined}
		autocomplete="off"
		autocapitalize="off"
		autocorrect="off"
		spellcheck="false"
		enterkeyhint="send"
		class="h-(--control-height) min-w-0 flex-1 rounded-sm bg-transparent font-mono text-[13px] placeholder:text-text-tertiary disabled:cursor-not-allowed max-md:h-11 max-md:text-base"
		onkeydown={recall}
		oninput={() => (position = history.length)}
	/>
	<Button
		type="submit"
		variant="secondary"
		aria-label="Send command"
		disabled={unavailable !== undefined}
		class="bg-selected font-normal max-md:size-11 max-md:border-transparent max-md:bg-text max-md:p-0 max-md:text-background max-md:hover:bg-text/90"
	>
		<span class="max-md:hidden">Send</span>
		<ArrowRightIcon class="size-4 md:hidden" aria-hidden="true" />
	</Button>
</form>
