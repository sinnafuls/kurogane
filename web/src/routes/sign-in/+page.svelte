<script lang="ts">
	import { leaveTo } from '#lib/auth/navigate.js';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import IronTile from '#lib/features/sign-in/iron-tile.svelte';
	import SignInForm from '#lib/features/sign-in/sign-in-form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>Sign in · Kurogane</title>
</svelte:head>

<div class="flex min-h-svh">
	<div
		class="hidden min-w-0 flex-[1.2_1_420px] items-center justify-center border-r border-border bg-well lg:flex"
	>
		<IronTile />
	</div>

	<main class="flex min-w-0 flex-[1_1_360px] items-center justify-center px-6 py-12">
		<div class="flex w-full max-w-[340px] flex-col gap-7">
			<div class="flex flex-col gap-1.5">
				<div class="mb-4 lg:hidden">
					<ElementTile symbol="Fe" number={26} size={44} accent />
				</div>
				<h1 class="text-2xl leading-8 font-semibold tracking-[-0.02em]">Sign in to Kurogane</h1>
				<p class="text-text-secondary">Manage your game servers.</p>
			</div>

			<SignInForm onSignedIn={() => leaveTo(data.next)} />

			<p class="text-[13px] text-text-secondary">
				No account? Ask the person who runs this panel for an invite.
			</p>
		</div>
	</main>
</div>
