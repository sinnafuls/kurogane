<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import FolderIcon from '@lucide/svelte/icons/folder';
	import PlayIcon from '@lucide/svelte/icons/play';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import RotateCwIcon from '@lucide/svelte/icons/rotate-cw';
	import ServerIcon from '@lucide/svelte/icons/server';
	import SettingsIcon from '@lucide/svelte/icons/settings';
	import TerminalIcon from '@lucide/svelte/icons/terminal';
	import TrashIcon from '@lucide/svelte/icons/trash-2';
	import UsersIcon from '@lucide/svelte/icons/users';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
	import * as Command from '#lib/components/ui/command/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Kbd } from '#lib/components/ui/kbd/index.js';
	import * as Popover from '#lib/components/ui/popover/index.js';
	import * as Sheet from '#lib/components/ui/sheet/index.js';
	import * as Tooltip from '#lib/components/ui/tooltip/index.js';
	import Group from './group.svelte';
	import { servers } from './sample.js';
	import Section from './section.svelte';

	/** Shared with the shell's search box, which opens the same palette. */
	let { paletteOpen = $bindable(false) }: { paletteOpen?: boolean } = $props();

	const uid = $props.id();

	const pages = [
		{ label: 'Console', icon: TerminalIcon },
		{ label: 'Files', icon: FolderIcon },
		{ label: 'Users', icon: UsersIcon },
		{ label: 'Settings', icon: SettingsIcon }
	];

	let renameOpen = $state(false);
	let deleteOpen = $state(false);
	let typedName = $state('');
	let showOffline = $state(true);
	let sort = $state('name');
</script>

{#snippet paletteItems()}
	<Command.Group heading="Servers">
		{#each servers.slice(0, 3) as server (server.name)}
			<Command.Item value={server.name} onSelect={() => (paletteOpen = false)}>
				<ServerIcon class="text-text-secondary" />
				{server.name}
				<Command.Shortcut class="font-mono">{server.node}</Command.Shortcut>
			</Command.Item>
		{/each}
	</Command.Group>
	<Command.Group heading="Go to">
		{#each pages as page (page.label)}
			<Command.Item value={page.label} onSelect={() => (paletteOpen = false)}>
				<page.icon class="text-text-secondary" />
				{page.label}
			</Command.Item>
		{/each}
	</Command.Group>
	<Command.Separator />
	<Command.Group heading="Actions">
		<Command.Item value="New server" onSelect={() => (paletteOpen = false)}>
			<PlusIcon class="text-text-secondary" />
			New server
		</Command.Item>
		<Command.Item value="Restart survival-smp" onSelect={() => (paletteOpen = false)}>
			<RotateCwIcon class="text-text-secondary" />
			Restart survival-smp
		</Command.Item>
	</Command.Group>
{/snippet}

<Section
	id="overlays"
	title="Menus and dialogs"
	description="Floating layers are the only things with a shadow. They fade in over 150 ms, a sheet also slides a short way from its edge, and the overlay dims the page without blurring it."
>
	<Group
		title="Dialog"
		note="Focus moves into the dialog and returns to the button when it closes."
	>
		<Dialog.Root bind:open={renameOpen}>
			<Dialog.Trigger class={buttonVariants({ variant: 'secondary' })}>
				Rename server
			</Dialog.Trigger>
			<Dialog.Content>
				<Dialog.Header>
					<Dialog.Title>Rename server</Dialog.Title>
					<Dialog.Description>
						The name is shown in the panel only. The address does not change.
					</Dialog.Description>
				</Dialog.Header>
				<Field.Field>
					<Field.Label for="{uid}-rename">Server name</Field.Label>
					<Input id="{uid}-rename" value="survival-smp" />
				</Field.Field>
				<Dialog.Footer>
					<Button variant="outline" onclick={() => (renameOpen = false)}>Cancel</Button>
					<Button onclick={() => (renameOpen = false)}>Save</Button>
				</Dialog.Footer>
			</Dialog.Content>
		</Dialog.Root>

		<AlertDialog.Root bind:open={deleteOpen} onOpenChange={() => (typedName = '')}>
			<AlertDialog.Trigger class={buttonVariants({ variant: 'destructive' })}>
				<TrashIcon data-icon="inline-start" />Delete server
			</AlertDialog.Trigger>
			<AlertDialog.Content>
				<AlertDialog.Header>
					<AlertDialog.Media><TrashIcon /></AlertDialog.Media>
					<AlertDialog.Title>Delete survival-smp?</AlertDialog.Title>
					<AlertDialog.Description>
						This deletes the server, its files and its backups. It cannot be undone.
					</AlertDialog.Description>
				</AlertDialog.Header>
				<Field.Field>
					<Field.Label for="{uid}-delete">Type survival-smp to confirm</Field.Label>
					<Input id="{uid}-delete" bind:value={typedName} autocomplete="off" spellcheck={false} />
				</Field.Field>
				<AlertDialog.Footer>
					<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
					<AlertDialog.Action
						variant="destructive"
						disabled={typedName !== 'survival-smp'}
						onclick={() => (deleteOpen = false)}
					>
						Delete server
					</AlertDialog.Action>
				</AlertDialog.Footer>
			</AlertDialog.Content>
		</AlertDialog.Root>

		<AlertDialog.Root>
			<AlertDialog.Trigger class={buttonVariants({ variant: 'secondary' })}>
				Small alert
			</AlertDialog.Trigger>
			<AlertDialog.Content size="sm">
				<AlertDialog.Header>
					<AlertDialog.Title>Discard changes?</AlertDialog.Title>
					<AlertDialog.Description>The file has not been saved.</AlertDialog.Description>
				</AlertDialog.Header>
				<AlertDialog.Footer>
					<AlertDialog.Cancel>Keep editing</AlertDialog.Cancel>
					<AlertDialog.Action>Discard</AlertDialog.Action>
				</AlertDialog.Footer>
			</AlertDialog.Content>
		</AlertDialog.Root>
	</Group>

	<Group title="Sheet, popover and tooltip">
		{#each ['left', 'top', 'bottom'] as const as side (side)}
			<Sheet.Root>
				<Sheet.Trigger class={buttonVariants({ variant: 'secondary' })}>
					Sheet, {side}
				</Sheet.Trigger>
				<Sheet.Content {side}>
					<Sheet.Header>
						<Sheet.Title>Sheet, {side}</Sheet.Title>
						<Sheet.Description>It slides in from the {side}.</Sheet.Description>
					</Sheet.Header>
				</Sheet.Content>
			</Sheet.Root>
		{/each}
		<Sheet.Root>
			<Sheet.Trigger class={buttonVariants({ variant: 'secondary' })}>Open sheet</Sheet.Trigger>
			<Sheet.Content>
				<Sheet.Header>
					<Sheet.Title>Backup details</Sheet.Title>
					<Sheet.Description>survival-smp, taken last night at 03:00.</Sheet.Description>
				</Sheet.Header>
				<dl class="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 px-4 text-[13px]">
					<dt class="text-text-secondary">Size</dt>
					<dd class="font-mono">412 MB</dd>
					<dt class="text-text-secondary">Files</dt>
					<dd class="font-mono">1,284</dd>
				</dl>
				<Sheet.Footer>
					<Sheet.Close class={buttonVariants({ variant: 'outline' })}>Close</Sheet.Close>
				</Sheet.Footer>
			</Sheet.Content>
		</Sheet.Root>

		<Popover.Root>
			<Popover.Trigger class={buttonVariants({ variant: 'secondary' })}>
				Open popover
			</Popover.Trigger>
			<Popover.Content align="start">
				<Popover.Header>
					<Popover.Title>Memory limit</Popover.Title>
					<Popover.Description>
						The server is stopped when it uses more than this. Leave some room for the system.
					</Popover.Description>
				</Popover.Header>
			</Popover.Content>
		</Popover.Root>

		<Tooltip.Root>
			<Tooltip.Trigger
				class={buttonVariants({ variant: 'ghost', size: 'icon' })}
				aria-label="Copy address"
			>
				<CopyIcon />
			</Tooltip.Trigger>
			<Tooltip.Content>Copy address</Tooltip.Content>
		</Tooltip.Root>
		<Tooltip.Root>
			<Tooltip.Trigger class={buttonVariants({ variant: 'ghost' })}>
				With a shortcut
			</Tooltip.Trigger>
			<Tooltip.Content>Search <Kbd>Ctrl K</Kbd></Tooltip.Content>
		</Tooltip.Root>
		<span class="self-center text-xs text-text-tertiary">
			Hover or focus the icon button for its tooltip.
		</span>
	</Group>

	<Group title="Dropdown menu" note="Arrow keys move, Enter chooses, Escape closes.">
		<DropdownMenu.Root>
			<DropdownMenu.Trigger class={buttonVariants({ variant: 'secondary' })}>
				Server actions
			</DropdownMenu.Trigger>
			<DropdownMenu.Content align="start" class="min-w-52">
				<DropdownMenu.Label>survival-smp</DropdownMenu.Label>
				<DropdownMenu.Item>
					<PlayIcon />Start
					<DropdownMenu.Shortcut>S</DropdownMenu.Shortcut>
				</DropdownMenu.Item>
				<DropdownMenu.Item>
					<RotateCwIcon />Restart
					<DropdownMenu.Shortcut>R</DropdownMenu.Shortcut>
				</DropdownMenu.Item>
				<DropdownMenu.Item disabled><CopyIcon />Duplicate</DropdownMenu.Item>
				<DropdownMenu.Sub>
					<DropdownMenu.SubTrigger>Move to node</DropdownMenu.SubTrigger>
					<DropdownMenu.SubContent>
						<DropdownMenu.Item>london-01</DropdownMenu.Item>
						<DropdownMenu.Item>home-lab</DropdownMenu.Item>
					</DropdownMenu.SubContent>
				</DropdownMenu.Sub>
				<DropdownMenu.Separator />
				<DropdownMenu.CheckboxItem bind:checked={showOffline}>
					Show offline servers
				</DropdownMenu.CheckboxItem>
				<DropdownMenu.CheckboxItem checked disabled>Show my servers</DropdownMenu.CheckboxItem>
				<DropdownMenu.Separator />
				<DropdownMenu.Label>Sort by</DropdownMenu.Label>
				<DropdownMenu.RadioGroup bind:value={sort}>
					<DropdownMenu.RadioItem value="name">Name</DropdownMenu.RadioItem>
					<DropdownMenu.RadioItem value="status">Status</DropdownMenu.RadioItem>
					<DropdownMenu.RadioItem value="node" disabled>Node</DropdownMenu.RadioItem>
				</DropdownMenu.RadioGroup>
				<DropdownMenu.Separator />
				<DropdownMenu.Item variant="destructive"><TrashIcon />Delete server</DropdownMenu.Item>
			</DropdownMenu.Content>
		</DropdownMenu.Root>
	</Group>

	<Group
		title="Command palette"
		note="The same list is drawn open below. It also opens from the search box in the top bar and with Ctrl K."
		class="flex-col! items-stretch!"
	>
		<div>
			<Button variant="secondary" onclick={() => (paletteOpen = true)}>Open palette</Button>
		</div>
		<!-- Without this the list scrolls its first item into view and drags the page down with it. -->
		<Command.Root disableInitialScroll class="h-auto max-w-[600px] border border-border-strong">
			<Command.Input aria-label="Search, inline sample" placeholder="Search or run a command" />
			<Command.List>{@render paletteItems()}</Command.List>
			<Command.Empty>Nothing matches. Try a server name or an action.</Command.Empty>
		</Command.Root>
		<div class="flex flex-wrap items-start gap-4">
			<Command.Root disableInitialScroll class="h-auto max-w-[290px] border border-border-strong">
				<Command.Input aria-label="Search, no match" value="nothing like this" />
				<Command.List>
					<Command.Item value="Console">Console</Command.Item>
				</Command.List>
				<Command.Empty>Nothing matches. Try a server name or an action.</Command.Empty>
			</Command.Root>
			<Command.Root disableInitialScroll class="h-auto max-w-[290px] border border-border-strong">
				<Command.Input aria-label="Search, item states" placeholder="Item states" />
				<Command.Loading
					aria-label="Loading more"
					class="px-3 py-2 text-[13px] text-text-secondary"
				>
					Loading more
				</Command.Loading>
				<Command.List>
					<Command.Item value="Selected">Selected</Command.Item>
					<Command.LinkItem value="Link" href="#overlays">Link</Command.LinkItem>
					<Command.Item value="Checked" data-checked="true">Checked</Command.Item>
					<Command.Item value="Disabled" disabled>Disabled</Command.Item>
				</Command.List>
			</Command.Root>
		</div>
	</Group>
</Section>

<Command.Dialog bind:open={paletteOpen}>
	<Command.Input placeholder="Search or run a command" />
	<Command.List>{@render paletteItems()}</Command.List>
	<Command.Empty>Nothing matches. Try a server name or an action.</Command.Empty>
</Command.Dialog>
