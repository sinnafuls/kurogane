<!-- Links to the states of a preview, by the value of `?state=`. Loaded only under `vite dev`. -->
<script lang="ts">
	import { page } from '$app/state';

	interface Props {
		/** Null is the plain one. */
		variants: { state: string | null; label: string }[];
		class?: string;
	}

	let { variants, class: className }: Props = $props();

	const variant = $derived(page.url.searchParams.get('state'));
</script>

<footer
	class={[
		'flex flex-wrap gap-x-4 gap-y-1 border-t border-border-subtle pt-4 text-xs text-text-tertiary',
		className
	]}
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
