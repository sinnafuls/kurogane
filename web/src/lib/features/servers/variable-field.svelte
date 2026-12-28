<!--
	One of a template's variables as a field, for the form that creates a server and for the
	Startup page. The value is text, as the panel holds it: a switch writes the rule's own yes
	and no. The label and the description come from the template, which may be an imported egg.
-->
<script lang="ts">
	import type { TemplateVariable } from '#lib/api/panel.js';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import * as Select from '#lib/components/ui/select/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { withLinks } from './new-server.js';

	interface Props {
		variable: TemplateVariable;
		value: string;
		/** The id of the control, which focus is moved to when the value is refused. */
		id: string;
		/** `row` has the control beside the text and shows the key, as on the Startup page. */
		layout?: 'stacked' | 'row';
		error?: string;
		/** Changes with every refusal, so that the same message twice is announced twice. */
		attempt?: number;
		/** Shown but not changeable. */
		locked?: boolean;
		/** Who sees the variable or why it cannot be changed, in a few words. */
		note?: string;
		onchange?: () => void;
	}

	let {
		variable,
		value = $bindable(),
		id,
		layout = 'stacked',
		error,
		attempt = 0,
		locked = false,
		note,
		onchange
	}: Props = $props();

	const rules = $derived(variable.rules);
	const yes = $derived(rules.type === 'boolean' && rules.digits ? '1' : 'true');
	const no = $derived(rules.type === 'boolean' && rules.digits ? '0' : 'false');
	const field = $derived(`variables.${variable.key}`);
	const describedBy = $derived(
		[variable.description && `${id}-hint`, error && `${id}-error`].filter(Boolean).join(' ') ||
			undefined
	);
	const invalid = $derived(error ? 'true' : undefined);

	function set(next: string) {
		value = next;
		onchange?.();
	}
</script>

{#snippet description()}
	{#if variable.description}
		<Field.Description id="{id}-hint" class="wrap-anywhere">
			{#each withLinks(variable.description) as part, at (at)}
				{#if part.href}
					<a href={part.href} target="_blank" rel="noopener noreferrer">
						<UntrustedText text={part.text} />
					</a>
				{:else}
					<UntrustedText text={part.text} />
				{/if}
			{/each}
		</Field.Description>
	{/if}
{/snippet}

{#snippet problem(className?: string)}
	{#if error}
		{#key attempt}
			<Field.Error id="{id}-error" class={className}>{error}</Field.Error>
		{/key}
	{/if}
{/snippet}

{#snippet text(className: string)}
	<Input
		{value}
		oninput={(event) => set(event.currentTarget.value)}
		{id}
		name={field}
		inputmode={rules.type === 'integer'
			? 'numeric'
			: rules.type === 'number'
				? 'decimal'
				: undefined}
		autocomplete="off"
		autocapitalize="none"
		autocorrect="off"
		spellcheck={false}
		readonly={locked}
		class={['font-mono', locked && 'text-text-secondary', className]}
		aria-invalid={invalid}
		aria-describedby={describedBy}
	/>
{/snippet}

{#snippet choice(className: string)}
	{#if rules.type === 'choice'}
		<Select.Root type="single" {value} onValueChange={set} disabled={locked}>
			<Select.Trigger
				{id}
				class={['min-w-0', className]}
				data-placeholder={value === '' ? '' : undefined}
				aria-invalid={invalid}
				aria-describedby={describedBy}
			>
				<span class="truncate">{value === '' ? 'Choose one' : visibleText(value)}</span>
			</Select.Trigger>
			<Select.Content>
				{#each rules.options as option (option)}
					<Select.Item value={option} label={visibleText(option)} />
				{/each}
			</Select.Content>
		</Select.Root>
	{/if}
{/snippet}

{#if layout === 'row'}
	<div
		class="flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 border-t border-border-subtle px-5 py-[13px]"
	>
		<div class="flex min-w-0 flex-[1_1_260px] flex-col gap-px">
			<span class="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5">
				<label for={id} class="font-medium wrap-anywhere">
					<UntrustedText text={variable.label} />
				</label>
				<span class="font-mono text-xs text-text-tertiary">{variable.key}</span>
				{#if note}
					<span class="text-xs text-text-tertiary">{note}</span>
				{/if}
			</span>
			{@render description()}
		</div>
		{#if rules.type === 'boolean'}
			<div class="flex flex-none flex-col items-end gap-1.5">
				<Switch
					{id}
					checked={value === yes}
					onCheckedChange={(checked) => set(checked ? yes : no)}
					disabled={locked}
					aria-invalid={invalid}
					aria-describedby={describedBy}
				/>
				{@render problem('text-right')}
			</div>
		{:else}
			<div class="flex w-full min-w-0 flex-col gap-1.5 sm:w-60">
				{#if rules.type === 'choice'}
					{@render choice('w-full')}
				{:else}
					{@render text('')}
				{/if}
				{@render problem()}
			</div>
		{/if}
	</div>
{:else if rules.type === 'boolean'}
	<Field.Field orientation="horizontal">
		<Checkbox
			{id}
			checked={value === yes}
			onCheckedChange={(checked) => set(checked ? yes : no)}
			required={rules.must_be_true}
			disabled={locked}
			aria-invalid={invalid}
			aria-describedby={describedBy}
		/>
		<Field.Content>
			<Field.Label for={id}><UntrustedText text={variable.label} /></Field.Label>
			{@render description()}
			{@render problem()}
		</Field.Content>
	</Field.Field>
{:else}
	<Field.Field class="max-w-sm">
		<Field.Label for={id}><UntrustedText text={variable.label} /></Field.Label>
		{#if rules.type === 'choice'}
			{@render choice('w-full')}
		{:else}
			{@render text('')}
		{/if}
		{@render description()}
		{@render problem()}
	</Field.Field>
{/if}
