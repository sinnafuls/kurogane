<script lang="ts" module>
	import { type VariantProps, tv } from 'tailwind-variants';

	export const toggleVariants = tv({
		base: "group/toggle inline-flex items-center justify-center gap-1.5 rounded-md border border-transparent text-[13px] font-medium whitespace-nowrap text-text-secondary hover:bg-raised hover:text-text disabled:pointer-events-none disabled:opacity-50 aria-invalid:border-danger aria-pressed:bg-selected aria-pressed:text-text data-[state=on]:bg-selected data-[state=on]:text-text [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
		variants: {
			variant: {
				default: 'bg-transparent',
				outline:
					'border-border bg-transparent hover:border-border-strong aria-pressed:border-border-strong data-[state=on]:border-border-strong'
			},
			size: {
				default: 'h-(--control-height) min-w-(--control-height) px-3',
				sm: "h-7 min-w-7 px-2.5 text-xs pointer-coarse:h-11 pointer-coarse:min-w-11 [&_svg:not([class*='size-'])]:size-3.5",
				lg: 'h-10 min-w-10 px-3.5 pointer-coarse:h-11'
			}
		},
		defaultVariants: {
			variant: 'default',
			size: 'default'
		}
	});

	export type ToggleVariant = VariantProps<typeof toggleVariants>['variant'];
	export type ToggleSize = VariantProps<typeof toggleVariants>['size'];
	export type ToggleVariants = VariantProps<typeof toggleVariants>;
</script>

<script lang="ts">
	import { Toggle as TogglePrimitive } from 'bits-ui';
	import { cn } from '#lib/utils.js';

	let {
		ref = $bindable(null),
		pressed = $bindable(false),
		class: className,
		size = 'default',
		variant = 'default',
		...restProps
	}: TogglePrimitive.RootProps & {
		variant?: ToggleVariant;
		size?: ToggleSize;
	} = $props();
</script>

<TogglePrimitive.Root
	bind:ref
	bind:pressed
	data-slot="toggle"
	class={cn(toggleVariants({ variant, size }), className)}
	{...restProps}
/>
