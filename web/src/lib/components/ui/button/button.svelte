<script lang="ts" module>
	import { type VariantProps, tv } from 'tailwind-variants';
	import { cn, type WithElementRef } from '#lib/utils.js';
	import type { HTMLAnchorAttributes, HTMLButtonAttributes } from 'svelte/elements';

	export const buttonVariants = tv({
		base: "group/button relative inline-flex shrink-0 items-center justify-center rounded-md border border-transparent text-[13px] font-medium whitespace-nowrap select-none disabled:pointer-events-none disabled:opacity-50 aria-disabled:pointer-events-none aria-disabled:opacity-50 aria-busy:pointer-events-none aria-invalid:border-danger [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
		variants: {
			variant: {
				default: 'bg-text text-background hover:bg-text/90 active:bg-text/80',
				outline:
					'border-border text-text hover:border-border-strong hover:bg-raised active:bg-selected aria-expanded:border-border-strong aria-expanded:bg-raised',
				secondary:
					'border-border bg-raised text-text hover:border-border-strong hover:bg-selected active:bg-border aria-expanded:border-border-strong aria-expanded:bg-selected',
				ghost:
					'text-text hover:bg-raised active:bg-selected aria-expanded:bg-selected aria-expanded:text-text',
				// The fill stays at or under 11%: above that the text falls below 4.5:1 on a dialog.
				destructive:
					'border-danger/28 bg-danger/8 text-danger hover:border-danger/50 hover:bg-danger/11 active:border-danger/70 active:bg-danger/11',
				link: 'text-text underline-offset-4 hover:underline'
			},
			size: {
				default:
					'h-(--control-height) gap-1.5 px-3 has-data-[icon=inline-end]:pr-2.5 has-data-[icon=inline-start]:pl-2.5',
				xs: 'h-6 gap-1 px-2 text-xs has-data-[icon=inline-end]:pr-1.5 has-data-[icon=inline-start]:pl-1.5 pointer-coarse:h-11 pointer-coarse:px-3',
				sm: 'h-7 gap-1 px-2.5 text-xs has-data-[icon=inline-end]:pr-2 has-data-[icon=inline-start]:pl-2 pointer-coarse:h-11 pointer-coarse:px-3',
				lg: 'h-10 gap-2 px-4 text-sm pointer-coarse:h-11',
				icon: 'size-(--control-height)',
				'icon-xs': 'size-6 pointer-coarse:size-11',
				'icon-sm': 'size-7 pointer-coarse:size-11',
				'icon-lg': 'size-10 pointer-coarse:size-11'
			}
		},
		defaultVariants: {
			variant: 'default',
			size: 'default'
		}
	});

	export type ButtonVariant = VariantProps<typeof buttonVariants>['variant'];
	export type ButtonSize = VariantProps<typeof buttonVariants>['size'];

	export type ButtonProps = WithElementRef<HTMLButtonAttributes> &
		WithElementRef<HTMLAnchorAttributes> & {
			variant?: ButtonVariant;
			size?: ButtonSize;
			/** Shows a spinner in place of the content, keeps the width and ignores clicks. */
			loading?: boolean;
		};
</script>

<script lang="ts">
	import LoaderCircleIcon from '@lucide/svelte/icons/loader-circle';

	let {
		class: className,
		variant = 'default',
		size = 'default',
		ref = $bindable(null),
		href = undefined,
		type = 'button',
		disabled,
		loading = false,
		onclick,
		children,
		...restProps
	}: ButtonProps = $props();

	// A loading button stays focusable, so it is not disabled; its clicks are dropped here.
	function handleClick(event: MouseEvent) {
		if (loading) {
			event.preventDefault();
			event.stopPropagation();
			return;
		}
		(onclick as ((event: MouseEvent) => void) | null | undefined)?.(event);
	}
</script>

{#snippet content()}
	{#if loading}
		<!-- Transparent, not hidden: the label still gives the button its width and its name. -->
		<span class="inline-flex items-center gap-[inherit] opacity-0">{@render children?.()}</span>
		<span class="absolute inset-0 flex items-center justify-center">
			<LoaderCircleIcon class="animate-spin" aria-hidden="true" />
		</span>
	{:else}
		{@render children?.()}
	{/if}
{/snippet}

{#if href}
	<a
		bind:this={ref}
		data-slot="button"
		class={cn(buttonVariants({ variant, size }), className)}
		href={disabled ? undefined : href}
		aria-disabled={disabled}
		aria-busy={loading || undefined}
		role={disabled ? 'link' : undefined}
		tabindex={disabled ? -1 : undefined}
		{...restProps}
		onclick={handleClick}
	>
		{@render content()}
	</a>
{:else}
	<button
		bind:this={ref}
		data-slot="button"
		class={cn(buttonVariants({ variant, size }), className)}
		{type}
		{disabled}
		aria-busy={loading || undefined}
		{...restProps}
		onclick={handleClick}
	>
		{@render content()}
	</button>
{/if}
