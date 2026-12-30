<!--
	The picture in the multiplayer list. The browser cuts a square out of a chosen picture and
	scales it to the 64 by 64 that the game wants.
-->
<script lang="ts">
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import { gameApi } from '#lib/api/game.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Slider } from '#lib/components/ui/slider/index.js';
	import SettingsSection from './settings-section.svelte';

	interface Props {
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(gameApi(server.id), onFailure);

	const mayWrite = $derived(server.permissions.includes('files.write'));

	/** The stored icon; empty when there is none. */
	let current = $state('');
	let version = 0;
	let picture = $state.raw<ImageBitmap>();
	let zoom = $state(1);
	let across = $state(0.5);
	let down = $state(0.5);
	let canvas = $state<HTMLCanvasElement | null>(null);
	let input = $state<HTMLInputElement | null>(null);
	let error = $state('');
	let pending = $state(false);
	const uid = $props.id();

	const show = () => (current = `${api.iconUrl}?v=${Date.now()}-${version++}`);
	onMount(show);

	async function choose(file: File | undefined) {
		error = '';
		picture = undefined;
		if (!file) return;
		try {
			picture = await createImageBitmap(file);
		} catch {
			error = 'That file is not a picture the browser can read.';
			return;
		}
		zoom = 1;
		across = down = 0.5;
	}

	$effect(() => {
		const context = canvas?.getContext('2d');
		if (!context || !picture) return;
		const side = Math.min(picture.width, picture.height) / zoom;
		context.imageSmoothingQuality = 'high';
		context.clearRect(0, 0, 64, 64);
		context.drawImage(
			picture,
			(picture.width - side) * across,
			(picture.height - side) * down,
			side,
			side,
			0,
			0,
			64,
			64
		);
	});

	function done() {
		picture = undefined;
		if (input) input.value = '';
	}

	async function upload() {
		pending = true;
		error = '';
		const png = await new Promise<Blob | null>((resolve) => canvas?.toBlob(resolve, 'image/png'));
		const result = png && (await api.uploadIcon(png));
		pending = false;
		if (result?.ok) {
			done();
			show();
			toast('Icon saved. It shows after a restart.');
		} else error = result?.message ?? 'The picture could not be made.';
	}

	async function remove() {
		pending = true;
		error = '';
		const result = await api.removeIcon();
		pending = false;
		if (result.ok) {
			current = '';
			toast('Icon removed. The change shows after a restart.');
		} else error = result.message;
	}
</script>

<SettingsSection
	title="Server icon"
	description="Shown in the multiplayer list. A change shows after a restart."
>
	{#if current}
		<img
			src={current}
			alt="The server’s current icon"
			width="64"
			height="64"
			class="rounded-md border border-border [image-rendering:pixelated]"
			onerror={() => (current = '')}
		/>
	{:else}
		<p class="text-[13px] text-text-secondary">There is no icon to show.</p>
	{/if}
	{#if mayWrite}
		<Field.Field>
			<Field.Label for="{uid}-file">Choose a picture</Field.Label>
			<Input
				bind:ref={input}
				id="{uid}-file"
				type="file"
				accept="image/*"
				onchange={(event) => void choose(event.currentTarget.files?.[0])}
			/>
		</Field.Field>
		{#if picture}
			<div class="flex flex-wrap items-center gap-4">
				<canvas
					bind:this={canvas}
					width="64"
					height="64"
					aria-label="How the icon will look"
					class="size-32 rounded-md border border-border [image-rendering:pixelated]"
				></canvas>
				<div class="flex w-full max-w-64 flex-col gap-2 text-[13px]">
					<label>
						Zoom
						<Slider value={zoom} min={1} max={4} step={0.05} onValueChange={(v) => (zoom = v)} />
					</label>
					<label>
						Left to right
						<Slider
							value={across}
							min={0}
							max={1}
							step={0.01}
							onValueChange={(v) => (across = v)}
						/>
					</label>
					<label>
						Top to bottom
						<Slider value={down} min={0} max={1} step={0.01} onValueChange={(v) => (down = v)} />
					</label>
				</div>
			</div>
			<div class="flex gap-2">
				<Button loading={pending} onclick={upload}>Upload icon</Button>
				<Button variant="outline" onclick={done}>Cancel</Button>
			</div>
		{/if}
		{#if current && !picture}
			<div>
				<Button variant="destructive" loading={pending} onclick={remove}>Remove icon</Button>
			</div>
		{/if}
	{/if}
	{#if error}<p role="alert" class="text-[13px] text-danger">{error}</p>{/if}
</SettingsSection>
