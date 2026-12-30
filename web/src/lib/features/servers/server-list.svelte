<!--
	The server list screen: heading, totals, filters and the servers as a table, as cards or,
	on a phone, as rows. It holds no data of its own.
-->
<script lang="ts">
	import ListFilterIcon from '@lucide/svelte/icons/list-filter';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import SearchXIcon from '@lucide/svelte/icons/search-x';
	import ServerIcon from '@lucide/svelte/icons/server';
	import UnplugIcon from '@lucide/svelte/icons/unplug';
	import WifiOffIcon from '@lucide/svelte/icons/wifi-off';
	import { tick, type Snippet } from 'svelte';
	import type { BulkRequest, BulkResult, Result } from '#lib/api/panel.js';
	import { MediaQuery } from 'svelte/reactivity';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { byUrgency, matchesFilter } from './helpers.js';
	import ServerBulk from './server-bulk.svelte';
	import ServerCards from './server-cards.svelte';
	import ServerFilters from './server-filters.svelte';
	import ServerRows from './server-rows.svelte';
	import ServerSummaryStrip from './server-summary-strip.svelte';
	import ServerTable from './server-table.svelte';
	import type {
		FleetUsage,
		ListView,
		PowerAction,
		Selection,
		ServerSummary,
		StateFilter
	} from './types.js';

	interface Props {
		status: 'loading' | 'ready' | 'error';
		servers: ServerSummary[];
		/** Totals across the nodes. Null when the viewer cannot know them, which leaves them out. */
		fleet?: FleetUsage | null;
		/** Where a server's row leads. */
		serverHref: (server: ServerSummary) => string;
		/** Nodes that cannot be reached; their servers have the state `unknown`. */
		offlineNodes?: string[];
		/** One sentence under "No servers yet". */
		emptyDescription: string;
		/** When refreshing has failed since, the time of the answer that is on screen. */
		staleSince?: number | null;
		/** True when there are more servers than the list holds. */
		partial?: boolean;
		onRetry?: () => void;
		/** The tag the panel was asked for. `servers` then holds those that have it. */
		tag?: string;
		tags?: string[];
		onTag?: (tag: string) => void;
		onPower?: (server: ServerSummary, action: PowerAction) => void;
		/** Acts on several servers. Servers can be selected only when this is given. */
		onBulk?: (body: BulkRequest) => Promise<Result<BulkResult[]>>;
		/** Buttons beside the heading. */
		actions?: Snippet;
	}

	let {
		status,
		servers,
		fleet,
		serverHref,
		offlineNodes = [],
		emptyDescription,
		staleSince = null,
		partial = false,
		onRetry,
		tag = '',
		tags = [],
		onTag,
		onPower,
		onBulk,
		actions
	}: Props = $props();

	// The width at which the app shell shows its sidebar.
	const wide = new MediaQuery('min-width: 48rem', true);
	// The width at which the table fits beside the sidebar. Between the two there are cards.
	const roomy = new MediaQuery('min-width: 80rem', true);

	let query = $state('');
	let filter = $state<StateFilter>('all');
	let view = $state<ListView>('rows');
	let input = $state<HTMLInputElement | null>(null);
	// On a phone the filters stay out of the way until they are asked for.
	let filtersOpen = $state(false);

	const loading = $derived(status === 'loading');
	const filtering = $derived(query.trim() !== '' || filter !== 'all' || tag !== '');
	const matching = $derived(servers.filter((server) => matchesFilter(server, filter, query)));
	const shown = $derived(wide.current ? matching : byUrgency(matching));

	const description = $derived.by(() => {
		if (status === 'loading') return 'Loading servers';
		if (status === 'error') return 'The list could not be loaded';
		const count = `${servers.length} ${servers.length === 1 ? 'server' : 'servers'}`;
		if (tag) return `${count} with the tag ${visibleText(tag)}`;
		if (!fleet || servers.length === 0) return count;
		return `${count} across ${fleet.nodes} ${fleet.nodes === 1 ? 'node' : 'nodes'}`;
	});

	const offlineNotice = $derived.by(() => {
		if (offlineNodes.length === 0) return '';
		const names = new Intl.ListFormat('en', { type: 'conjunction' }).format(offlineNodes);
		const one = offlineNodes.length === 1;
		return `${names} ${one ? 'is' : 'are'} offline. ${one ? 'Its' : 'Their'} servers show as Unknown until ${one ? 'it reconnects' : 'they reconnect'}.`;
	});

	let selecting = $state(false);
	let ids = $state.raw(new Set<string>());
	const chosen = $derived(servers.filter((server) => ids.has(server.id)));
	const selection: Selection | undefined = $derived(
		selecting
			? {
					ids,
					set: (id, on) => {
						const next = new Set(ids);
						if (on) next.add(id);
						else next.delete(id);
						ids = next;
					}
				}
			: undefined
	);
	const selectable = $derived(onBulk !== undefined && status === 'ready' && servers.length > 0);

	const clock = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' });

	// The top bar's search opens the command palette, so a phone gets the list's own filter
	// from a button beside the heading. It is there whenever there is a list to filter.
	const none = $derived(status === 'ready' && servers.length === 0 && !tag);
	const filterable = $derived(status !== 'error' && !none);
	const filtersShown = $derived(filtersOpen || filtering);

	function toggleFilters() {
		// Filters that are narrowing the list stay; the button then leads to the field.
		if (filtersOpen && !filtering) filtersOpen = false;
		else void focusFilter();
	}

	/** Shows the filter field, which a phone hides at first, and puts the cursor in it. */
	export async function focusFilter() {
		filtersOpen = true;
		await tick();
		input?.focus();
	}

	function clearFilters() {
		query = '';
		filter = 'all';
		if (tag) onTag?.('');
		// The button that was pressed is gone now.
		void focusFilter();
	}
</script>

{#snippet headerActions()}
	{#if !wide.current && filterable}
		<Button
			variant="secondary"
			size="icon"
			aria-label="Filter servers"
			aria-expanded={filtersShown}
			onclick={toggleFilters}
		>
			<ListFilterIcon aria-hidden="true" />
		</Button>
	{/if}
	{#if selectable}
		<Button
			variant="secondary"
			aria-pressed={selecting}
			onclick={() => {
				selecting = !selecting;
				ids = new Set();
			}}
		>
			Select
		</Button>
	{/if}
	{@render actions?.()}
{/snippet}

<PageHeader
	title="Servers"
	{description}
	actions={actions || selectable || (!wide.current && filterable) ? headerActions : undefined}
/>

{#if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>Could not load servers</h2></Empty.Title>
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
{:else if none}
	<Empty.Root class="border">
		<Empty.Header>
			<Empty.Media variant="icon"><ServerIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>No servers yet</h2></Empty.Title>
			<Empty.Description>{emptyDescription}</Empty.Description>
		</Empty.Header>
	</Empty.Root>
{:else}
	{#if staleSince !== null}
		<Alert.Root>
			<WifiOffIcon class="text-warning" aria-hidden="true" />
			<Alert.Description class="text-text">
				Cannot reach the panel. This is what it last sent, at {clock.format(staleSince)}.
			</Alert.Description>
		</Alert.Root>
	{/if}

	{#if offlineNotice}
		<Alert.Root>
			<UnplugIcon class="text-warning" aria-hidden="true" />
			<Alert.Description class="text-text">{offlineNotice}</Alert.Description>
		</Alert.Root>
	{/if}

	{#if wide.current}
		<ServerSummaryStrip {servers} {fleet} {loading} />
	{/if}

	{#if wide.current || filtersOpen || filtering}
		<ServerFilters
			bind:query
			bind:filter
			bind:view
			bind:input
			{tag}
			{tags}
			{onTag}
			showView={roomy.current}
		/>
	{/if}

	{#if selecting && onBulk && !loading}
		<ServerBulk
			{chosen}
			shown={shown.length}
			run={onBulk}
			onSelectAll={() => (ids = new Set([...ids, ...shown.map((server) => server.id)]))}
			onClear={() => (ids = new Set())}
		/>
	{/if}

	<p class="sr-only" role="status">
		{#if !loading && filtering}
			{matching.length} of {servers.length} servers shown
		{/if}
	</p>

	{#if !loading && shown.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><SearchXIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No servers match</h2></Empty.Title>
				<Empty.Description>
					Nothing has that name, address or state. Change the filters to see more.
				</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				<Button variant="secondary" onclick={clearFilters}>Clear filters</Button>
			</Empty.Content>
		</Empty.Root>
	{:else if !wide.current}
		<ServerRows
			servers={shown}
			{serverHref}
			{loading}
			{selection}
			flush={!offlineNotice && staleSince === null && !filtersOpen && !filtering && !selecting}
		/>
	{:else if view === 'cards' || !roomy.current}
		<ServerCards servers={shown} {serverHref} {onPower} {loading} {selection} />
	{:else}
		<ServerTable servers={shown} {serverHref} {onPower} {loading} {selection} />
	{/if}

	{#if partial && !loading}
		<p class="text-[13px] text-text-secondary">
			Only the newest {servers.length} servers are listed. There are more.
		</p>
	{/if}
{/if}
