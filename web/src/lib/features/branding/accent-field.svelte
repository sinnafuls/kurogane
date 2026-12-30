<!-- One theme's accent: the field, its contrast as it is typed, and a piece of that theme. -->
<script lang="ts">
	import TextField from '#lib/components/app/text-field.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { ACCENT_BACKGROUNDS, MIN_CONTRAST, worstContrast } from './contrast.js';

	interface Props {
		theme: 'dark' | 'light';
		/** Empty is the panel's copper. */
		value: string;
		error?: string;
	}

	let { theme, value = $bindable(''), error }: Props = $props();

	const name = $derived(theme === 'dark' ? 'Dark' : 'Light');

	// The colours of this theme, read from the piece of it below.
	let copper = $state('');
	let backgrounds = $state.raw<Record<string, string>>({});

	function read(node: HTMLElement) {
		const style = getComputedStyle(node);
		const token = (name: string) => style.getPropertyValue(`--${name}`).trim();
		backgrounds = Object.fromEntries(ACCENT_BACKGROUNDS.map((name) => [name, token(name)]));
		// The frame around the preview, which the accent being typed does not reach.
		copper = token('accent');
	}

	const typed = $derived(value.trim().toLowerCase());
	const worst = $derived(worstContrast(typed || copper, backgrounds));
	const valid = $derived(typed !== '' && /^#[0-9a-f]{6}$/.test(typed));
</script>

<div class="flex min-w-0 flex-col gap-3">
	<div class="flex items-end gap-2">
		<div class="min-w-0 flex-1">
			<TextField
				label="{name} accent"
				mono
				placeholder="#rrggbb"
				maxlength={7}
				bind:value
				{error}
				hint="Empty is copper."
			/>
		</div>
	</div>
	<div class="flex flex-wrap items-center gap-2">
		<label class="flex items-center gap-2 text-[13px] text-text-secondary">
			<input
				type="color"
				class="h-(--control-height) w-14 rounded-md border border-input bg-well p-1"
				aria-label="Pick the {theme} accent"
				value={valid ? typed : /^#[0-9a-f]{6}$/i.test(copper) ? copper : undefined}
				oninput={(event) => (value = event.currentTarget.value)}
			/>
			Pick a colour
		</label>
		{#if value}
			<Button variant="ghost" onclick={() => (value = '')}>Use copper</Button>
		{/if}
	</div>

	<p
		role="status"
		class={[
			'text-[13px]',
			worst && worst.ratio >= MIN_CONTRAST ? 'text-text-secondary' : 'text-danger'
		]}
	>
		{#if !worst}
			{name} accent: write a colour as #rrggbb.
		{:else}
			{name} accent: lowest contrast {worst.ratio.toFixed(2)} to 1, on the {worst.background}
			background. {worst.ratio >= MIN_CONTRAST ? 'Enough.' : `It needs ${MIN_CONTRAST} to 1.`}
		{/if}
	</p>

	<!-- A picture of the theme: nothing in it can be pressed. -->
	<div data-theme={theme} {@attach read} aria-hidden="true">
		<div
			class="flex flex-col gap-3 rounded-lg border border-border bg-background p-3 text-text"
			style:--accent={valid ? typed : null}
		>
			{#each ACCENT_BACKGROUNDS as background (background)}
				<div
					class="flex items-center justify-between gap-3 rounded-md px-3 py-1.5 text-[13px]"
					style:background="var(--{background})"
				>
					<span class="text-copper">Accent on {background}</span>
					<span class="size-3 rounded-full bg-copper"></span>
				</div>
			{/each}
		</div>
	</div>
</div>
