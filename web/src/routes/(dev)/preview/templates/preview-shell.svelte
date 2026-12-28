<!-- The shell of the template previews, with links to their states. Loaded only under `vite dev`. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import ServerIcon from '@lucide/svelte/icons/server';
	import type { Snippet } from 'svelte';
	import { toast } from 'svelte-sonner';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { Breadcrumb, NavGroup } from '#lib/components/app/app-shell.js';
	import { viewer } from './sample.js';

	interface Props {
		breadcrumbs: Breadcrumb[];
		/** The states of this page, by the value of `?state=`. Null is the plain one. */
		variants: { state: string | null; label: string }[];
		children: Snippet;
	}

	let { breadcrumbs, variants, children }: Props = $props();

	const list = resolve('/(dev)/preview/templates');
	const variant = $derived(page.url.searchParams.get('state'));

	const nav: NavGroup[] = [
		{ items: [{ label: 'Servers', href: resolve('/(dev)/preview/servers'), icon: ServerIcon }] },
		{
			label: 'Admin',
			items: [
				{ label: 'Nodes', href: `${list}#nodes`, icon: NetworkIcon },
				{ label: 'Templates', href: list, icon: BoxesIcon, current: true }
			]
		}
	];

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<AppShell
	user={viewer}
	navLabel="Main"
	{nav}
	{breadcrumbs}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
>
	{@render children()}

	<footer
		class="mt-auto flex flex-wrap gap-x-4 gap-y-1 border-t border-border-subtle pt-4 text-xs text-text-tertiary"
	>
		<span>Preview with sample data.</span>
		<nav aria-label="Preview states" class="flex flex-wrap gap-x-3">
			{#each variants as option (option.label)}
				<a
					href={option.state ? `${page.url.pathname}?state=${option.state}` : page.url.pathname}
					data-sveltekit-reload
					aria-current={variant === option.state ? 'page' : undefined}
					class="underline-offset-4 hover:text-text hover:underline aria-[current=page]:text-text-secondary"
				>
					{option.label}
				</a>
			{/each}
		</nav>
	</footer>
</AppShell>
