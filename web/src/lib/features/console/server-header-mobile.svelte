<!--
	The phone top bar of a server page: a way back, the name and state, the power buttons and
	the server's tools as a row of links. Without a server it shows the same bar still loading.
-->
<script lang="ts">
	import ChevronLeftIcon from '@lucide/svelte/icons/chevron-left';
	import type { NavItem } from '#lib/components/app/app-shell.js';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import PowerButtons from './power-buttons.svelte';
	import ServerMenu from './server-menu.svelte';
	import type { ConsoleServer, PowerAction } from './types.js';

	interface Props {
		/** Left out while the server is loading or could not be loaded. */
		server?: ConsoleServer;
		/** The page's name, shown as the title when there is no server. */
		title: string;
		loading?: boolean;
		back: { label: string; href: string };
		/** The server's pages, in the order the row shows them. */
		tabs: NavItem[];
		onPower: (action: PowerAction) => void;
		onDownload?: () => void;
		onReinstall?: () => void;
		/** Adds "Search" to the menu: this bar has no room for the top bar's search button. */
		onSearch?: () => void;
		onLeave?: () => void;
	}

	let {
		server,
		title,
		loading = false,
		back,
		tabs,
		onPower,
		onDownload,
		onReinstall,
		onSearch,
		onLeave
	}: Props = $props();

	// Kill is in the menu, so the row is for the other three.
	const hasPower = $derived(server?.allowed?.some((action) => action !== 'kill') ?? true);

	let row = $state<HTMLElement>();
	const current = $derived(tabs.find((item) => item.current)?.href);
	const count = $derived(tabs.length);

	// The later pages are out of sight on a phone until the row is scrolled to them. Most links
	// come only once the permissions are known.
	$effect(() => {
		const link = current && count > 0 && row?.querySelector('[aria-current="page"]');
		if (!row || !link) return;
		const [outer, inner] = [row.getBoundingClientRect(), link.getBoundingClientRect()];
		row.scrollLeft += inner.left + inner.width / 2 - (outer.left + outer.width / 2);
	});
</script>

<div class="flex items-center gap-1 py-3 pr-2 pl-1">
	<a
		href={back.href}
		aria-label={back.label}
		class="flex size-11 shrink-0 items-center justify-center rounded-md text-text-secondary hover:text-text"
	>
		<ChevronLeftIcon class="size-4" aria-hidden="true" />
	</a>
	{#if server}
		<div class="flex min-w-0 flex-1 flex-col gap-0.5">
			<h1 class="truncate text-[17px] leading-[22px] font-semibold">{server.name}</h1>
			<span
				class="self-start max-w-full truncate font-mono text-xs text-text-secondary"
				data-private
			>
				{server.address}
			</span>
		</div>
		<StatusPill state={server.state} />
		<ServerMenu
			{server}
			{onPower}
			{onDownload}
			{onReinstall}
			{onSearch}
			{onLeave}
			class="size-11"
		/>
	{:else if loading}
		<div class="flex flex-1 flex-col gap-1.5" aria-hidden="true">
			<Skeleton class="h-4.5 w-32" />
			<Skeleton class="h-3 w-40" />
		</div>
		<h1 class="sr-only">{title}</h1>
	{:else}
		<h1 class="min-w-0 flex-1 truncate text-[17px] leading-[22px] font-semibold">{title}</h1>
	{/if}
</div>

{#if server}
	{#if hasPower}
		<div class="flex gap-2 px-4 pb-3">
			<PowerButtons
				state={server.state}
				name={server.name}
				allowed={server.allowed}
				held={server.changing !== undefined}
				{onPower}
				wide
			/>
		</div>
	{/if}
{:else if loading}
	<div class="flex gap-2 px-4 pb-3" aria-hidden="true">
		<Skeleton class="h-11 flex-1" />
		<Skeleton class="h-11 flex-1" />
	</div>
{/if}

<!-- A row with one link leads nowhere new, so it shows only once there is a second page. -->
{#if tabs.length > 1}
	<nav
		bind:this={row}
		aria-label="Server"
		class="tabs flex gap-5 overflow-x-auto border-b border-border px-4"
	>
		{#each tabs as item (item.href)}
			<a
				href={item.href}
				aria-current={item.current ? 'page' : undefined}
				class="flex h-11 min-w-11 shrink-0 items-center justify-center border-b-2 border-transparent text-[15px] text-text-secondary -outline-offset-2 hover:text-text aria-[current=page]:border-copper aria-[current=page]:text-text"
			>
				{item.label}
			</a>
		{/each}
	</nav>
{:else}
	<div class="border-b border-border"></div>
{/if}

<style>
	/* The row scrolls by touch; a scrollbar under the links would only add height. */
	.tabs {
		scrollbar-width: none;
	}
</style>
