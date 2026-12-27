<script lang="ts">
	import CircleAlertIcon from '@lucide/svelte/icons/circle-alert';
	import InfoIcon from '@lucide/svelte/icons/info';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import ServerIcon from '@lucide/svelte/icons/server';
	import { toast } from 'svelte-sonner';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import Meter from '#lib/components/app/meter.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as Avatar from '#lib/components/ui/avatar/index.js';
	import { Badge } from '#lib/components/ui/badge/index.js';
	import * as Breadcrumb from '#lib/components/ui/breadcrumb/index.js';
	import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
	import * as Collapsible from '#lib/components/ui/collapsible/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Kbd } from '#lib/components/ui/kbd/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { Separator } from '#lib/components/ui/separator/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
	import Group from './group.svelte';
	import { focusRing, states } from './sample.js';
	import Section from './section.svelte';
	import ServersTable from './servers-table.svelte';
	import Specimen from './specimen.svelte';

	const meters = [
		{ label: 'Idle', value: 0 },
		{ label: 'Half', value: 52 },
		{ label: 'Near the limit', value: 86 },
		{ label: 'Full', value: 100 }
	];

	const picture =
		"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'%3E%3Cpath fill='gray' d='M0 0h8v8H0z'/%3E%3C/svg%3E";

	// Toasts go to the page's own toaster, so they show once even beside the app's toaster.
	const toasterId = 'design';
</script>

<Section
	id="status"
	title="Status and data"
	description="Status is the only place green, amber and red appear. Numbers people came to read are in mono with tabular figures."
>
	<Group title="Status pill" note="One pill for every state a server can be in.">
		{#each states as state (state)}
			<StatusPill {state} />
		{/each}
	</Group>

	<Group title="Badge">
		<Badge>Default</Badge>
		<Badge variant="secondary">Admin</Badge>
		<Badge variant="outline">v1.21.4</Badge>
		<Badge variant="destructive">Expired</Badge>
		<Badge variant="ghost">Ghost</Badge>
		<Badge variant="link">Link</Badge>
		<Badge variant="outline" href="#status">Outline, as a link</Badge>
		<Badge variant="outline" class={focusRing}>Focus (static)</Badge>
	</Group>

	<Group title="Element tile" note="Only for the logo, node cards and template icons.">
		<Specimen label="Logo, 32"><ElementTile symbol="Fe" number={26} size={32} accent /></Specimen>
		<Specimen label="36"><ElementTile symbol="Mc" /></Specimen>
		<Specimen label="40"><ElementTile symbol="Ru" size={40} /></Specimen>
		<Specimen label="44, numbered"><ElementTile symbol="Vh" number={3} size={44} /></Specimen>
	</Group>

	<Group
		title="Meter"
		note="The bar turns amber from 80 % of the limit."
		class="grid! items-start! gap-x-6 sm:grid-cols-2 xl:grid-cols-4"
	>
		{#each meters as meter (meter.label)}
			<div class="flex flex-col gap-1.5">
				<span class="flex justify-between text-xs text-text-secondary">
					{meter.label}
					<span class="font-mono">{meter.value}%</span>
				</span>
				<Meter value={meter.value} max={100} label="{meter.label} sample" />
			</div>
		{/each}
	</Group>

	<Group title="Progress" class="flex-col! items-stretch!">
		<div class="flex max-w-sm flex-col gap-1.5">
			<span class="flex justify-between text-xs text-text-secondary">
				Installing Paper 1.21.4
				<span class="font-mono">62%</span>
			</span>
			<Progress value={62} aria-label="Install progress" />
		</div>
		{#each [{ label: 'Waiting', value: 0 }, { label: 'Finished', value: 100 }] as sample (sample.label)}
			<div class="flex max-w-sm flex-col gap-1.5">
				<span class="flex justify-between text-xs text-text-secondary">
					{sample.label}
					<span class="font-mono">{sample.value}%</span>
				</span>
				<Progress value={sample.value} aria-label="{sample.label} sample" />
			</div>
		{/each}
	</Group>

	<Group title="Small pieces" class="items-center! gap-x-8!">
		<Specimen label="Key caps">
			<span class="flex gap-1"><Kbd>Ctrl K</Kbd><Kbd>Esc</Kbd><Kbd>/</Kbd></span>
		</Specimen>
		<Specimen label="Avatar">
			<span class="flex items-center gap-2">
				<Avatar.Root size="sm"><Avatar.Fallback>A</Avatar.Fallback></Avatar.Root>
				<Avatar.Root><Avatar.Fallback>A</Avatar.Fallback></Avatar.Root>
				<Avatar.Root size="lg"><Avatar.Fallback>A</Avatar.Fallback></Avatar.Root>
			</span>
		</Specimen>
		<Specimen label="Avatar with a picture and a badge">
			<Avatar.Root>
				<Avatar.Image src={picture} alt="" />
				<Avatar.Fallback>A</Avatar.Fallback>
				<Avatar.Badge />
			</Avatar.Root>
		</Specimen>
		<Specimen label="Badge, small and large">
			<span class="flex items-center gap-2">
				<Avatar.Root size="sm"><Avatar.Fallback>A</Avatar.Fallback><Avatar.Badge /></Avatar.Root>
				<Avatar.Root size="lg"><Avatar.Fallback>A</Avatar.Fallback><Avatar.Badge /></Avatar.Root>
			</span>
		</Specimen>
		<Specimen label="Avatar group">
			<Avatar.Group>
				<Avatar.Root><Avatar.Fallback>A</Avatar.Fallback></Avatar.Root>
				<Avatar.Root><Avatar.Fallback>B</Avatar.Fallback></Avatar.Root>
				<Avatar.GroupCount>+3</Avatar.GroupCount>
			</Avatar.Group>
		</Specimen>
		<Specimen label="Separator">
			<span class="flex h-5 items-center gap-3 text-[13px] text-text-secondary">
				tokyo-1
				<Separator orientation="vertical" />
				4 servers
			</span>
		</Specimen>
		<Specimen label="Separator, horizontal"><Separator class="w-24" /></Specimen>
		<Specimen label="Breadcrumb link, hover and focus" forced>
			<span class="flex gap-4 text-sm">
				<Breadcrumb.Link href="#status" class="text-text">Servers</Breadcrumb.Link>
				<Breadcrumb.Link href="#status" class={['text-text-secondary', focusRing]}>
					Servers
				</Breadcrumb.Link>
			</span>
		</Specimen>
		<Specimen label="Breadcrumb">
			<Breadcrumb.Root aria-label="Breadcrumb sample">
				<Breadcrumb.List>
					<Breadcrumb.Item>
						<Breadcrumb.Link href="#status">Servers</Breadcrumb.Link>
					</Breadcrumb.Item>
					<Breadcrumb.Separator class="text-text-tertiary">/</Breadcrumb.Separator>
					<Breadcrumb.Item><Breadcrumb.Ellipsis /></Breadcrumb.Item>
					<Breadcrumb.Separator class="text-text-tertiary">/</Breadcrumb.Separator>
					<Breadcrumb.Item><Breadcrumb.Page>survival-smp</Breadcrumb.Page></Breadcrumb.Item>
				</Breadcrumb.List>
			</Breadcrumb.Root>
		</Specimen>
	</Group>

	<Group title="Collapsible" class="flex-col! items-start!">
		<Collapsible.Root class="flex flex-col items-start gap-2">
			<Collapsible.Trigger class={buttonVariants({ variant: 'secondary' })}>
				Advanced settings
			</Collapsible.Trigger>
			<Collapsible.Content class="text-[13px] text-text-secondary">
				Most servers never need these.
			</Collapsible.Content>
		</Collapsible.Root>
		<Collapsible.Root open class="flex flex-col items-start gap-2">
			<Collapsible.Trigger class={buttonVariants({ variant: 'secondary' })}>
				Advanced settings, open
			</Collapsible.Trigger>
			<Collapsible.Content class="text-[13px] text-text-secondary">
				Shown until the button is pressed again.
			</Collapsible.Content>
		</Collapsible.Root>
	</Group>

	<Group title="Page header" class="flex-col! items-stretch!">
		<PageHeader title="Servers" description="Game servers you can manage.">
			{#snippet actions()}
				<Button><PlusIcon data-icon="inline-start" />New server</Button>
			{/snippet}
		</PageHeader>
		<PageHeader title="Audit log" description="Without actions." />
	</Group>
</Section>

<Section
	id="table"
	title="Table"
	description="Rows are separated by subtle lines and lift on hover. A table scrolls inside its own frame on narrow screens; the page never scrolls sideways."
>
	<Group
		title="With data"
		note="The second row is drawn as selected. Hover a row to see the hover fill."
		class="flex-col! items-stretch!"
	>
		<ServersTable selected="creative-build" />
	</Group>

	<Group title="With a footer and a caption" class="flex-col! items-stretch!">
		<Table.Root>
			<Table.Caption>Backups of survival-smp</Table.Caption>
			<Table.Header>
				<Table.Row>
					<Table.Head>Taken</Table.Head>
					<Table.Head class="text-right">Size</Table.Head>
				</Table.Row>
			</Table.Header>
			<Table.Body>
				<Table.Row>
					<Table.Cell>Last night, 03:00</Table.Cell>
					<Table.Cell class="text-right font-mono text-[13px]">412 MB</Table.Cell>
				</Table.Row>
				<Table.Row class="bg-raised">
					<Table.Cell>The night before, 03:00 (hover, static)</Table.Cell>
					<Table.Cell class="text-right font-mono text-[13px]">409 MB</Table.Cell>
				</Table.Row>
			</Table.Body>
			<Table.Footer>
				<Table.Row>
					<Table.Cell>Total</Table.Cell>
					<Table.Cell class="text-right font-mono text-[13px]">821 MB</Table.Cell>
				</Table.Row>
			</Table.Footer>
		</Table.Root>
	</Group>

	<Group title="Loading" class="flex-col! items-stretch!">
		<Table.Root aria-busy="true">
			<Table.Header>
				<Table.Row>
					<Table.Head>Name</Table.Head>
					<Table.Head>Status</Table.Head>
					<Table.Head>Address</Table.Head>
				</Table.Row>
			</Table.Header>
			<Table.Body>
				{#each [0, 1, 2] as row (row)}
					<Table.Row class="hover:bg-transparent">
						<Table.Cell>
							<div class="flex items-center gap-3">
								<Skeleton class="size-9 rounded-lg" />
								<div class="flex flex-col gap-1.5">
									<Skeleton class="h-3.5 w-28" />
									<Skeleton class="h-3 w-20" />
								</div>
							</div>
						</Table.Cell>
						<Table.Cell><Skeleton class="h-6 w-20 rounded-full" /></Table.Cell>
						<Table.Cell><Skeleton class="h-3.5 w-36" /></Table.Cell>
					</Table.Row>
				{/each}
			</Table.Body>
		</Table.Root>
	</Group>
</Section>

<Section
	id="feedback"
	title="Feedback"
	description="An empty view says what belongs there and how to add the first item. An error says what went wrong and what to do, next to the thing that failed."
>
	<Group title="Empty" class="flex-col! items-stretch!">
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><ServerIcon /></Empty.Media>
				<Empty.Title>No servers yet</Empty.Title>
				<Empty.Description>
					A server runs one game on one of your nodes. Create the first one to get started.
				</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				<Button><PlusIcon data-icon="inline-start" />New server</Button>
			</Empty.Content>
		</Empty.Root>
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media><ServerIcon /></Empty.Media>
				<Empty.Title>No servers match</Empty.Title>
				<Empty.Description>With a plain icon and no action.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	</Group>

	<Group title="Alert" class="flex-col! items-stretch!">
		<Alert.Root variant="destructive">
			<CircleAlertIcon />
			<Alert.Title>Could not load the servers</Alert.Title>
			<Alert.Description>
				The panel did not answer. Check your connection, then try again.
			</Alert.Description>
			<Alert.Action><Button variant="outline" size="sm">Try again</Button></Alert.Action>
		</Alert.Root>
		<Alert.Root>
			<InfoIcon />
			<Alert.Title>Backups run every night at 03:00</Alert.Title>
			<Alert.Description>The last seven are kept. Older ones are deleted.</Alert.Description>
		</Alert.Root>
	</Group>

	<Group title="Skeleton" class="flex-col! items-stretch!">
		<div class="flex max-w-sm flex-col gap-2" aria-hidden="true">
			<Skeleton class="h-4 w-40" />
			<Skeleton class="h-3.5 w-full" />
			<Skeleton class="h-3.5 w-4/5" />
		</div>
	</Group>

	<Group title="Toast" note="Short confirmations of something the person just did.">
		<Button variant="secondary" onclick={() => toast('Server started', { toasterId })}>
			Plain
		</Button>
		<Button
			variant="secondary"
			onclick={() =>
				toast.success('Backup created', { description: 'survival-smp, 412 MB', toasterId })}
		>
			Success
		</Button>
		<Button
			variant="secondary"
			onclick={() =>
				toast.error('Could not stop the server', {
					description: 'The node did not answer. Try again.',
					toasterId
				})}
		>
			Error
		</Button>
		<Button
			variant="secondary"
			onclick={() => toast.warning('The disk is almost full', { toasterId })}
		>
			Warning
		</Button>
		<Button variant="secondary" onclick={() => toast.info('An update is available', { toasterId })}>
			Info
		</Button>
		<Button
			variant="secondary"
			onclick={() => toast.loading('Creating the backup', { toasterId, duration: 4000 })}
		>
			Loading
		</Button>
	</Group>
</Section>
