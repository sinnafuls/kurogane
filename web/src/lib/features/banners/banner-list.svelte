<!--
	Up to three banners at the top of the main area, and the rest behind a count. A banner's kind is
	told by an icon and a word as well as by colour.
-->
<script lang="ts">
	import InfoIcon from '@lucide/svelte/icons/info';
	import TriangleAlertIcon from '@lucide/svelte/icons/triangle-alert';
	import WrenchIcon from '@lucide/svelte/icons/wrench';
	import XIcon from '@lucide/svelte/icons/x';
	import { tick } from 'svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import BannerText from './banner-text.svelte';
	import { banners, dismissBanner, type Banner } from './banners.svelte.js';
	import { plain } from './markdown.js';

	let { class: className }: { class?: string } = $props();

	const SHOWN = 3;
	const KINDS = {
		info: { word: 'Information', icon: InfoIcon, colour: 'text-text-secondary' },
		warning: { word: 'Warning', icon: TriangleAlertIcon, colour: 'text-warning' },
		maintenance: { word: 'Maintenance', icon: WrenchIcon, colour: 'text-copper' }
	};
	// In the time zone of the person's browser.
	const times = new Intl.DateTimeFormat('en-GB', {
		day: 'numeric',
		month: 'long',
		hour: '2-digit',
		minute: '2-digit',
		timeZoneName: 'short'
	});

	let all = $state(false);
	let region = $state<HTMLElement>();

	const rest = $derived(banners.list.length - SHOWN);
	const shown = $derived(all ? banners.list : banners.list.slice(0, SHOWN));

	async function dismiss(banner: Banner, at: number) {
		await dismissBanner(banner.id);
		await tick();
		// The button is gone: on to the next one, or to the page.
		const buttons = region?.querySelectorAll<HTMLElement>('[data-dismiss]');
		const next = buttons?.[Math.min(at, buttons.length - 1)];
		if (document.activeElement === document.body) {
			(next ?? document.getElementById('main'))?.focus();
		}
	}
</script>

{#if banners.list.length > 0}
	<section bind:this={region} aria-label="Announcements" class={['flex flex-col gap-2', className]}>
		<ul class="flex flex-col gap-2">
			{#each shown as banner, index (banner.id)}
				{const kind = $derived(KINDS[banner.kind])}
				{const Icon = $derived(kind.icon)}
				<li
					class="flex items-start gap-2.5 rounded-lg border border-border bg-surface py-2 pr-2 pl-3"
				>
					<Icon aria-hidden="true" class={['mt-1 size-4 shrink-0', kind.colour]} />
					<div class="min-w-0 flex-1 py-0.5 text-[13px] wrap-anywhere">
						<p>
							<span class={['font-medium', kind.colour]}>{kind.word}:</span>
							<strong class="font-semibold"><bdi>{plain(banner.title)}</bdi></strong>
						</p>
						{#if banner.text}
							<p class="text-text-secondary"><BannerText text={banner.text} /></p>
						{/if}
						{#if banner.kind === 'maintenance'}
							<p class="text-xs text-text-tertiary">
								{times.formatRange(new Date(banner.from), new Date(banner.until))}
							</p>
						{/if}
					</div>
					<Button
						data-dismiss
						variant="ghost"
						size="icon-sm"
						class="shrink-0 text-text-secondary pointer-coarse:size-11"
						aria-label={`Dismiss: ${plain(banner.title)}`}
						onclick={() => void dismiss(banner, index)}
					>
						<XIcon />
					</Button>
				</li>
			{/each}
		</ul>
		{#if rest > 0}
			<Button
				variant="ghost"
				size="sm"
				class="self-start text-text-secondary pointer-coarse:h-11"
				aria-expanded={all}
				onclick={() => (all = !all)}
			>
				{all ? 'Show fewer' : rest === 1 ? '1 more announcement' : `${rest} more announcements`}
			</Button>
		{/if}
	</section>
{/if}
