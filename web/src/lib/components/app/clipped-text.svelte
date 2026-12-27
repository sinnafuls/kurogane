<!--
	One line of text that is cut where it does not fit. Text that is cut becomes a button that
	shows all of it: when the pointer rests on it, with Enter or Space, and with a tap. Text
	that fits stays plain text and adds no tab stop.
-->
<script lang="ts">
	import * as Popover from '#lib/components/ui/popover/index.js';

	interface Props {
		text: string;
		/** Names the full text when it is shown, such as "Problem with survival-smp". */
		label: string;
		class?: string;
		/** For the full text, such as the font it is in. */
		contentClass?: string;
	}

	let { text, label, class: className = '', contentClass = '' }: Props = $props();

	let element = $state<HTMLElement | null>(null);
	let cut = $state(false);

	$effect(() => {
		const measured = element;
		// Read here, so that another text is measured too.
		void text;
		if (!measured) return;
		const measure = () => {
			cut = measured.scrollWidth > measured.clientWidth;
		};
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(measured);
		return () => observer.disconnect();
	});
</script>

{#if cut}
	<Popover.Root>
		<Popover.Trigger
			bind:ref={element}
			openOnHover
			openDelay={300}
			closeDelay={100}
			class="block max-w-full cursor-default truncate rounded-sm text-left {className}"
		>
			{text}
		</Popover.Trigger>
		<!-- Focus stays on the text: there is nothing in the popover to operate. -->
		<Popover.Content
			aria-label={label}
			align="start"
			class="w-auto max-w-xs px-2.5 py-2 text-[13px] leading-5 wrap-anywhere {contentClass}"
			onOpenAutoFocus={(event) => event.preventDefault()}
		>
			{text}
		</Popover.Content>
	</Popover.Root>
{:else}
	<span bind:this={element} class="block truncate {className}">{text}</span>
{/if}
