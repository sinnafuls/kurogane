<script lang="ts">
	import { page } from '$app/state';
	import ActivityIcon from '@lucide/svelte/icons/activity';
	import LayersIcon from '@lucide/svelte/icons/layers';
	import MessageSquareIcon from '@lucide/svelte/icons/message-square';
	import MousePointerClickIcon from '@lucide/svelte/icons/mouse-pointer-click';
	import PaletteIcon from '@lucide/svelte/icons/palette';
	import RulerIcon from '@lucide/svelte/icons/ruler';
	import SquareRoundCornerIcon from '@lucide/svelte/icons/square-round-corner';
	import TableIcon from '@lucide/svelte/icons/table-2';
	import TextCursorInputIcon from '@lucide/svelte/icons/text-cursor-input';
	import ToggleLeftIcon from '@lucide/svelte/icons/toggle-left';
	import TypeIcon from '@lucide/svelte/icons/type';
	import { toast } from 'svelte-sonner';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { NavGroup } from '#lib/components/app/app-shell.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { Toaster } from '#lib/components/ui/sonner/index.js';
	import Controls from './controls.svelte';
	import Display from './display.svelte';
	import Overlays from './overlays.svelte';
	import Tokens from './tokens.svelte';

	const groups = [
		{
			label: 'Tokens',
			items: [
				{ label: 'Colours', id: 'colours', icon: PaletteIcon },
				{ label: 'Type', id: 'type', icon: TypeIcon },
				{ label: 'Spacing', id: 'spacing', icon: RulerIcon },
				{ label: 'Radii', id: 'radii', icon: SquareRoundCornerIcon }
			]
		},
		{
			label: 'Components',
			items: [
				{ label: 'Buttons', id: 'buttons', icon: MousePointerClickIcon },
				{ label: 'Inputs', id: 'inputs', icon: TextCursorInputIcon },
				{ label: 'Toggles and tabs', id: 'toggles', icon: ToggleLeftIcon },
				{ label: 'Status and data', id: 'status', icon: ActivityIcon },
				{ label: 'Table', id: 'table', icon: TableIcon },
				{ label: 'Feedback', id: 'feedback', icon: MessageSquareIcon },
				{ label: 'Menus and dialogs', id: 'overlays', icon: LayersIcon }
			]
		}
	];

	const current = $derived(page.url.hash.slice(1) || 'colours');

	const nav: NavGroup[] = $derived(
		groups.map((group) => ({
			label: group.label,
			items: group.items.map((item) => ({
				label: item.label,
				href: `#${item.id}`,
				icon: item.icon,
				current: item.id === current
			}))
		}))
	);

	let paletteOpen = $state(false);

	function onkeydown(event: KeyboardEvent) {
		if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
			event.preventDefault();
			paletteOpen = !paletteOpen;
		}
	}
</script>

<svelte:window {onkeydown} />

<svelte:head>
	<title>Design system · Kurogane</title>
</svelte:head>

<AppShell
	user={{ username: 'ada', is_admin: true }}
	navLabel="Design system"
	{nav}
	breadcrumbs={[{ label: 'Kurogane', href: '#colours' }, { label: 'Design system' }]}
	onSignOut={() => void toast('Sign out was chosen', { toasterId: 'design' })}
	onSearch={() => (paletteOpen = true)}
>
	<PageHeader
		title="Design system"
		description="Every token and every component in every state. This page exists in development builds only."
	/>
	<div class="flex flex-col gap-10 pt-3" data-design-page="kg-design-system-specimens">
		<Tokens />
		<Controls />
		<Display />
		<Overlays bind:paletteOpen />
	</div>
</AppShell>

<Toaster id="design" />
