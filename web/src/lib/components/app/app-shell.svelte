<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import ActivityIcon from '@lucide/svelte/icons/activity';
	import ChevronLeftIcon from '@lucide/svelte/icons/chevron-left';
	import InfoIcon from '@lucide/svelte/icons/info';
	import LogOutIcon from '@lucide/svelte/icons/log-out';
	import MenuIcon from '@lucide/svelte/icons/menu';
	import MoonIcon from '@lucide/svelte/icons/moon';
	import PanelLeftIcon from '@lucide/svelte/icons/panel-left';
	import SearchIcon from '@lucide/svelte/icons/search';
	import SunIcon from '@lucide/svelte/icons/sun';
	import UserRoundIcon from '@lucide/svelte/icons/user-round';
	import { BitsConfig, mergeProps } from 'bits-ui';
	import * as Breadcrumb from '#lib/components/ui/breadcrumb/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import { Kbd } from '#lib/components/ui/kbd/index.js';
	import * as Sheet from '#lib/components/ui/sheet/index.js';
	import * as Tooltip from '#lib/components/ui/tooltip/index.js';
	import type { AppShellProps, NavItem } from './app-shell.js';
	import BrandMark from './brand-mark.svelte';
	import PersonAvatar from './person-avatar.svelte';
	import { appearance, chooseTheme } from '#lib/appearance.svelte.js';
	import { branding } from '#lib/branding.svelte.js';
	import BannerList from '#lib/features/banners/banner-list.svelte';

	let {
		user,
		navLabel,
		nav,
		back,
		breadcrumbs,
		onSignOut,
		accountHref,
		onSearch,
		width = 'content',
		mobileHeader,
		children
	}: AppShellProps = $props();

	const STORAGE_KEY = 'kurogane:sidebar-collapsed';
	const uid = $props.id();

	function readCollapsed(): boolean {
		try {
			return localStorage.getItem(STORAGE_KEY) === '1';
		} catch {
			return false;
		}
	}

	let collapsed = $state(readCollapsed());
	let menuOpen = $state(false);

	// Menus, tooltips and dialogs opened from the shell or from the page inside it are
	// rendered here, inside the main landmark, instead of loose at the end of the body.
	let floating = $state<HTMLDivElement>();

	function toggleCollapsed() {
		collapsed = !collapsed;
		try {
			localStorage.setItem(STORAGE_KEY, collapsed ? '1' : '0');
		} catch {
			// Storage can be blocked. The choice then lasts for this visit only.
		}
	}

	afterNavigate(() => {
		menuOpen = false;
	});

	// The shell stays while the page changes. The sheet must then not hand the focus back to
	// the menu button, but leave it where the navigation puts it.
	let followed = false;

	// A link to a place on the same page is not a navigation, so links close the sheet too.
	function closeMenu() {
		followed = menuOpen;
		menuOpen = false;
	}

	function onkeydown(event: KeyboardEvent) {
		if (!onSearch || event.altKey || event.shiftKey || event.key.toLowerCase() !== 'k') return;
		if (!event.ctrlKey && !event.metaKey) return;
		event.preventDefault();
		onSearch();
	}

	// On a short screen the later pages are below the edge of the menu, so it scrolls to the open one.
	// These two change only with the page or the list, not with each update of the server.
	const navItems = $derived(nav.flatMap((group) => group.items));
	const openHref = $derived(navItems.find((item) => item.current)?.href);
	const navCount = $derived(navItems.length);
	function showCurrent(menu: HTMLElement) {
		const link = openHref && navCount > 0 && menu.querySelector('[aria-current="page"]');
		if (!link) return;
		const [outer, inner] = [menu.getBoundingClientRect(), link.getBoundingClientRect()];
		if (inner.top < outer.top || inner.bottom > outer.bottom) {
			menu.scrollTop += inner.top + inner.height / 2 - (outer.top + outer.height / 2);
		}
	}

	const initial = $derived(user.username.slice(0, 1).toUpperCase());
	const otherTheme = $derived(appearance.theme === 'dark' ? 'light' : 'dark');
	const themeLabel = $derived(`Switch to ${otherTheme} theme`);

	const itemClass =
		'flex h-8 items-center gap-2.5 rounded-md px-2.5 text-text-secondary hover:bg-raised hover:text-text aria-[current=page]:bg-selected aria-[current=page]:text-text pointer-coarse:h-11 [&_svg]:size-4 [&_svg]:shrink-0 aria-[current=page]:[&_svg]:text-copper';
	const railItemClass = 'w-8 justify-center px-0 pointer-coarse:w-11';
</script>

{#snippet navLink(item: NavItem, railed: boolean)}
	{const Icon = $derived(item.icon)}
	<Tooltip.Root disabled={!railed}>
		<Tooltip.Trigger>
			{#snippet child({ props })}
				<a
					{...mergeProps(props, { onclick: closeMenu })}
					href={item.href}
					aria-current={item.current ? 'page' : undefined}
					class={[itemClass, railed && railItemClass]}
				>
					<Icon />
					<span class={railed ? 'sr-only' : 'truncate'}>{item.label}</span>
				</a>
			{/snippet}
		</Tooltip.Trigger>
		<Tooltip.Content side="right" sideOffset={8}>{item.label}</Tooltip.Content>
	</Tooltip.Root>
{/snippet}

{#snippet menuLink(href: string, Icon: NavItem['icon'], label: string)}
	<DropdownMenu.Item>
		{#snippet child({ props })}
			<a {...mergeProps(props, { onclick: closeMenu })} {href}>
				<Icon />
				{label}
			</a>
		{/snippet}
	</DropdownMenu.Item>
{/snippet}

{#snippet iconButton(label: string, Icon: NavItem['icon'], onclick: () => void)}
	<Tooltip.Root>
		<Tooltip.Trigger>
			{#snippet child({ props })}
				<Button
					{...mergeProps(props, { onclick })}
					variant="ghost"
					size="icon-sm"
					class="text-text-secondary"
					aria-label={label}
				>
					<Icon />
				</Button>
			{/snippet}
		</Tooltip.Trigger>
		<Tooltip.Content side="top" sideOffset={8}>{label}</Tooltip.Content>
	</Tooltip.Root>
{/snippet}

{#snippet sidebar(variant: 'desktop' | 'sheet')}
	{const railed = $derived(variant === 'desktop' && collapsed)}
	<div class="flex h-full flex-col gap-6 px-3 py-4">
		<div class={railed ? 'flex flex-col items-center gap-3' : 'flex items-center justify-between'}>
			<a
				href={resolve('/(app)')}
				class={['flex items-center gap-2.5 rounded-md pointer-coarse:h-11', !railed && 'px-1.5']}
			>
				<BrandMark />
				<!-- A logo already says the name, as its alt text. -->
				<span
					aria-hidden={branding.logo ? 'true' : undefined}
					class={railed
						? 'sr-only'
						: 'min-w-0 truncate text-[15px] font-semibold tracking-[-0.01em]'}
				>
					{branding.name}
				</span>
			</a>
			{#if variant === 'desktop'}
				<Button
					variant="ghost"
					size="icon-sm"
					class="text-text-secondary"
					aria-label={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
					onclick={toggleCollapsed}
				>
					<PanelLeftIcon />
				</Button>
			{/if}
		</div>

		<nav
			{@attach showCurrent}
			aria-label={navLabel}
			class="flex min-h-0 flex-1 flex-col overflow-y-auto"
		>
			{#if back}
				<a
					href={back.href}
					class={[itemClass, 'mb-2 shrink-0', railed && railItemClass]}
					onclick={closeMenu}
				>
					<ChevronLeftIcon />
					<span class={railed ? 'sr-only' : 'truncate'}>{back.label}</span>
				</a>
			{/if}
			{#each nav as group, index (index)}
				{const labelId = $derived(`${uid}-${variant}-${index}`)}
				{#if railed && index > 0}
					<div class="my-2 border-t border-border-subtle"></div>
				{/if}
				{#if group.label}
					<p
						id={labelId}
						class={railed ? 'sr-only' : 'px-2.5 pt-4 pb-1.5 text-xs text-text-tertiary'}
					>
						{group.label}
					</p>
				{/if}
				<ul aria-labelledby={group.label ? labelId : undefined} class="flex flex-col gap-px">
					{#each group.items as item (item.href)}
						<li>{@render navLink(item, railed)}</li>
					{/each}
				</ul>
			{/each}
		</nav>

		<!-- The line above it runs the full width of the sidebar. -->
		<div class="-mx-3 -mb-4 border-t border-border p-3">
			<div class={['flex items-center gap-1', railed && 'justify-center']}>
				<DropdownMenu.Root>
					<DropdownMenu.Trigger
						class={[
							'flex h-9 min-w-0 items-center gap-2 rounded-md text-left hover:bg-raised data-[state=open]:bg-selected pointer-coarse:h-11',
							railed ? 'w-9 justify-center pointer-coarse:w-11' : 'flex-1 px-1'
						]}
					>
						<PersonAvatar src={user.avatar} initials={initial} class="size-7" />
						<span class={railed ? 'sr-only' : 'min-w-0 flex-1 truncate text-sm text-text'}>
							{user.username}
						</span>
					</DropdownMenu.Trigger>
					<DropdownMenu.Content side="top" align="start" class="max-w-64 min-w-48">
						<DropdownMenu.Label class="wrap-anywhere">
							Signed in as {user.username}
							{#if user.is_admin}<span class="block text-text-tertiary">Admin</span>{/if}
						</DropdownMenu.Label>
						<DropdownMenu.Separator />
						{#if accountHref}
							{@render menuLink(accountHref, UserRoundIcon, 'Account')}
							{@render menuLink(resolve('/(app)/account/activity'), ActivityIcon, 'Activity')}
						{/if}
						{@render menuLink(resolve('/(app)/about'), InfoIcon, 'About')}
						{#if railed}
							<DropdownMenu.Item onSelect={() => chooseTheme(otherTheme)}>
								{#if appearance.theme === 'dark'}<SunIcon />{:else}<MoonIcon />{/if}
								{themeLabel}
							</DropdownMenu.Item>
						{/if}
						<DropdownMenu.Item onSelect={() => void onSignOut()}>
							<LogOutIcon />
							Sign out
						</DropdownMenu.Item>
					</DropdownMenu.Content>
				</DropdownMenu.Root>
				{#if !railed}
					{@render iconButton(themeLabel, appearance.theme === 'dark' ? SunIcon : MoonIcon, () =>
						chooseTheme(otherTheme)
					)}
					{@render iconButton('Sign out', LogOutIcon, () => void onSignOut())}
				{/if}
			</div>
		</div>
	</div>
{/snippet}

<svelte:window {onkeydown} />

<Tooltip.Provider>
	<a
		href="#main"
		class="sr-only rounded-md bg-selected px-3 py-2 text-[13px] font-medium focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50"
	>
		Skip to main content
	</a>

	<div class="flex min-h-svh">
		<aside
			aria-label="Sidebar"
			class={[
				'sticky top-0 hidden h-svh shrink-0 border-r border-border bg-sidebar md:block',
				collapsed ? 'w-14 pointer-coarse:w-17' : 'w-58'
			]}
		>
			<BitsConfig defaultPortalTo={floating}>{@render sidebar('desktop')}</BitsConfig>
		</aside>

		<div class="flex min-w-0 flex-1 flex-col">
			<header class="md:border-b md:border-border">
				<div class="md:hidden">
					{#if mobileHeader}
						<BitsConfig defaultPortalTo={floating}>{@render mobileHeader()}</BitsConfig>
					{:else}
						<div class="flex items-center justify-between pt-4 pr-2 pb-2 pl-4">
							<a
								href={resolve('/(app)')}
								class="flex h-11 min-w-0 items-center gap-2.5 rounded-md text-[15px] font-semibold"
							>
								<BrandMark />
								<span aria-hidden={branding.logo ? 'true' : undefined} class="truncate">
									{branding.name}
								</span>
							</a>
							<div class="flex">
								{#if onSearch}
									<Button
										variant="ghost"
										size="icon"
										class="size-11 text-text-secondary"
										aria-label="Search"
										onclick={() => onSearch?.()}
									>
										<SearchIcon />
									</Button>
								{/if}
								<Button
									variant="ghost"
									size="icon"
									class="size-11 text-text-secondary"
									aria-label="Open menu"
									onclick={() => (menuOpen = true)}
								>
									<MenuIcon />
								</Button>
							</div>
						</div>
					{/if}
				</div>

				<div class="hidden h-14 items-center justify-between gap-3 px-6 md:flex">
					<Breadcrumb.Root aria-label="Breadcrumb" class="min-w-0">
						<Breadcrumb.List class="flex-nowrap gap-2 text-sm text-text-secondary">
							{#each breadcrumbs as crumb, index (index)}
								{#if index > 0}
									<Breadcrumb.Separator class="text-text-tertiary">/</Breadcrumb.Separator>
								{/if}
								<Breadcrumb.Item class="min-w-0">
									{#if index === breadcrumbs.length - 1}
										<Breadcrumb.Page class="truncate">{crumb.label}</Breadcrumb.Page>
									{:else if crumb.href}
										<Breadcrumb.Link
											href={crumb.href}
											class="flex min-w-0 items-center justify-center rounded-sm hover:text-text pointer-coarse:min-h-11 pointer-coarse:min-w-11"
										>
											<span class="truncate">{crumb.label}</span>
										</Breadcrumb.Link>
									{:else}
										<span class="truncate">{crumb.label}</span>
									{/if}
								</Breadcrumb.Item>
							{/each}
						</Breadcrumb.List>
					</Breadcrumb.Root>

					{#if onSearch}
						<button
							type="button"
							class="flex h-(--control-height) w-70 min-w-40 shrink-[100] items-center gap-2 rounded-md border border-border bg-surface pr-2 pl-2.5 text-text-tertiary hover:border-border-strong hover:text-text-secondary"
							onclick={() => onSearch?.()}
						>
							<SearchIcon class="size-4 shrink-0" />
							<span class="min-w-0 flex-1 truncate text-left">Search servers and pages</span>
							<Kbd class="border border-border bg-transparent font-mono text-[11px]">Ctrl K</Kbd>
						</button>
					{/if}
				</div>
			</header>

			<main
				id="main"
				tabindex="-1"
				class={[
					'min-w-0 flex-1 outline-none',
					width === 'full'
						? 'flex min-h-0 flex-col'
						: 'mx-auto flex w-full max-w-[1240px] flex-col gap-5 px-4 py-4 md:px-6 md:py-8'
				]}
			>
				<BannerList class={width === 'full' ? 'px-4 pt-3 md:px-6' : undefined} />
				<BitsConfig defaultPortalTo={floating}>{@render children()}</BitsConfig>
				<div bind:this={floating} class="fixed top-0 left-0 z-50"></div>
			</main>
		</div>
	</div>

	<Sheet.Root bind:open={menuOpen}>
		<Sheet.Content
			side="left"
			class="gap-0 bg-sidebar p-0 data-[side=left]:w-72"
			portalProps={{ to: floating }}
			onCloseAutoFocus={(event) => {
				if (followed) event.preventDefault();
				followed = false;
			}}
		>
			<Sheet.Header class="sr-only">
				<Sheet.Title>Menu</Sheet.Title>
				<Sheet.Description>Navigation and your account.</Sheet.Description>
			</Sheet.Header>
			<BitsConfig defaultPortalTo={floating}>{@render sidebar('sheet')}</BitsConfig>
		</Sheet.Content>
	</Sheet.Root>
</Tooltip.Provider>
