<!--
	The record of what was done: the audit log of the whole panel (design 24) or the activity
	of one server (design 18). A table or, where the table does not fit, cards. It asks the
	panel through `api`, one page at a time.
-->
<script lang="ts">
	import { branding } from '#lib/branding.svelte.js';
	import DownloadIcon from '@lucide/svelte/icons/download';
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import ListXIcon from '@lucide/svelte/icons/list-x';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import SearchIcon from '@lucide/svelte/icons/search';
	import SearchXIcon from '@lucide/svelte/icons/search-x';
	import { onMount, tick } from 'svelte';
	import {
		AUDIT_PAGE,
		AUDIT_QUERY_MAX,
		type AuditApi,
		type AuditEntry
	} from '#lib/api/accounts.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
	import { describe, stamp, when, who, type Part, type Who } from './describe.js';
	import EntryDialog from './entry-dialog.svelte';

	interface Props {
		api: AuditApi;
		/** The whole panel's log, one server's activity, or the signed-in person's own. */
		scope: 'panel' | 'server' | 'account';
	}

	let { api, scope }: Props = $props();

	// A person's own activity names what was done to, as the panel's log does, and has no
	// filters or export: the panel offers none.
	const panel = $derived(scope !== 'server');
	const own = $derived(scope === 'account');

	const categories = $derived(
		panel
			? [
					{ value: '', label: 'All' },
					{ value: 'sign_in', label: 'Sign-ins' },
					{ value: 'admin', label: 'Admin' },
					{ value: 'key', label: 'Keys' },
					{ value: 'server', label: 'Servers' }
				]
			: [
					{ value: '', label: 'All' },
					{ value: 'power', label: 'Power' },
					{ value: 'files', label: 'Files' },
					{ value: 'console', label: 'Console' },
					{ value: 'settings', label: 'Settings' },
					{ value: 'data', label: 'Data' }
				]
	);
	const filterLabel = $derived(
		panel ? 'Filter by person, action or address' : 'Filter by person or action'
	);

	// The table needs this much room. The list itself is measured, not the window, since the
	// sidebar may be open or closed.
	const tableWidth = $derived(panel ? 900 : 820);
	// The table appears with this much to spare and stays until it no longer fits, so a
	// scroll bar that comes or goes with the change of layout cannot change it back.
	const SPARE = 20;

	let width = $state(0);
	let fits = false;
	const roomy = $derived.by(() => {
		if (width >= tableWidth + SPARE) fits = true;
		else if (width < tableWidth) fits = false;
		return fits;
	});

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	/** A page is on the screen while another is being fetched. */
	let busy = $state(false);
	let failure = $state('');
	let entries = $state.raw<AuditEntry[]>([]);
	let total = $state<number | null>(0);
	let next = $state<string | null>(null);
	/** The cursor of each page up to the one shown. The first page has none. */
	let cursors = $state.raw<(string | undefined)[]>([undefined]);
	/** Which page `entries` is, counted from 1. It trails `cursors` while a page is fetched. */
	let shown = $state(1);
	let now = $state(Date.now());

	let query = $state('');
	/** What was last asked for: typing is not sent letter by letter. */
	let asked = $state('');
	let category = $state('');
	let search = $state<HTMLInputElement | null>(null);
	let previousButton = $state<HTMLElement | null>(null);
	let nextButton = $state<HTMLElement | null>(null);

	let opened = $state.raw<AuditEntry>();
	let showing = $state(false);

	let request: AbortController | undefined;
	let typing: ReturnType<typeof setTimeout> | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		if (status === 'ready') busy = true;
		else status = 'loading';
		const result = await api.page(
			{ category: category || undefined, q: asked, cursor: cursors.at(-1) },
			own.signal
		);
		if (own.signal.aborted) return;
		busy = false;
		if (!result.ok) {
			// The panel gives a search up after a few seconds. The filters stay, to be tried again.
			failure =
				result.status === 503 && filtered
					? 'This search took the panel too long. Try again, or narrow it down.'
					: result.message;
			status = 'error';
			return;
		}
		entries = result.data.items;
		total = result.data.total;
		next = result.data.next_cursor;
		shown = cursors.length;
		now = Date.now();
		status = 'ready';
	}

	function restart() {
		clearTimeout(typing);
		asked = query.trim();
		cursors = [undefined];
		void load();
	}

	function typed() {
		clearTimeout(typing);
		typing = setTimeout(restart, 250);
	}

	function clearFilters() {
		query = '';
		category = '';
		restart();
		search?.focus();
	}

	async function turn(forward: boolean) {
		if (busy) return;
		if (forward) {
			if (!next) return;
			cursors = [...cursors, next];
		} else {
			if (cursors.length < 2) return;
			cursors = cursors.slice(0, -1);
		}
		await load();
		await tick();
		// The button that was pressed may have nowhere further to go, and a disabled button
		// drops the focus it had.
		if (forward && !next) previousButton?.focus();
		else if (!forward && cursors.length < 2) nextButton?.focus();
	}

	onMount(() => {
		void load();
		return () => {
			request?.abort();
			clearTimeout(typing);
		};
	});

	const loading = $derived(status === 'loading');
	const placeholders = [0, 1, 2, 3, 4];
	const filtered = $derived(asked !== '' || category !== '');

	interface Row {
		entry: AuditEntry;
		who: Who;
		main: Part[];
		second: Part[];
		/** The whole sentence as plain text, for the label of a button. */
		label: string;
		time: string;
		from: string;
	}

	const rows = $derived(
		entries.map((entry): Row => {
			const said = describe(entry);
			const at = Date.parse(entry.created_at);
			const actor = entry.actor;
			return {
				entry,
				who: who(entry),
				main: panel ? said.title : [{ text: said.short }],
				// The log of the panel names the action as the API does; a server's activity says
				// what the action was done to.
				second: panel ? [{ text: entry.action }] : said.detail,
				label: said.title
					.map((part) => (part.untrusted ? visibleText(part.text) : part.text))
					.join(''),
				time: panel ? stamp(at, now) : when(at, now),
				from:
					entry.ip ??
					(actor.kind === 'system'
						? branding.name
						: actor.kind === 'node'
							? (actor.name ?? '')
							: '')
			};
		})
	);

	const count = new Intl.NumberFormat('en-GB');
	const summary = $derived.by(() => {
		const of = total === null ? 'more than 10,000' : count.format(total);
		const first = (shown - 1) * AUDIT_PAGE + 1;
		return shown === 1
			? `Showing ${count.format(entries.length)} of ${of}`
			: `Showing ${count.format(first)} to ${count.format(first + entries.length - 1)} of ${of}`;
	});

	function open(entry: AuditEntry) {
		opened = entry;
		showing = true;
	}

	const head = 'px-3 first:pl-4';
	const cell = 'px-3';
	const avatar =
		'flex size-8 shrink-0 items-center justify-center rounded-lg bg-border text-xs font-semibold';
	const mono = 'font-mono text-xs text-text-secondary';
</script>

{#snippet actions()}
	<Button
		variant="secondary"
		href={api.exportHref({ category: category || undefined, q: asked })}
		download
	>
		<DownloadIcon aria-hidden="true" />Export CSV
	</Button>
{/snippet}

{#snippet parts(list: Part[])}{#each list as part, index (index)}{#if part.untrusted}<UntrustedText
				text={part.text}
			/>{:else}{part.text}{/if}{/each}{/snippet}

{#snippet person(actor: Who)}
	<span class="flex items-center gap-3">
		<span class={avatar} aria-hidden="true">{actor.initials}</span>
		<span class="flex min-w-0 flex-col">
			<span class="truncate font-medium">
				{#if actor.untrusted}<UntrustedText text={actor.name} />{:else}{actor.name}{/if}
			</span>
			{#if actor.via}
				<span class="truncate text-xs leading-4 text-text-secondary">
					<UntrustedText text={actor.via} />
				</span>
			{/if}
		</span>
	</span>
{/snippet}

{#snippet what(row: Row)}
	<span class="flex min-w-0 flex-col">
		<span class="truncate font-medium">{@render parts(row.main)}</span>
		{#if row.second.length > 0}
			<span class={['truncate text-xs leading-4 text-text-secondary', panel && 'font-mono']}>
				{@render parts(row.second)}
			</span>
		{/if}
	</span>
{/snippet}

{#snippet from(row: Row)}
	{#if row.from}
		<span class="{mono} break-all" data-private={row.entry.ip ? true : undefined}>{row.from}</span>
	{:else}
		<span class="text-text-tertiary" aria-hidden="true">–</span>
		<span class="sr-only">Not shown</span>
	{/if}
{/snippet}

{#snippet more(row: Row)}
	<Button
		variant="ghost"
		size="icon"
		class="text-text-secondary"
		aria-label="Details of: {row.label}"
		onclick={() => open(row.entry)}
	>
		<EllipsisIcon aria-hidden="true" />
	</Button>
{/snippet}

<PageHeader
	title={own ? 'Your activity' : panel ? 'Audit log' : 'Activity'}
	description={own
		? 'What you did, and failed sign-ins to your account.'
		: panel
			? 'Sign-ins, admin changes and access across the whole panel. Entries cannot be edited.'
			: `Everything people and ${branding.name} did on this server.`}
	actions={own ? undefined : actions}
	level={panel ? 1 : 2}
/>

<!-- The filters stay when a page could not be loaded, so that the same search can be retried. -->
{#if !own}
	<div class="flex flex-wrap justify-between gap-3">
		<InputGroup.Root class="max-w-[360px] flex-[1_1_240px]">
			<InputGroup.Addon class="pl-2.5 text-text-tertiary">
				<SearchIcon class="size-4" aria-hidden="true" />
			</InputGroup.Addon>
			<InputGroup.Input
				bind:ref={search}
				bind:value={query}
				oninput={typed}
				type="search"
				maxlength={AUDIT_QUERY_MAX}
				aria-label={filterLabel}
				placeholder={filterLabel}
				autocomplete="off"
				spellcheck={false}
				class="px-2 text-[13px] [&::-webkit-search-cancel-button]:hidden"
			/>
		</InputGroup.Root>
		<Segments
			label="Filter by kind"
			options={categories}
			bind:value={category}
			onChange={restart}
		/>
	</div>
{/if}

{#if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title>
				<svelte:element this={panel ? 'h2' : 'h3'}>
					{panel && !own ? 'Could not load the audit log' : 'Could not load the activity'}
				</svelte:element>
			</Empty.Title>
			<Empty.Description>{failure}</Empty.Description>
		</Empty.Header>
		<Empty.Content>
			<Button variant="secondary" onclick={load}>Retry</Button>
		</Empty.Content>
	</Empty.Root>
{:else if !loading && rows.length === 0}
	<Empty.Root class="border">
		<Empty.Header>
			<Empty.Media variant="icon">
				{#if filtered}<SearchXIcon aria-hidden="true" />{:else}<ListXIcon aria-hidden="true" />{/if}
			</Empty.Media>
			<Empty.Title>
				<svelte:element this={panel ? 'h2' : 'h3'}>
					{filtered ? 'Nothing matches' : 'Nothing recorded yet'}
				</svelte:element>
			</Empty.Title>
			<Empty.Description>
				{#if filtered}
					Try another name, action or address, or show every kind.
				{:else if panel}
					Sign-ins and changes are listed here as they happen.
				{:else}
					What people do on this server is listed here as it happens.
				{/if}
			</Empty.Description>
		</Empty.Header>
		{#if filtered}
			<Empty.Content>
				<Button variant="secondary" onclick={clearFilters}>Clear filters</Button>
			</Empty.Content>
		{/if}
	</Empty.Root>
{:else}
	<div bind:clientWidth={width} class={['transition-opacity', busy && 'opacity-60']}>
		{#if loading}
			<span class="sr-only" role="status">
				{panel && !own ? 'Loading the audit log' : 'Loading the activity'}
			</span>
		{/if}
		{#if roomy}
			<Table.Root
				class={['table-fixed', panel ? 'min-w-[900px]' : 'min-w-[820px]']}
				aria-busy={loading || busy}
			>
				{#if panel}
					<colgroup>
						<col class="w-[17%]" />
						<col class="w-[22%]" />
						<col class="w-[40%]" />
						<col class="w-[17%]" />
						<col class="w-[4%] min-w-12" />
					</colgroup>
					<Table.Header>
						<Table.Row>
							<Table.Head scope="col" class={head}>Time</Table.Head>
							<Table.Head scope="col" class={head}>Who</Table.Head>
							<Table.Head scope="col" class={head}>Action</Table.Head>
							<Table.Head scope="col" class={head}>From</Table.Head>
							<Table.Head scope="col" class="px-1">
								<span class="sr-only">Details</span>
							</Table.Head>
						</Table.Row>
					</Table.Header>
				{:else}
					<colgroup>
						<col class="w-[22%]" />
						<col class="w-[40%]" />
						<col class="w-[18%]" />
						<col class="w-[16%]" />
						<col class="w-[4%] min-w-12" />
					</colgroup>
					<Table.Header>
						<Table.Row>
							<Table.Head scope="col" class={head}>Who</Table.Head>
							<Table.Head scope="col" class={head}>What</Table.Head>
							<Table.Head scope="col" class={head}>From</Table.Head>
							<Table.Head scope="col" class={head}>When</Table.Head>
							<Table.Head scope="col" class="px-1">
								<span class="sr-only">Details</span>
							</Table.Head>
						</Table.Row>
					</Table.Header>
				{/if}
				<Table.Body class="[&_tr:last-child]:border-0">
					{#if loading}
						{#each placeholders as row (row)}
							<Table.Row class="{panel ? 'h-[60px]' : 'h-[62px]'} hover:bg-transparent">
								<Table.Cell class="pr-3 pl-4"><Skeleton class="h-3.5 w-28" /></Table.Cell>
								<Table.Cell class={cell}>
									<span class="flex flex-col gap-1.5">
										<Skeleton class="h-3.5 w-40" />
										<Skeleton class="h-3 w-24" />
									</span>
								</Table.Cell>
								<Table.Cell class={cell}><Skeleton class="h-3.5 w-32" /></Table.Cell>
								<Table.Cell class={cell}><Skeleton class="h-3.5 w-20" /></Table.Cell>
								<Table.Cell class="px-1"></Table.Cell>
							</Table.Row>
						{/each}
					{:else if panel}
						{#each rows as row (row.entry.id)}
							<Table.Row class="h-[60px]">
								<th scope="row" class="py-2.5 pr-3 pl-4 text-left align-middle font-normal">
									<time datetime={row.entry.created_at} class="{mono} whitespace-nowrap">
										{row.time}
									</time>
								</th>
								<Table.Cell class={cell}>{@render person(row.who)}</Table.Cell>
								<Table.Cell class={cell}>{@render what(row)}</Table.Cell>
								<Table.Cell class="{cell} whitespace-normal">{@render from(row)}</Table.Cell>
								<Table.Cell class="px-1 py-0">{@render more(row)}</Table.Cell>
							</Table.Row>
						{/each}
					{:else}
						{#each rows as row (row.entry.id)}
							<Table.Row class="h-[62px]">
								<th scope="row" class="py-2.5 pr-3 pl-4 text-left align-middle font-normal">
									{@render person(row.who)}
								</th>
								<Table.Cell class={cell}>{@render what(row)}</Table.Cell>
								<Table.Cell class="{cell} whitespace-normal">{@render from(row)}</Table.Cell>
								<Table.Cell class="{cell} text-text-secondary">
									<time datetime={row.entry.created_at}>{row.time}</time>
								</Table.Cell>
								<Table.Cell class="px-1 py-0">{@render more(row)}</Table.Cell>
							</Table.Row>
						{/each}
					{/if}
				</Table.Body>
			</Table.Root>
		{:else}
			<ul class="flex flex-col gap-3" aria-busy={loading || busy}>
				{#if loading}
					{#each placeholders as card (card)}
						<li
							class="flex h-[104px] flex-col gap-3 rounded-lg border border-border bg-surface p-4"
						>
							<span class="flex items-center gap-3">
								<Skeleton class="size-8 rounded-lg" />
								<Skeleton class="h-3.5 w-28" />
							</span>
							<Skeleton class="h-3.5 w-48 max-w-full" />
						</li>
					{/each}
				{:else}
					{#each rows as row (row.entry.id)}
						<li class="flex flex-col gap-2.5 rounded-lg border border-border bg-surface p-4">
							<div class="flex items-center justify-between gap-3">
								{@render person(row.who)}
								<time
									datetime={row.entry.created_at}
									class={['shrink-0 text-right', panel ? mono : 'text-[13px] text-text-secondary']}
								>
									{row.time}
								</time>
							</div>
							<div class="flex flex-col">
								<span class="font-medium wrap-anywhere">{@render parts(row.main)}</span>
								{#if row.second.length > 0}
									<span
										class={[
											'text-xs leading-4 wrap-anywhere text-text-secondary',
											panel && 'font-mono'
										]}
									>
										{@render parts(row.second)}
									</span>
								{/if}
							</div>
							<div
								class="flex min-h-6 items-center justify-between gap-3 border-t border-border-subtle pt-2.5"
							>
								<span class="min-w-0">{@render from(row)}</span>
								{@render more(row)}
							</div>
						</li>
					{/each}
				{/if}
			</ul>
		{/if}
	</div>

	<div class="flex flex-wrap items-center justify-between gap-3 text-[13px] text-text-secondary">
		<span role="status">{loading ? '' : summary}</span>
		<span class="flex gap-1.5">
			<Button
				bind:ref={previousButton}
				variant="secondary"
				disabled={loading || cursors.length < 2}
				onclick={() => turn(false)}
			>
				Previous
			</Button>
			<Button
				bind:ref={nextButton}
				variant="secondary"
				disabled={loading || !next}
				onclick={() => turn(true)}
			>
				Next
			</Button>
		</span>
	</div>
{/if}

<EntryDialog bind:open={showing} entry={opened} />
