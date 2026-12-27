<script lang="ts">
	import BoldIcon from '@lucide/svelte/icons/bold';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import ItalicIcon from '@lucide/svelte/icons/italic';
	import LayoutGridIcon from '@lucide/svelte/icons/layout-grid';
	import ListIcon from '@lucide/svelte/icons/list';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import RotateCwIcon from '@lucide/svelte/icons/rotate-cw';
	import SearchIcon from '@lucide/svelte/icons/search';
	import TrashIcon from '@lucide/svelte/icons/trash-2';
	import UnderlineIcon from '@lucide/svelte/icons/underline';
	import { Button, type ButtonVariant } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Kbd } from '#lib/components/ui/kbd/index.js';
	import { Label } from '#lib/components/ui/label/index.js';
	import * as RadioGroup from '#lib/components/ui/radio-group/index.js';
	import * as Select from '#lib/components/ui/select/index.js';
	import { Slider } from '#lib/components/ui/slider/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import * as Tabs from '#lib/components/ui/tabs/index.js';
	import { Textarea } from '#lib/components/ui/textarea/index.js';
	import * as ToggleGroup from '#lib/components/ui/toggle-group/index.js';
	import { Toggle } from '#lib/components/ui/toggle/index.js';
	import Group from './group.svelte';
	import { focusRing } from './sample.js';
	import Section from './section.svelte';
	import Specimen from './specimen.svelte';

	const uid = $props.id();
	let memory = $state(6);

	// The classes each variant gets from :hover and :active, written out to hold the state.
	const buttons: {
		variant: NonNullable<ButtonVariant>;
		label: string;
		hover: string;
		active: string;
		/** Whether the variant looks different while the menu it opens is open. */
		open?: boolean;
	}[] = [
		{ variant: 'default', label: 'Primary', hover: 'bg-text/90', active: 'bg-text/80' },
		{
			variant: 'secondary',
			label: 'Secondary',
			hover: 'border-border-strong bg-selected',
			active: 'border-border-strong bg-border',
			open: true
		},
		{
			variant: 'outline',
			label: 'Outline',
			hover: 'border-border-strong bg-raised',
			active: 'border-border-strong bg-selected',
			open: true
		},
		{ variant: 'ghost', label: 'Ghost', hover: 'bg-raised', active: 'bg-selected', open: true },
		{
			variant: 'destructive',
			label: 'Destructive',
			hover: 'border-danger/50 bg-danger/14',
			active: 'border-danger/50 bg-danger/20'
		},
		{ variant: 'link', label: 'Link', hover: 'underline', active: 'underline' }
	];

	const templates = [
		{ value: 'paper', label: 'Minecraft (Paper)' },
		{ value: 'fabric', label: 'Minecraft (Fabric)' },
		{ value: 'rust', label: 'Rust' },
		{ value: 'valheim', label: 'Valheim' }
	];

	let saving = $state(false);
	let template = $state('paper');
	let emptyTemplate = $state('');
	let restart = $state('crash');
	let view = $state('list');
	let formats = $state(['bold']);

	const templateLabel = $derived(templates.find((item) => item.value === template)?.label);

	function save() {
		saving = true;
		setTimeout(() => (saving = false), 1600);
	}
</script>

<Section
	id="buttons"
	title="Buttons"
	description="One primary action per view, near-white on near-black. Everything else is secondary, outline or ghost. Destructive is a quiet danger tint, not a red block."
>
	<Group
		title="Variants and states"
		note="The first button in each row is live. Hover, focus and pressed are held with the same classes the real state applies."
		class="flex-col! items-stretch! gap-y-5"
	>
		{#each buttons as row (row.variant)}
			<div class="flex flex-wrap items-end gap-x-5 gap-y-3">
				<Specimen label="Default">
					<Button variant={row.variant}>{row.label}</Button>
				</Specimen>
				<Specimen label="Hover" forced>
					<Button variant={row.variant} class={row.hover}>{row.label}</Button>
				</Specimen>
				<Specimen label="Focus" forced>
					<Button variant={row.variant} class={focusRing}>{row.label}</Button>
				</Specimen>
				<Specimen label="Pressed" forced>
					<Button variant={row.variant} class={row.active}>{row.label}</Button>
				</Specimen>
				{#if row.open}
					<Specimen label="Menu open">
						<Button variant={row.variant} aria-expanded="true">{row.label}</Button>
					</Specimen>
				{/if}
				<Specimen label="Disabled">
					<Button variant={row.variant} disabled>{row.label}</Button>
				</Specimen>
				<Specimen label="Loading">
					<Button variant={row.variant} loading>{row.label}</Button>
				</Specimen>
			</div>
		{/each}
	</Group>

	<Group
		title="Loading"
		note="Press it: the button keeps its width, sets aria-busy and ignores further clicks until it finishes."
	>
		<Button loading={saving} onclick={save}>Save changes</Button>
	</Group>

	<Group title="Sizes" note="Every size grows to a 44 px target on touch screens.">
		<Specimen label="xs"><Button variant="secondary" size="xs">Revoke</Button></Specimen>
		<Specimen label="sm"><Button variant="secondary" size="sm">Revoke</Button></Specimen>
		<Specimen label="default"><Button variant="secondary">Revoke</Button></Specimen>
		<Specimen label="lg"><Button variant="secondary" size="lg">Revoke</Button></Specimen>
		{#each ['icon-xs', 'icon-sm', 'icon', 'icon-lg'] as const as size (size)}
			<Specimen label={size}>
				<Button variant="secondary" {size} aria-label="Copy, {size}"><CopyIcon /></Button>
			</Specimen>
		{/each}
	</Group>

	<Group
		title="With icons"
		note="Icons are 16 px with one stroke width. An icon-only button always has a name."
	>
		<Button><PlusIcon data-icon="inline-start" />New server</Button>
		<Button variant="secondary"><RotateCwIcon data-icon="inline-start" />Restart</Button>
		<Button variant="destructive"><TrashIcon data-icon="inline-start" />Delete server</Button>
		<Button variant="ghost" size="icon" aria-label="Copy address"><CopyIcon /></Button>
		<Button variant="outline" size="icon" aria-label="Restart"><RotateCwIcon /></Button>
		<Button variant="ghost" size="icon-sm" aria-label="Copy ID"><CopyIcon /></Button>
		<Button variant="outline" href="#buttons">Link as a button</Button>
	</Group>
</Section>

<Section
	id="inputs"
	title="Inputs"
	description="Inputs sit in the well, one step darker than the page. A field has a label above, an optional description and its error directly below."
>
	<Group title="Text input" class="grid! items-start! gap-x-5 sm:grid-cols-2 xl:grid-cols-3">
		<Specimen label="Default" class="items-stretch!">
			<Input aria-label="Server name, default" placeholder="survival-smp" />
		</Specimen>
		<Specimen label="Filled" class="items-stretch!">
			<Input aria-label="Server name, filled" value="survival-smp" />
		</Specimen>
		<Specimen label="Hover" forced class="items-stretch!">
			<Input aria-label="Server name, hover" value="survival-smp" class="border-border-strong" />
		</Specimen>
		<Specimen label="Focus" forced class="items-stretch!">
			<Input aria-label="Server name, focus" value="survival-smp" class={focusRing} />
		</Specimen>
		<Specimen label="Disabled" class="items-stretch!">
			<Input aria-label="Server name, disabled" value="survival-smp" disabled />
		</Specimen>
		<Specimen label="Invalid" class="items-stretch!">
			<Input aria-label="Server name, invalid" value="my server!" aria-invalid="true" />
		</Specimen>
	</Group>

	<Group title="Field" class="grid! items-start! gap-x-5 sm:grid-cols-2 xl:grid-cols-3">
		<Field.Field>
			<Field.Label for="{uid}-name">Server name</Field.Label>
			<Input id="{uid}-name" value="survival-smp" aria-describedby="{uid}-name-help" />
			<Field.Description id="{uid}-name-help">Letters, numbers and hyphens.</Field.Description>
		</Field.Field>
		<Field.Field data-invalid="true">
			<Field.Label for="{uid}-port">Port</Field.Label>
			<Input
				id="{uid}-port"
				class="font-mono"
				value="80"
				inputmode="numeric"
				aria-invalid="true"
				aria-describedby="{uid}-port-error"
			/>
			<Field.Error id="{uid}-port-error">Choose a port between 1024 and 65535.</Field.Error>
		</Field.Field>
		<Field.Field>
			<Field.Label for="{uid}-notes">Notes</Field.Label>
			<Textarea id="{uid}-notes" placeholder="Anything the other admins should know." />
		</Field.Field>
		<Field.Field data-disabled="true">
			<Field.Label for="{uid}-node">Node</Field.Label>
			<Input id="{uid}-node" value="tokyo-1" disabled />
			<Field.Description>A server cannot change node while it runs.</Field.Description>
		</Field.Field>
	</Group>

	<Group title="Slider" class="grid! items-start! gap-x-5 sm:grid-cols-2 xl:grid-cols-3">
		<Specimen label="Default" class="items-stretch!">
			<Slider
				aria-label="Memory"
				value={memory}
				min={1}
				max={14}
				step={0.5}
				onValueChange={(value) => (memory = value)}
			/>
		</Specimen>
		<Specimen label="Focus" forced class="items-stretch!">
			<Slider aria-label="Memory, focus" value={6} min={1} max={14} class={focusRing} />
		</Specimen>
		<Specimen label="Disabled" class="items-stretch!">
			<Slider aria-label="Memory, disabled" value={6} min={1} max={14} disabled />
		</Specimen>
	</Group>

	<Group title="Text area" class="grid! items-start! gap-x-5 sm:grid-cols-2 xl:grid-cols-3">
		<Specimen label="Filled" class="items-stretch!">
			<Textarea aria-label="Notes, filled" value="Restart after the weekly wipe." />
		</Specimen>
		<Specimen label="Hover" forced class="items-stretch!">
			<Textarea aria-label="Notes, hover" class="border-border-strong" />
		</Specimen>
		<Specimen label="Focus" forced class="items-stretch!">
			<Textarea aria-label="Notes, focus" class={focusRing} />
		</Specimen>
		<Specimen label="Disabled" class="items-stretch!">
			<Textarea aria-label="Notes, disabled" value="Read only." disabled />
		</Specimen>
		<Specimen label="Invalid" class="items-stretch!">
			<Textarea aria-label="Notes, invalid" value="Too long." aria-invalid="true" />
		</Specimen>
	</Group>

	<Group title="Field set" class="flex-col! items-stretch!">
		<Field.Set class="max-w-md">
			<Field.Legend>Backups</Field.Legend>
			<Field.Description>What happens to old backups.</Field.Description>
			<Field.Group>
				<Field.Field orientation="horizontal">
					<Checkbox id="{uid}-old" checked />
					<Field.Content>
						<Field.Label for="{uid}-old">Delete old backups</Field.Label>
						<Field.Description>The newest seven are always kept.</Field.Description>
					</Field.Content>
				</Field.Field>
				<Field.Separator />
				<Field.Field orientation="horizontal">
					<Field.Content>
						<Field.Title>Storage</Field.Title>
						<Field.Description>Where new backups are written.</Field.Description>
					</Field.Content>
					<Button variant="secondary">Change</Button>
				</Field.Field>
			</Field.Group>
		</Field.Set>
		<Field.Set class="max-w-md">
			<Field.Legend variant="label">Release channel, as choice cards</Field.Legend>
			<RadioGroup.Root value="stable" aria-label="Release channel, cards">
				<Field.Label for="{uid}-stable">
					<Field.Field orientation="horizontal">
						<Field.Content>
							<Field.Title id="{uid}-stable-title">Stable</Field.Title>
							<Field.Description>Tested releases only.</Field.Description>
						</Field.Content>
						<RadioGroup.Item
							id="{uid}-stable"
							value="stable"
							aria-labelledby="{uid}-stable-title"
						/>
					</Field.Field>
				</Field.Label>
				<Field.Label for="{uid}-beta">
					<Field.Field orientation="horizontal">
						<Field.Content>
							<Field.Title id="{uid}-beta-title">Beta</Field.Title>
							<Field.Description>New features first.</Field.Description>
						</Field.Content>
						<RadioGroup.Item id="{uid}-beta" value="beta" aria-labelledby="{uid}-beta-title" />
					</Field.Field>
				</Field.Label>
			</RadioGroup.Root>
		</Field.Set>
	</Group>

	<Group title="Input group" class="grid! items-start! gap-x-5 sm:grid-cols-2 xl:grid-cols-3">
		<Specimen label="With an icon and a shortcut" class="items-stretch!">
			<InputGroup.Root>
				<InputGroup.Addon><SearchIcon /></InputGroup.Addon>
				<InputGroup.Input aria-label="Search servers" placeholder="Search servers" />
				<InputGroup.Addon align="inline-end"><Kbd>/</Kbd></InputGroup.Addon>
			</InputGroup.Root>
		</Specimen>
		<Specimen label="With a button" class="items-stretch!">
			<InputGroup.Root>
				<InputGroup.Input
					aria-label="Server address"
					class="font-mono"
					value="203.0.113.10:25565"
					readonly
				/>
				<InputGroup.Addon align="inline-end">
					<InputGroup.Button size="icon-xs" aria-label="Copy address">
						<CopyIcon />
					</InputGroup.Button>
				</InputGroup.Addon>
			</InputGroup.Root>
		</Specimen>
		<Specimen label="Invalid" class="items-stretch!">
			<InputGroup.Root>
				<InputGroup.Addon><SearchIcon /></InputGroup.Addon>
				<InputGroup.Input aria-label="Search, invalid" value="name:" aria-invalid="true" />
			</InputGroup.Root>
		</Specimen>
		<Specimen label="With text" class="items-stretch!">
			<InputGroup.Root>
				<InputGroup.Input aria-label="Memory limit" class="font-mono" value="8" />
				<InputGroup.Addon align="inline-end">
					<InputGroup.Text>GB</InputGroup.Text>
				</InputGroup.Addon>
			</InputGroup.Root>
		</Specimen>
		<Specimen label="Hover" forced class="items-stretch!">
			<InputGroup.Root class="border-border-strong">
				<InputGroup.Addon><SearchIcon /></InputGroup.Addon>
				<InputGroup.Input aria-label="Search, hover" value="smp" />
			</InputGroup.Root>
		</Specimen>
		<Specimen label="Focus" forced class="items-stretch!">
			<InputGroup.Root class={focusRing}>
				<InputGroup.Addon><SearchIcon /></InputGroup.Addon>
				<InputGroup.Input aria-label="Search, focus" value="smp" />
			</InputGroup.Root>
		</Specimen>
		<Specimen label="Disabled" class="items-stretch!">
			<InputGroup.Root data-disabled="true">
				<InputGroup.Addon><SearchIcon /></InputGroup.Addon>
				<InputGroup.Input aria-label="Search, disabled" value="smp" disabled />
			</InputGroup.Root>
		</Specimen>
		<Specimen label="With a row above and below" class="items-stretch!">
			<InputGroup.Root>
				<InputGroup.Addon align="block-start">
					<InputGroup.Text>To everyone online</InputGroup.Text>
				</InputGroup.Addon>
				<InputGroup.Textarea aria-label="Broadcast" placeholder="Restarting in five minutes" />
				<InputGroup.Addon align="block-end">
					<InputGroup.Button size="sm" variant="secondary">Send</InputGroup.Button>
				</InputGroup.Addon>
			</InputGroup.Root>
		</Specimen>
		<Specimen label="Several lines" class="items-stretch!">
			<InputGroup.Root>
				<InputGroup.Textarea aria-label="Message to players" placeholder="Message to players" />
			</InputGroup.Root>
		</Specimen>
	</Group>

	<Group title="Select" note="Open the first one to see the menu and the selected item.">
		<Specimen label="Default">
			<Select.Root type="single" bind:value={template}>
				<Select.Trigger class="w-52" aria-label="Template">{templateLabel}</Select.Trigger>
				<Select.Content>
					{#each templates as item (item.value)}
						<Select.Item value={item.value} label={item.label}>{item.label}</Select.Item>
					{/each}
				</Select.Content>
			</Select.Root>
		</Specimen>
		<Specimen label="Placeholder">
			<Select.Root type="single" bind:value={emptyTemplate}>
				<Select.Trigger class="w-52" aria-label="Template, none chosen" data-placeholder="">
					Choose a template
				</Select.Trigger>
				<Select.Content>
					{#each templates as item (item.value)}
						<Select.Item value={item.value} label={item.label}>{item.label}</Select.Item>
					{/each}
				</Select.Content>
			</Select.Root>
		</Specimen>
		{#each [{ label: 'Hover', class: 'border-border-strong' }, { label: 'Focus', class: focusRing }] as held (held.label)}
			<Specimen label={held.label} forced>
				<Select.Root type="single" value="rust">
					<Select.Trigger class={['w-52', held.class]} aria-label="Template, {held.label}">
						Rust
					</Select.Trigger>
					<Select.Content>
						<Select.Item value="rust" label="Rust">Rust</Select.Item>
					</Select.Content>
				</Select.Root>
			</Specimen>
		{/each}
		<Specimen label="Small, with a disabled item">
			<Select.Root type="single" value="rust">
				<Select.Trigger size="sm" class="w-52" aria-label="Template, small">Rust</Select.Trigger>
				<Select.Content>
					<Select.Item value="rust" label="Rust">Rust</Select.Item>
					<Select.Item value="ark" label="Ark" disabled>Ark</Select.Item>
				</Select.Content>
			</Select.Root>
		</Specimen>
		<Specimen label="Grouped">
			<Select.Root type="single" value="stable">
				<Select.Trigger class="w-52" aria-label="Release channel">Stable</Select.Trigger>
				<Select.Content>
					<Select.Group>
						<Select.GroupHeading>Recommended</Select.GroupHeading>
						<Select.Item value="stable" label="Stable">Stable</Select.Item>
					</Select.Group>
					<Select.Separator />
					<Select.Group>
						<Select.GroupHeading>For testing</Select.GroupHeading>
						<Select.Item value="beta" label="Beta">Beta</Select.Item>
					</Select.Group>
				</Select.Content>
			</Select.Root>
		</Specimen>
		<Specimen label="Invalid">
			<Select.Root type="single" value="rust">
				<Select.Trigger class="w-52" aria-label="Template, invalid" aria-invalid="true">
					Rust
				</Select.Trigger>
				<Select.Content>
					<Select.Item value="rust" label="Rust">Rust</Select.Item>
				</Select.Content>
			</Select.Root>
		</Specimen>
		<Specimen label="Disabled">
			<Select.Root type="single" value="rust" disabled>
				<Select.Trigger class="w-52" aria-label="Template, disabled">Rust</Select.Trigger>
				<Select.Content>
					<Select.Item value="rust" label="Rust">Rust</Select.Item>
				</Select.Content>
			</Select.Root>
		</Specimen>
	</Group>

	<Group title="Checkbox" class="gap-x-6!">
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c1" />
			<Label for="{uid}-c1">Unchecked</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c2" checked />
			<Label for="{uid}-c2">Checked</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c3" indeterminate />
			<Label for="{uid}-c3">Some selected</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c4" class={focusRing} />
			<Label for="{uid}-c4">Focus (static)</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c5" aria-invalid="true" />
			<Label for="{uid}-c5">Invalid</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c6" checked disabled />
			<Label for="{uid}-c6">Disabled</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c7" disabled />
			<Label for="{uid}-c7">Unchecked, disabled</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Checkbox id="{uid}-c8" class="border-text-secondary" />
			<Label for="{uid}-c8">Hover (static)</Label>
		</div>
	</Group>

	<Group title="Radio group">
		<RadioGroup.Root
			bind:value={restart}
			aria-label="Restart policy"
			class="flex flex-wrap gap-x-6 gap-y-3"
		>
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r1" value="crash" />
				<Label for="{uid}-r1">Restart after a crash</Label>
			</div>
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r2" value="always" />
				<Label for="{uid}-r2">Always restart</Label>
			</div>
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r3" value="never" disabled />
				<Label for="{uid}-r3">Never (disabled)</Label>
			</div>
		</RadioGroup.Root>
		<RadioGroup.Root value="kept" aria-label="Radio states" class="flex flex-wrap gap-x-6 gap-y-3">
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r4" value="hover" class="border-text-secondary" />
				<Label for="{uid}-r4">Hover (static)</Label>
			</div>
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r5" value="focus" class={focusRing} />
				<Label for="{uid}-r5">Focus (static)</Label>
			</div>
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r6" value="invalid" aria-invalid="true" />
				<Label for="{uid}-r6">Invalid</Label>
			</div>
			<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
				<RadioGroup.Item id="{uid}-r7" value="kept" disabled />
				<Label for="{uid}-r7">Chosen, disabled</Label>
			</div>
		</RadioGroup.Root>
	</Group>

	<Group title="Switch" class="gap-x-6!">
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s1" />
			<Label for="{uid}-s1">Off</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s2" checked />
			<Label for="{uid}-s2">On</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s3" checked class={focusRing} />
			<Label for="{uid}-s3">Focus (static)</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s4" checked disabled />
			<Label for="{uid}-s4">Disabled</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s5" size="sm" checked />
			<Label for="{uid}-s5">Small</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s6" disabled />
			<Label for="{uid}-s6">Off, disabled</Label>
		</div>
		<div class="flex min-h-8 items-center gap-2 pointer-coarse:min-h-11">
			<Switch id="{uid}-s7" aria-invalid="true" />
			<Label for="{uid}-s7">Invalid</Label>
		</div>
	</Group>
</Section>

<Section
	id="toggles"
	title="Toggles and tabs"
	description="The selected option takes the selected background. Line tabs mark the current page with a copper underline."
>
	<Group title="Toggle">
		<Specimen label="Off"><Toggle aria-label="Italic"><ItalicIcon /></Toggle></Specimen>
		<Specimen label="On"><Toggle aria-label="Bold" pressed><BoldIcon /></Toggle></Specimen>
		<Specimen label="Outline, on">
			<Toggle variant="outline" pressed>Auto-scroll</Toggle>
		</Specimen>
		<Specimen label="Disabled">
			<Toggle aria-label="Underline" disabled><UnderlineIcon /></Toggle>
		</Specimen>
		<Specimen label="On, disabled">
			<Toggle aria-label="Bold, disabled" pressed disabled><BoldIcon /></Toggle>
		</Specimen>
		<Specimen label="Outline, off"><Toggle variant="outline">Auto-scroll</Toggle></Specimen>
		<Specimen label="Hover" forced>
			<Toggle aria-label="Italic, hover" class="bg-raised text-text"><ItalicIcon /></Toggle>
		</Specimen>
		<Specimen label="Focus" forced>
			<Toggle aria-label="Italic, focus" class={focusRing}><ItalicIcon /></Toggle>
		</Specimen>
		<Specimen label="Invalid">
			<Toggle variant="outline" aria-invalid="true">Auto-scroll</Toggle>
		</Specimen>
		<Specimen label="sm"><Toggle variant="outline" size="sm">Auto-scroll</Toggle></Specimen>
		<Specimen label="lg"><Toggle variant="outline" size="lg">Auto-scroll</Toggle></Specimen>
	</Group>

	<Group title="Toggle group">
		<Specimen label="Single">
			<ToggleGroup.Root type="single" bind:value={view} variant="outline" aria-label="View">
				<ToggleGroup.Item value="list" aria-label="List"><ListIcon /></ToggleGroup.Item>
				<ToggleGroup.Item value="grid" aria-label="Grid"><LayoutGridIcon /></ToggleGroup.Item>
			</ToggleGroup.Root>
		</Specimen>
		<Specimen label="Multiple">
			<ToggleGroup.Root type="multiple" bind:value={formats} variant="outline" aria-label="Format">
				<ToggleGroup.Item value="bold" aria-label="Bold"><BoldIcon /></ToggleGroup.Item>
				<ToggleGroup.Item value="italic" aria-label="Italic"><ItalicIcon /></ToggleGroup.Item>
				<ToggleGroup.Item value="underline" aria-label="Underline">
					<UnderlineIcon />
				</ToggleGroup.Item>
			</ToggleGroup.Root>
		</Specimen>
		<Specimen label="Without outlines, spaced">
			<ToggleGroup.Root type="single" value="list" spacing={1} aria-label="View, plain">
				<ToggleGroup.Item value="list" aria-label="List, plain"><ListIcon /></ToggleGroup.Item>
				<ToggleGroup.Item value="grid" aria-label="Grid, plain">
					<LayoutGridIcon />
				</ToggleGroup.Item>
			</ToggleGroup.Root>
		</Specimen>
		<Specimen label="Vertical">
			<ToggleGroup.Root
				type="single"
				value="list"
				variant="outline"
				orientation="vertical"
				aria-label="View, vertical"
			>
				<ToggleGroup.Item value="list" aria-label="List, vertical"><ListIcon /></ToggleGroup.Item>
				<ToggleGroup.Item value="grid" aria-label="Grid, vertical">
					<LayoutGridIcon />
				</ToggleGroup.Item>
			</ToggleGroup.Root>
		</Specimen>
		<Specimen label="Disabled">
			<ToggleGroup.Root
				type="single"
				value="list"
				variant="outline"
				disabled
				aria-label="View, disabled"
			>
				<ToggleGroup.Item value="list" aria-label="List, disabled"><ListIcon /></ToggleGroup.Item>
				<ToggleGroup.Item value="grid" aria-label="Grid, disabled">
					<LayoutGridIcon />
				</ToggleGroup.Item>
			</ToggleGroup.Root>
		</Specimen>
	</Group>

	<Group title="Tabs" class="flex-col! items-stretch! gap-y-6">
		<Tabs.Root value="hour">
			<Tabs.List aria-label="Time range">
				<Tabs.Trigger value="hour">1 hour</Tabs.Trigger>
				<Tabs.Trigger value="day">24 hours</Tabs.Trigger>
				<Tabs.Trigger value="week">7 days</Tabs.Trigger>
				<Tabs.Trigger value="month" disabled>30 days</Tabs.Trigger>
			</Tabs.List>
			<Tabs.Content value="hour" class="text-[13px] text-text-secondary">
				Segmented tabs switch a view in place, such as the range of a graph.
			</Tabs.Content>
			<Tabs.Content value="day" class="text-[13px] text-text-secondary">
				The last 24 hours.
			</Tabs.Content>
			<Tabs.Content value="week" class="text-[13px] text-text-secondary">
				The last 7 days.
			</Tabs.Content>
		</Tabs.Root>
		<Tabs.Root value="general">
			<Tabs.List variant="line" aria-label="Settings">
				<Tabs.Trigger value="general">General</Tabs.Trigger>
				<Tabs.Trigger value="startup">Startup</Tabs.Trigger>
				<Tabs.Trigger value="network">Network</Tabs.Trigger>
			</Tabs.List>
			<Tabs.Content value="general" class="text-[13px] text-text-secondary">
				Line tabs split one page into parts, such as the sections of a server's settings.
			</Tabs.Content>
			<Tabs.Content value="startup" class="text-[13px] text-text-secondary">
				The command and variables the server starts with.
			</Tabs.Content>
			<Tabs.Content value="network" class="text-[13px] text-text-secondary">
				The addresses and ports the server listens on.
			</Tabs.Content>
		</Tabs.Root>
		{#each ['default', 'line'] as const as variant (variant)}
			<Tabs.Root value="general" orientation="vertical">
				<Tabs.List {variant} aria-label="Vertical, {variant}">
					<Tabs.Trigger value="general">General</Tabs.Trigger>
					<Tabs.Trigger value="hover" class="text-text">Hover (static)</Tabs.Trigger>
					<Tabs.Trigger value="focus" class={focusRing}>Focus (static)</Tabs.Trigger>
					<Tabs.Trigger value="off" disabled>Disabled</Tabs.Trigger>
				</Tabs.List>
				<Tabs.Content value="general" class="text-[13px] text-text-secondary">
					The same tabs, stacked.
				</Tabs.Content>
				<Tabs.Content value="hover" class="text-[13px] text-text-secondary">Hover.</Tabs.Content>
				<Tabs.Content value="focus" class="text-[13px] text-text-secondary">Focus.</Tabs.Content>
			</Tabs.Root>
		{/each}
	</Group>
</Section>
