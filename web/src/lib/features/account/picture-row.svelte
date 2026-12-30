<!-- The person's own picture: choosing or removing it, which is saved at once. -->
<script lang="ts">
	import { tick } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { AccountApi } from '#lib/api/accounts.js';
	import type { User } from '#lib/api/client.js';
	import PersonAvatar from '#lib/components/app/person-avatar.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { squarePicture } from './square-picture.js';

	interface Props {
		api: AccountApi;
		user: User;
		onChanged: (user: User) => void;
	}

	let { api, user, onChanged }: Props = $props();

	const uid = $props.id();
	let input = $state<HTMLInputElement | null>(null);
	let choose = $state<HTMLButtonElement | null>(null);
	let busy = $state<'saving' | 'removing'>();
	let message = $state('');

	async function save(file?: File) {
		if (busy) return;
		busy = file ? 'saving' : 'removing';
		message = '';
		const png = file && (await squarePicture(file));
		if (file && !png) {
			message = 'That file cannot be read as a picture. Choose a JPEG, PNG, WebP or GIF.';
		} else {
			const result = png ? await api.setAvatar(png) : await api.removeAvatar();
			if (result.ok) {
				onChanged(result.data);
				toast(png ? 'Picture saved' : 'Picture removed');
			} else message = result.fields.avatar ?? result.message;
		}
		busy = undefined;
		if (input) input.value = '';
		if (!file && !message) {
			// The button that was pressed is gone.
			await tick();
			choose?.focus();
		}
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="rounded-lg border border-border bg-surface px-4 py-4 sm:px-5"
>
	<div class="flex flex-wrap items-center gap-3">
		<PersonAvatar
			src={user.avatar}
			initials={user.username.slice(0, 1).toUpperCase()}
			class="size-11"
		/>
		<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
			<h2 id="{uid}-title" class="text-[15px] leading-[22px] font-semibold">Picture</h2>
			<p class="text-[13px] text-text-secondary">
				Cut to a square in your browser. Only the pixels are sent, not where a photo was taken.
			</p>
		</div>
		<input
			bind:this={input}
			type="file"
			accept="image/*"
			class="hidden"
			aria-label="Picture file"
			onchange={(event) => {
				const file = event.currentTarget.files?.[0];
				if (file) void save(file);
			}}
		/>
		<div class="flex flex-wrap gap-2">
			<Button
				bind:ref={choose}
				variant="secondary"
				loading={busy === 'saving'}
				disabled={busy === 'removing'}
				onclick={() => input?.click()}
			>
				Choose picture
			</Button>
			{#if user.avatar}
				<Button
					variant="destructive"
					loading={busy === 'removing'}
					disabled={busy === 'saving'}
					onclick={() => save()}
				>
					Remove <span class="sr-only">picture</span>
				</Button>
			{/if}
		</div>
	</div>
	<p role="alert" class="text-[13px] text-danger not-empty:mt-2">{message}</p>
</section>
