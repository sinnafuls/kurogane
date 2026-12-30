<!--
	A person's picture, or their initials while they have none. It is decoration: the name is
	written or said beside it.
-->
<script lang="ts">
	import * as Avatar from '#lib/components/ui/avatar/index.js';
	import { cn } from '#lib/utils.js';

	interface Props {
		src: string | null | undefined;
		initials: string;
		/** Size and shape. */
		class?: string;
	}

	let { src, initials, class: className }: Props = $props();
</script>

<!-- Anew for every picture: the root would go on counting a removed one as loaded. -->
{#key src}
	<Avatar.Root aria-hidden="true" class={cn('overflow-hidden', className)}>
		{#if src}
			<Avatar.Image {src} alt="" class="rounded-[inherit]" />
		{/if}
		<Avatar.Fallback class="rounded-[inherit] text-xs">{initials}</Avatar.Fallback>
	</Avatar.Root>
{/key}
