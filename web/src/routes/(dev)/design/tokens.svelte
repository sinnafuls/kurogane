<script lang="ts">
	import Group from './group.svelte';
	import Section from './section.svelte';

	interface ColourToken {
		/** The custom property, without the two dashes. */
		name: string;
		/** The name used in utility classes, when it differs from the property. */
		className?: string;
		use: string;
		/** Text and status colours are measured against the page background. */
		measured?: boolean;
	}

	const colours: { title: string; tokens: ColourToken[] }[] = [
		{
			title: 'Surfaces',
			tokens: [
				{ name: 'background', use: 'The page.' },
				{ name: 'sidebar', use: 'The sidebar and its phone sheet.' },
				{ name: 'well', use: 'Terminal, editor and inputs.' },
				{ name: 'surface', use: 'Panels, tables and cards.' },
				{ name: 'raised', use: 'Secondary buttons and row hover.' },
				{ name: 'selected', use: 'Selected items, menus and dialogs.' }
			]
		},
		{
			title: 'Borders',
			tokens: [
				{ name: 'border', use: 'Outlines and page dividers.' },
				{ name: 'border-subtle', use: 'Lines between rows.' },
				{ name: 'border-strong', use: 'Hover outlines, dialogs and tiles.' }
			]
		},
		{
			title: 'Text',
			tokens: [
				{ name: 'text', use: 'Main text and the primary button fill.', measured: true },
				{ name: 'text-secondary', use: 'Labels and descriptions.', measured: true },
				{ name: 'text-tertiary', use: 'Table headers, timestamps and hints.', measured: true }
			]
		},
		{
			title: 'Accent and status',
			tokens: [
				{
					name: 'accent',
					className: 'copper',
					use: 'Copper: selection, focus and live graphs. Never a button fill.',
					measured: true
				},
				{ name: 'running', use: 'Running and success.', measured: true },
				{ name: 'warning', use: 'Starting, stopping and near a limit.', measured: true },
				{ name: 'danger', use: 'Crashed and destructive actions.', measured: true }
			]
		}
	];

	const type = [
		{
			name: 'Page title',
			spec: '24 / 30, weight 600, tight tracking',
			class: 'text-2xl leading-[30px] font-semibold tracking-tight',
			sample: 'Servers'
		},
		{
			name: 'Section title',
			spec: '16 / 24, weight 600',
			class: 'text-base leading-6 font-semibold',
			sample: 'Delete this server?'
		},
		{
			name: 'Body',
			spec: '14 / 20, weight 400',
			class: 'text-sm',
			sample: 'The server restarts when it crashes.'
		},
		{
			name: 'Description and button',
			spec: '13 / 20',
			class: 'text-[13px] text-text-secondary',
			sample: 'Game servers you can manage.'
		},
		{
			name: 'Label',
			spec: '12 / 16, weight 500',
			class: 'text-xs leading-4 font-medium text-text-secondary',
			sample: 'Server name'
		},
		{
			name: 'Mono',
			spec: '13 / 20, Geist Mono, tabular figures',
			class: 'font-mono text-[13px]',
			sample: '203.0.113.10:25565'
		},
		{
			name: 'Mono small',
			spec: '12 / 16, Geist Mono, tabular figures',
			class: 'font-mono text-xs text-text-secondary',
			sample: '2.1 / 4 GB'
		}
	];

	const spacing = [1, 2, 3, 4, 5, 6, 8, 10, 12];

	const radii = [
		{ name: 'sm', value: '4px', use: 'Checkboxes and key caps', class: 'rounded-sm' },
		{ name: 'radius-control', value: '', use: 'Controls', class: 'rounded-md' },
		{ name: 'radius-panel', value: '', use: 'Panels and menus', class: 'rounded-lg' },
		{ name: 'radius-dialog', value: '', use: 'Dialogs', class: 'rounded-xl' },
		{ name: 'full', value: '', use: 'Pills and avatars', class: 'rounded-full' }
	];

	// The values are read from the page, so this list cannot drift from tokens.css.
	const style = getComputedStyle(document.documentElement);

	function read(name: string): string {
		return style.getPropertyValue(`--${name}`).trim();
	}

	function luminance(hex: string): number {
		const channels = [1, 3, 5].map((start) => {
			const channel = parseInt(hex.slice(start, start + 2), 16) / 255;
			return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
		});
		return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
	}

	function contrast(foreground: string, background: string): string {
		const [high, low] = [luminance(foreground), luminance(background)].sort((a, b) => b - a);
		return ((high + 0.05) / (low + 0.05)).toFixed(1);
	}

	const background = read('background');
	const controlHeight = read('control-height');
</script>

<Section
	id="colours"
	title="Colours"
	description="Dark iron with one copper accent. Hierarchy comes from type, spacing and thin borders. Green, amber and red only ever mean status."
>
	{#each colours as group (group.title)}
		<Group title={group.title} class="grid! items-start! gap-x-6 sm:grid-cols-2 xl:grid-cols-3">
			{#each group.tokens as token (token.name)}
				<div class="flex min-w-0 gap-3">
					<span
						class="size-10 shrink-0 rounded-md border border-border-strong"
						style:background="var(--{token.name})"
					></span>
					<div class="flex min-w-0 flex-col">
						<span class="flex flex-wrap gap-x-2 font-mono text-[13px]">
							{token.className ?? token.name}
							<span class="text-text-secondary">{read(token.name)}</span>
						</span>
						<span class="text-[13px] text-text-secondary">{token.use}</span>
						<span class="font-mono text-xs text-text-tertiary">
							--{token.name}{#if token.measured}, {contrast(read(token.name), background)}:1 on
								background{/if}
						</span>
					</div>
				</div>
			{/each}
		</Group>
	{/each}

	<Group
		title="Shadow"
		note="Only menus, dialogs, popovers and tooltips float. Everything else is separated by a border."
	>
		<div
			class="flex h-16 w-56 items-center rounded-lg border border-border-strong bg-selected px-4 font-mono text-[13px] shadow-floating"
		>
			shadow-floating
		</div>
	</Group>
</Section>

<Section
	id="type"
	title="Type"
	description="Geist Sans for the interface and Geist Mono for addresses, ports, IDs, versions and stats. Sentence case everywhere; no uppercase labels."
>
	<dl class="flex flex-col">
		{#each type as row (row.name)}
			<div
				class="flex flex-col gap-1 border-b border-border-subtle py-3 last:border-b-0 sm:flex-row sm:items-baseline sm:gap-6"
			>
				<dt class="flex shrink-0 flex-col sm:w-64">
					<span class="text-[13px] font-medium">{row.name}</span>
					<span class="text-xs text-text-tertiary">{row.spec}</span>
				</dt>
				<dd class={['min-w-0 wrap-break-word', row.class]}>{row.sample}</dd>
			</div>
		{/each}
	</dl>
</Section>

<Section
	id="spacing"
	title="Spacing"
	description="A 4 px grid. Related items sit closer than unrelated ones; the gap between groups is clearly larger than the gaps within them."
>
	<Group title="Scale" class="flex-col! items-start! gap-y-2">
		{#each spacing as step (step)}
			<div class="flex items-center gap-3">
				<span class="w-16 font-mono text-xs text-text-secondary">{step} · {step * 4} px</span>
				<span class="h-3 rounded-xs bg-text-tertiary" style:width="{step * 4}px"></span>
			</div>
		{/each}
	</Group>

	<Group title="Fixed sizes" class="grid! items-start! gap-x-6 sm:grid-cols-2 xl:grid-cols-3">
		<div class="flex flex-col">
			<span class="font-mono text-[13px]">
				control-height <span class="text-text-secondary">{controlHeight}</span>
			</span>
			<span class="text-[13px] text-text-secondary">
				Buttons, inputs and selects. 34 px with a mouse, 44 px on touch screens; this device uses
				{controlHeight}.
			</span>
		</div>
		<div class="flex flex-col">
			<span class="font-mono text-[13px]">
				sidebar <span class="text-text-secondary">232px</span>
			</span>
			<span class="text-[13px] text-text-secondary">Collapses to a 56 px icon rail.</span>
		</div>
		<div class="flex flex-col">
			<span class="font-mono text-[13px]">
				content <span class="text-text-secondary">1240px</span>
			</span>
			<span class="text-[13px] text-text-secondary">
				The widest a page column gets. The console and editor use the full width.
			</span>
		</div>
	</Group>
</Section>

<Section
	id="radii"
	title="Radii"
	description="Rounding follows the size of the thing: small on controls, larger on the surfaces that hold them."
>
	<div class="flex flex-wrap gap-x-6 gap-y-4">
		{#each radii as radius (radius.name)}
			<div class="flex flex-col gap-2">
				<span class={['h-16 w-24 border border-border-strong bg-surface', radius.class]}></span>
				<span class="flex flex-col">
					<span class="font-mono text-[13px]">
						{radius.name}
						<span class="text-text-secondary">
							{radius.name.startsWith('radius-') ? read(radius.name) : radius.value}
						</span>
					</span>
					<span class="text-xs text-text-tertiary">{radius.use}</span>
				</span>
			</div>
		{/each}
	</div>
</Section>
