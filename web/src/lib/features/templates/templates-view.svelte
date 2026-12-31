<!--
	The templates screen of design 20: heading, filter, and the templates as a table or, where
	the table does not fit, as cards. It holds no data of its own. Names, symbols and
	capabilities may come from an imported egg, so they are shown as untrusted text.
-->
<script lang="ts">
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import SearchIcon from '@lucide/svelte/icons/search';
	import SearchXIcon from '@lucide/svelte/icons/search-x';
	import type { Failure, Result, Template, TemplateGroup, TemplateSource } from '#lib/api/panel.js';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
	import { plural, sourceLabel, tileSymbol, type TemplateHrefs, type TemplatesApi } from './api.js';
	import DeleteTemplateDialog from './delete-template-dialog.svelte';
	import { sections } from './groups.js';
	import GroupsDialog from './groups-dialog.svelte';
	import MoveDialog from './move-dialog.svelte';

	interface Props {
		status: 'loading' | 'ready' | 'error';
		templates: Template[];
		/** The groups, in their order. */
		groups: TemplateGroup[];
		/** What changes the groups. */
		api: TemplatesApi;
		/** Loads the list again, after groups or a template's group changed. */
		onChanged: () => void | Promise<void>;
		/** Called with every answer about groups that is not a success. */
		onFailure?: (failure: Failure) => void;
		/** True when there are more templates than the list holds. */
		partial?: boolean;
		onRetry?: () => void;
		hrefs: TemplateHrefs;
		/** Where the catalogue is. Left out, the button is not shown. */
		catalogueHref?: string;
		/** Where an egg is imported. Left out, the button is not shown. */
		importHref?: string;
		/** Where a template is written from nothing. Left out, the button is not shown. */
		newHref?: string;
		/** Deletes every version of a template. Left out, nothing can be deleted. */
		remove?: (template: Template) => Promise<Result<unknown>>;
	}

	let {
		status,
		templates,
		groups,
		api,
		onChanged,
		onFailure,
		partial = false,
		onRetry,
		hrefs,
		catalogueHref,
		importHref,
		newHref,
		remove
	}: Props = $props();

	type SourceFilter = 'all' | TemplateSource;

	const filters: { value: SourceFilter; label: string }[] = [
		{ value: 'all', label: 'All' },
		{ value: 'native', label: 'Built in' },
		{ value: 'egg', label: 'Imported' },
		{ value: 'custom', label: 'Custom' }
	];

	// The table needs this much room, and is given it as its least width. The list itself is
	// measured, not the window, since the sidebar may be open or closed.
	const TABLE_WIDTH = 820;
	// The table appears with this much to spare and stays until it no longer fits, so a
	// scroll bar that comes or goes with the change of layout cannot change it back.
	const SPARE = 20;

	let width = $state(0);
	let fits = false;
	const roomy = $derived.by(() => {
		if (width >= TABLE_WIDTH + SPARE) fits = true;
		else if (width < TABLE_WIDTH) fits = false;
		return fits;
	});

	let query = $state('');
	let source = $state<SourceFilter>('all');
	let search = $state<HTMLInputElement | null>(null);

	let deleting = $state.raw<Template>();
	let confirming = $state(false);
	let moving = $state.raw<Template>();
	let choosing = $state(false);
	let managing = $state(false);

	const loading = $derived(status === 'loading');
	const placeholders = [0, 1, 2];

	const shown = $derived.by(() => {
		const wanted = query.trim().toLowerCase();
		return templates.filter((template) => {
			if (source !== 'all' && template.source !== source) return false;
			if (!wanted) return true;
			return [template.name, template.slug, ...template.capabilities].some((text) =>
				text.toLowerCase().includes(wanted)
			);
		});
	});

	/** What is shown, by group. Without groups there is nothing to head a section with. */
	const grouped = $derived(sections(shown, groups));
	const headed = $derived(groups.length > 0);
	const heading = (name: string) => name || 'No group';

	const description = $derived.by(() => {
		if (status === 'loading') return 'Loading templates';
		if (status === 'error') return 'The list could not be loaded';
		const count = templates.length === 0 ? 'No templates' : plural(templates.length, 'template');
		return `${count}. Each one describes how to install and run a game.`;
	});

	function ask(template: Template) {
		deleting = template;
		confirming = true;
	}

	function clearFilters() {
		query = '';
		source = 'all';
		search?.focus();
	}

	const segment =
		'flex h-7 items-center justify-center rounded-md px-[11px] text-[13px] whitespace-nowrap text-text-secondary hover:text-text aria-pressed:bg-border aria-pressed:text-text pointer-coarse:h-11 pointer-coarse:min-w-11';
	const head = 'px-3 first:pl-4';
	const cell = 'px-3';
</script>

{#snippet pageActions()}
	{#if status === 'ready'}
		<Button variant="secondary" onclick={() => (managing = true)}>Groups</Button>
	{/if}
	{@render actions()}
{/snippet}

{#snippet actions()}
	{#if catalogueHref}
		<Button variant="secondary" href={catalogueHref}>Catalogue</Button>
	{/if}
	{#if importHref}
		<Button variant="secondary" href={importHref}>Import egg</Button>
	{/if}
	{#if newHref}
		<Button href={newHref}><PlusIcon aria-hidden="true" />New template</Button>
	{/if}
{/snippet}

{#snippet chips(template: Template)}
	{#if template.capabilities.length > 0}
		<ul class="flex flex-wrap gap-1.5" aria-label="Supports">
			{#each template.capabilities as capability (capability)}
				<li
					class="max-w-full rounded-md border border-border px-2 py-[3px] text-xs leading-4 wrap-anywhere text-text-secondary"
				>
					<UntrustedText text={capability} />
				</li>
			{/each}
		</ul>
	{:else}
		<span class="text-text-tertiary" aria-hidden="true">–</span>
		<span class="sr-only">Nothing listed</span>
	{/if}
{/snippet}

{#snippet servers(template: Template)}
	<span class="flex flex-col">
		<span class="font-mono text-[13px]">{template.servers}</span>
		{#if template.outdated_servers > 0}
			<span class="text-xs leading-4 text-text-secondary">
				{template.outdated_servers} on an older version
			</span>
		{/if}
	</span>
{/snippet}

{#snippet rowActions(template: Template)}
	<span class="flex justify-end gap-1.5">
		<Button variant="secondary" href={hrefs.edit(template.id)}>
			{template.source === 'native' ? 'View' : 'Edit'}
			<span class="sr-only">{visibleText(template.name)}</span>
		</Button>
		<DropdownMenu.Root>
			<DropdownMenu.Trigger
				aria-label="More for {visibleText(template.name)}"
				class={[buttonVariants({ variant: 'ghost', size: 'icon' }), 'text-text-secondary']}
			>
				<EllipsisIcon aria-hidden="true" />
			</DropdownMenu.Trigger>
			<DropdownMenu.Content align="end" class="min-w-48">
				<DropdownMenu.Item>
					{#snippet child({ props })}
						<a href={hrefs.copy(template.id)} {...props}>Copy as new template</a>
					{/snippet}
				</DropdownMenu.Item>
				<DropdownMenu.Item
					onSelect={() => {
						moving = template;
						choosing = true;
					}}
				>
					Move to group
				</DropdownMenu.Item>
				{#if remove && template.source !== 'native'}
					<DropdownMenu.Separator />
					<DropdownMenu.Item variant="destructive" onSelect={() => ask(template)}>
						Delete
					</DropdownMenu.Item>
				{/if}
			</DropdownMenu.Content>
		</DropdownMenu.Root>
	</span>
{/snippet}

<PageHeader title="Templates" {description} actions={pageActions} />

{#if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>Could not load templates</h2></Empty.Title>
			<Empty.Description>
				The panel did not answer. Check your connection and try again.
			</Empty.Description>
		</Empty.Header>
		{#if onRetry}
			<Empty.Content>
				<Button variant="secondary" onclick={onRetry}>Retry</Button>
			</Empty.Content>
		{/if}
	</Empty.Root>
{:else if status === 'ready' && templates.length === 0}
	<Empty.Root class="border">
		<Empty.Header>
			<Empty.Media variant="icon"><BoxesIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>No templates yet</h2></Empty.Title>
			<Empty.Description>
				A template says how to install and run one kind of server. Import a Pterodactyl egg or write
				one.
			</Empty.Description>
		</Empty.Header>
		{#if importHref || newHref}
			<Empty.Content class="flex-row justify-center">{@render actions()}</Empty.Content>
		{/if}
	</Empty.Root>
{:else}
	<div class="flex flex-wrap justify-between gap-3">
		<InputGroup.Root class="max-w-[360px] flex-[1_1_240px]">
			<InputGroup.Addon class="pl-2.5 text-text-tertiary">
				<SearchIcon class="size-4" aria-hidden="true" />
			</InputGroup.Addon>
			<InputGroup.Input
				bind:ref={search}
				bind:value={query}
				type="search"
				aria-label="Filter templates"
				placeholder="Filter templates"
				autocomplete="off"
				spellcheck={false}
				class="px-2 text-[13px] [&::-webkit-search-cancel-button]:hidden"
			/>
		</InputGroup.Root>

		<div
			role="group"
			aria-label="Filter by source"
			class="flex gap-0.5 rounded-lg border border-border bg-well p-0.5"
		>
			{#each filters as option (option.value)}
				<button
					type="button"
					aria-pressed={source === option.value}
					class={segment}
					onclick={() => (source = option.value)}
				>
					{option.label}
				</button>
			{/each}
		</div>
	</div>

	{#if !loading && shown.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><SearchXIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No templates match</h2></Empty.Title>
				<Empty.Description>Try another name, or show every source.</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				<Button variant="secondary" onclick={clearFilters}>Clear filters</Button>
			</Empty.Content>
		</Empty.Root>
	{:else}
		<div bind:clientWidth={width}>
			{#if roomy}
				<Table.Root class="min-w-[820px] table-fixed" aria-busy={loading}>
					<colgroup>
						<col class="w-[32%]" />
						<col class="w-[28%]" />
						<col class="w-[14%]" />
						<col class="w-[8%]" />
						<col class="w-[18%]" />
					</colgroup>
					<Table.Header>
						<Table.Row>
							<Table.Head scope="col" class={head}>Template</Table.Head>
							<Table.Head scope="col" class={head}>Supports</Table.Head>
							<Table.Head scope="col" class={head}>Servers</Table.Head>
							<Table.Head scope="col" class={head}>Version</Table.Head>
							<Table.Head scope="col" class="px-3"><span class="sr-only">Actions</span></Table.Head>
						</Table.Row>
					</Table.Header>
					{#if loading}
						<Table.Body class="[&_tr:last-child]:border-0">
							{#each placeholders as row (row)}
								<Table.Row class="h-[60px] hover:bg-transparent">
									<Table.Cell class="pr-3 pl-4">
										<span class="flex items-center gap-3">
											<Skeleton class="size-9 rounded-lg" />
											<span class="flex flex-col gap-1.5">
												<Skeleton class="h-3.5 w-32" />
												<Skeleton class="h-3 w-16" />
											</span>
										</span>
									</Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-5 w-28" /></Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-3.5 w-4" /></Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-3.5 w-6" /></Table.Cell>
									<Table.Cell class={cell}></Table.Cell>
								</Table.Row>
							{/each}
						</Table.Body>
					{:else}
						{#each grouped as section (section.id)}
							<Table.Body>
								{#if headed}
									<tr class="border-b border-border">
										<th scope="rowgroup" colspan="5" class="px-4 pt-5 pb-2 text-left">
											<h2 class="text-[15px] leading-[22px] font-semibold wrap-anywhere">
												<UntrustedText text={heading(section.name)} />
											</h2>
										</th>
									</tr>
								{/if}
								{#each section.templates as template (template.id)}
									<Table.Row class="h-[60px]">
										<th scope="row" class="py-2.5 pr-3 pl-4 text-left align-middle font-normal">
											<span class="flex items-center gap-3">
												<ElementTile symbol={tileSymbol(template.symbol)} size={36} />
												<span class="flex min-w-0 flex-col">
													<span class="truncate font-medium">
														<UntrustedText text={template.name} />
													</span>
													<span class="truncate text-xs leading-4 text-text-secondary">
														{sourceLabel[template.source]}
													</span>
												</span>
											</span>
										</th>
										<Table.Cell class="{cell} py-2.5 whitespace-normal">
											{@render chips(template)}
										</Table.Cell>
										<Table.Cell class="{cell} whitespace-normal">
											{@render servers(template)}
										</Table.Cell>
										<Table.Cell class="{cell} font-mono text-xs text-text-secondary">
											v{template.version}
										</Table.Cell>
										<Table.Cell class="{cell} py-0">{@render rowActions(template)}</Table.Cell>
									</Table.Row>
								{/each}
							</Table.Body>
						{/each}
					{/if}
				</Table.Root>
			{:else if loading}
				<ul
					class="grid grid-cols-[repeat(auto-fill,minmax(min(320px,100%),1fr))] gap-3"
					aria-busy="true"
				>
					{#each placeholders as card (card)}
						<li
							class="flex h-[164px] flex-col gap-4 rounded-lg border border-border bg-surface p-4"
						>
							<span class="flex items-center gap-3">
								<Skeleton class="size-9 rounded-lg" />
								<span class="flex flex-col gap-1.5">
									<Skeleton class="h-3.5 w-32" />
									<Skeleton class="h-3 w-16" />
								</span>
							</span>
							<Skeleton class="h-5 w-40" />
						</li>
					{/each}
				</ul>
			{:else}
				<div class="flex flex-col gap-6">
					{#each grouped as section (section.id)}
						<section class="flex flex-col gap-3">
							{#if headed}
								<h2 class="text-[15px] leading-[22px] font-semibold wrap-anywhere">
									<UntrustedText text={heading(section.name)} />
								</h2>
							{/if}
							<ul class="grid grid-cols-[repeat(auto-fill,minmax(min(320px,100%),1fr))] gap-3">
								{#each section.templates as template (template.id)}
									<li class="flex flex-col gap-3.5 rounded-lg border border-border bg-surface p-4">
										<div class="flex items-center gap-3">
											<ElementTile symbol={tileSymbol(template.symbol)} size={36} />
											<div class="flex min-w-0 flex-1 flex-col">
												<svelte:element
													this={headed ? 'h3' : 'h2'}
													class="font-medium wrap-anywhere"
												>
													<UntrustedText text={template.name} />
												</svelte:element>
												<p class="text-xs leading-4 text-text-secondary">
													{sourceLabel[template.source]}, v{template.version}
												</p>
											</div>
										</div>
										{@render chips(template)}
										<div
											class="flex flex-wrap items-center justify-between gap-3 border-t border-border-subtle pt-3"
										>
											<span class="text-[13px] text-text-secondary">
												{plural(template.servers, 'server')}{template.outdated_servers > 0
													? `, ${template.outdated_servers} on an older version`
													: ''}
											</span>
											{@render rowActions(template)}
										</div>
									</li>
								{/each}
							</ul>
						</section>
					{/each}
				</div>
			{/if}
		</div>

		{#if partial && !loading}
			<p class="text-[13px] text-text-secondary">
				Only the first {templates.length} templates are listed. There are more.
			</p>
		{/if}
	{/if}
{/if}

{#if remove}
	<DeleteTemplateDialog
		bind:open={confirming}
		template={deleting}
		{remove}
		focusAfter={() => search}
	/>
{/if}

{#if status === 'ready'}
	<GroupsDialog bind:open={managing} {groups} {api} {onChanged} {onFailure} />
	<MoveDialog
		bind:open={choosing}
		template={moving}
		{groups}
		move={async (id, groupId) => {
			const result = await api.move(id, groupId);
			if (!result.ok) {
				onFailure?.(result);
				await onChanged();
			}
			return result;
		}}
		onMoved={onChanged}
		focusAfter={() => search}
	/>
{/if}
