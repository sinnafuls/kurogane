<!--
	A template's YAML in the editor of the Files page. What the panel says about the text is
	shown whole under it, and the line it names is marked when there is one.
-->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import { onMount, tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { copyText } from '#lib/clipboard.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import type { CodeEditor } from '#lib/features/files/code-editor.js';

	interface Props {
		/** Shown above the text, such as `valheim.yaml`. */
		name: string;
		/** The text to start from. `reset` replaces it later. */
		initial: string;
		readOnly?: boolean;
		dirty?: boolean;
		/** Whether the text asks for the install script to run as root. */
		root?: boolean;
		/** What the panel said about the text. */
		problem?: string;
		/** Changes with every refusal, so that the same message twice is announced twice. */
		attempt?: number;
		onSave?: () => void;
		level?: 2 | 3;
		class?: string;
	}

	let {
		name,
		initial,
		readOnly = false,
		dirty = $bindable(false),
		root = $bindable(false),
		problem,
		attempt = 0,
		onSave,
		level = 2,
		class: className
	}: Props = $props();

	const ROOT_DELAY_MS = 200;
	const NOT_LOADED = 'The editor could not be loaded. Reload the page.';

	let phase = $state<'loading' | 'ready' | 'error'>('loading');
	let line = $state(1);
	let column = $state(1);
	/** The line the panel's message names, when the text has it. */
	let problemLine = $state<number>();
	let host = $state<HTMLElement | null>(null);
	let pane = $state<HTMLElement | null>(null);

	let editor: CodeEditor | undefined;
	let doc: typeof import('./yaml-doc.js') | undefined;
	/** The text while there is no editor to ask. */
	let held = untrack(() => initial);
	let resetting = false;
	let rootTimer: ReturnType<typeof setTimeout> | undefined;
	/**
	 * What was asked for before the editor was there, and where focus was then. Without a place,
	 * it moves no focus and so does not depend on where focus is.
	 */
	let kept: { run: () => void; origin?: Element | null } | undefined;

	function readRoot() {
		clearTimeout(rootTimer);
		if (doc) root = doc.installRoot(text());
	}

	function mark() {
		const place = problem ? doc?.errorPlace(problem) : undefined;
		problemLine = place && editor?.lineRange(place.line) ? place.line : undefined;
		editor?.markLine(problemLine ?? null);
	}

	onMount(() => {
		let gone = false;
		void (async () => {
			const [module, yaml] = await Promise.all([
				import('#lib/features/files/code-editor.js').catch(() => undefined),
				import('./yaml-doc.js').catch(() => undefined)
			]);
			if (gone) return;
			if (!module || !yaml) {
				phase = 'error';
				// A press that was waiting is answered, not dropped without a word.
				if (kept) toast.error(NOT_LOADED);
				kept = undefined;
				return;
			}
			doc = yaml;
			phase = 'ready';
			await tick();
			if (gone || !host) return;
			editor = module.createEditor({
				parent: host,
				name: 'template.yaml',
				file: { text: held, bom: false, eol: '\n' },
				readOnly,
				label: `Contents of ${name}`,
				onChange: () => {
					if (resetting) return;
					dirty = true;
					// Reading a long template on every key would make typing slow.
					clearTimeout(rootTimer);
					rootTimer = setTimeout(readRoot, ROOT_DELAY_MS);
				},
				onCursor: (atLine, atColumn) => {
					line = atLine;
					column = atColumn;
				},
				onSave: () => onSave?.()
			});
			readRoot();
			mark();
			const waited = kept;
			kept = undefined;
			// Someone who has gone on to something else keeps their place: focus is not taken late.
			if (waited && (!('origin' in waited) || document.activeElement === waited.origin)) {
				waited.run();
			}
		})();
		return () => {
			gone = true;
			kept = undefined;
			clearTimeout(rootTimer);
			editor?.destroy();
		};
	});

	$effect(() => {
		void problem;
		void attempt;
		untrack(mark);
	});

	$effect(() => {
		editor?.setReadOnly(readOnly);
	});

	/** The text as it is now. */
	export function text(): string {
		return editor?.text() ?? held;
	}

	/** Replaces the text with one that counts as saved. */
	export function reset(next: string) {
		held = next;
		resetting = true;
		editor?.setText(next);
		resetting = false;
		dirty = false;
		readRoot();
	}

	/**
	 * Does something that needs the editor: at once when it is there, and otherwise as soon as
	 * it has loaded. Only the latest one waits. `movesFocus` says that it takes focus, so it is
	 * dropped when focus is no longer where it was asked for. If the editor cannot be loaded,
	 * that is said instead.
	 */
	export function whenReady(run: () => void, movesFocus = true) {
		if (editor) run();
		else if (phase === 'error') toast.error(NOT_LOADED);
		else kept = movesFocus ? { run, origin: document.activeElement } : { run };
	}

	function show(from: number, to: number) {
		pane?.scrollIntoView({ block: 'nearest' });
		editor?.reveal(from, to);
	}

	/** Selects a part of the template, named as the import report names it. */
	export function reveal(field: string): boolean {
		const place = editor && doc?.locate(text(), field);
		if (!place) return false;
		show(place.from, place.to);
		return true;
	}

	/**
	 * The install script. `inPlace` says that the text holds it line by line, so that it can be
	 * read where it is.
	 */
	export function script(): { text: string; inPlace: boolean } | undefined {
		const whole = text();
		const found = doc?.installScript(whole);
		if (found === undefined) return undefined;
		const place = doc?.locate(whole, 'install.script');
		const inPlace = place !== undefined && /^[|>]/.test(whole.slice(place.valueFrom));
		return { text: found, inPlace };
	}

	/** Turns `install.root` on or off in the text. False when the text has no place for it. */
	export function setRoot(on: boolean): boolean {
		const change = editor && doc?.withInstallRoot(text(), on);
		if (!editor || !change) return false;
		if (change.insert !== '' || change.to > change.from) editor.change(change);
		readRoot();
		return root === on;
	}

	function goToProblem() {
		const range = problemLine === undefined ? undefined : editor?.lineRange(problemLine);
		if (range) show(range.from, range.from);
	}
</script>

<section
	bind:this={pane}
	aria-label="Template YAML"
	class={[
		'flex min-h-0 min-w-0 flex-col overflow-hidden rounded-lg border border-border bg-well',
		className
	]}
>
	<div
		class="flex min-h-13 flex-wrap items-center justify-between gap-2 border-b border-border py-2 pr-2 pl-4"
	>
		<span class="flex min-w-0 flex-1 flex-wrap items-center gap-x-2.5">
			<svelte:element this={`h${level}`} class="truncate font-mono text-[13px] font-normal">
				{name}
			</svelte:element>
			<span class="shrink-0 text-xs text-warning" role="status">
				{dirty && !readOnly ? 'Unsaved changes' : ''}
			</span>
			{#if readOnly}
				<span class="shrink-0 text-xs text-text-tertiary">Read only</span>
			{/if}
		</span>
		<Button
			variant="ghost"
			class="text-text-secondary"
			onclick={() => void copyText(text(), 'YAML')}
		>
			<CopyIcon aria-hidden="true" />Copy
		</Button>
	</div>

	{#if phase === 'ready'}
		<div class="relative min-h-80 flex-1">
			<div bind:this={host} class="absolute inset-0"></div>
		</div>
	{:else if phase === 'loading'}
		<div class="flex min-h-80 flex-1 flex-col gap-3 p-4" aria-busy="true">
			<span class="sr-only">Loading the editor</span>
			{#each ['w-44', 'w-56', 'w-32', 'w-60', 'w-40', 'w-48'] as width (width)}
				<Skeleton class={['h-3 max-w-full', width]} />
			{/each}
		</div>
	{:else}
		<p class="min-h-80 flex-1 p-4 text-[13px] text-text-secondary" role="alert">
			{NOT_LOADED}
		</p>
	{/if}

	{#if problem}
		{#key attempt}
			<div
				role="alert"
				class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-t border-danger/24 bg-danger/8 px-4 py-2.5 text-[13px] leading-5"
			>
				<span class="min-w-0 flex-[1_1_240px] wrap-anywhere">{problem}</span>
				{#if problemLine !== undefined}
					<Button variant="outline" size="sm" onclick={goToProblem}>
						Go to line {problemLine}
					</Button>
				{/if}
			</div>
		{/key}
	{/if}

	<div
		class="flex justify-end border-t border-border px-4 py-2 font-mono text-xs leading-5 text-text-secondary"
	>
		Ln {line}, Col {column}
	</div>
</section>
