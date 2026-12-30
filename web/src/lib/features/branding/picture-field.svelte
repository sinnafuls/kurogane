<!-- The logo or the icon: what is there, and choosing or removing it, which is saved at once. -->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { Button } from '#lib/components/ui/button/index.js';
	import { showBranding, type Branding } from '#lib/branding.svelte.js';
	import { brandingApi, type Picture } from './api.js';

	interface Props {
		part: Picture;
		title: string;
		hint: string;
		src: string | null;
		onSaved: (next: Branding) => void;
		onSessionEnded: () => void;
	}

	let { part, title, hint, src, onSaved, onSessionEnded }: Props = $props();

	const uid = $props.id();
	let input = $state<HTMLInputElement | null>(null);
	let busy = $state(false);
	let message = $state('');

	async function save(file?: File) {
		if (busy) return;
		busy = true;
		message = '';
		const result = file
			? await brandingApi.setPicture(part, file)
			: await brandingApi.removePicture(part);
		busy = false;
		if (input) input.value = '';
		if (result.ok) {
			showBranding(result.data);
			onSaved(result.data);
			toast(`${title} ${file ? 'saved' : 'removed'}`);
			return;
		}
		if (result.code === 'unauthenticated') onSessionEnded();
		message = result.fields[part] ?? result.message;
	}
</script>

<section aria-labelledby="{uid}-title" class="flex flex-col gap-2">
	<h2 id="{uid}-title" class="text-sm font-medium">{title}</h2>
	<p class="text-[13px] text-text-secondary">{hint}</p>
	<div class="flex flex-wrap items-center gap-3">
		{#if src}
			<img
				{src}
				alt="The {title.toLowerCase()} as it is now"
				class="h-11 max-w-40 rounded-md border border-border object-contain p-1"
			/>
		{/if}
		<input
			bind:this={input}
			type="file"
			accept="image/png"
			class="hidden"
			aria-label="{title} file"
			onchange={(event) => {
				const file = event.currentTarget.files?.[0];
				if (file) void save(file);
			}}
		/>
		<Button variant="secondary" loading={busy} onclick={() => input?.click()}>
			Choose {title.toLowerCase()}
		</Button>
		{#if src}
			<Button variant="destructive" disabled={busy} onclick={() => save()}>
				Remove {title.toLowerCase()}
			</Button>
		{/if}
	</div>
	<p role="alert" class="text-[13px] text-danger">{message}</p>
</section>
