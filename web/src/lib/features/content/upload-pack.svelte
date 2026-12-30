<!-- A pack file from the person's computer: put into the server's files, then installed. -->
<script lang="ts">
	import { installUploadedPack, type CurrentPack } from '#lib/api/content.js';
	import { filesApi } from '#lib/api/files.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { heardChange } from '#lib/features/changes/state.svelte.js';
	import PackChoices from './pack-choices.svelte';

	interface Props {
		serverId: string;
		open: boolean;
		current: CurrentPack | null;
		accepted: boolean;
		why: string;
		onFailure: (failure: Failure) => void;
	}

	let { serverId, open = $bindable(false), current, accepted, why, onFailure }: Props = $props();

	const uid = $props.id();
	let files = $state<FileList>();
	let newWorld = $state(false);
	let accept = $state(false);
	let needsEula = $state(false);
	let replace = $state(false);
	let exists = $state(false);
	let sent = $state(0);
	let errors = $state<Record<string, string>>({});
	/** A file that is there already is not sent again after a refusal to install it. */
	let uploaded: File | undefined;

	const file = $derived(files?.[0]);
	const eula = $derived(!accepted || needsEula);

	async function submit(): Promise<Result<unknown> | undefined> {
		if (!file || !/\.(mrpack|zip)$/i.test(file.name)) {
			errors = { path: 'Choose a .mrpack or a CurseForge .zip.' };
			return undefined;
		}
		if (eula && !accept) {
			errors = { accept_eula: 'Accept the Minecraft EULA to go on.' };
			return undefined;
		}
		const path = `/${file.name}`;
		if (uploaded !== file) {
			const upload = filesApi(serverId).upload(path, file, replace, (bytes) => (sent = bytes));
			const result = await upload.done;
			sent = 0;
			if (!result.ok) {
				onFailure(result);
				exists = result.code === 'file_exists';
				return result;
			}
			uploaded = file;
		}
		const result = await installUploadedPack(serverId, {
			path,
			new_world: newWorld,
			accept_eula: accept
		});
		if (result.ok) heardChange(serverId, result.data);
		else {
			onFailure(result);
			if (result.fields.accept_eula) needsEula = true;
		}
		return result;
	}
</script>

<FormDialog
	bind:open
	title="Upload a pack file"
	description="A .mrpack or a CurseForge .zip. It is put into the server's files and installed from there."
	action="Upload and install"
	blocked={why}
	bind:errors
	{submit}
	class="sm:max-w-[560px]"
>
	<div class="flex flex-col gap-4 text-[13px]">
		<Field.Field>
			<Field.Label for="{uid}-file">Pack file</Field.Label>
			<Input
				id="{uid}-file"
				type="file"
				accept=".mrpack,.zip"
				bind:files
				aria-invalid={errors.path ? 'true' : undefined}
			/>
			{#if errors.path}<Field.Error>{errors.path}</Field.Error>{/if}
		</Field.Field>
		{#if exists}
			<Field.Field orientation="horizontal">
				<Checkbox id="{uid}-replace" bind:checked={replace} />
				<Field.Label for="{uid}-replace">Replace the file of that name on the server</Field.Label>
			</Field.Field>
		{/if}
		<PackChoices
			{current}
			same={false}
			{eula}
			bind:newWorld
			bind:accept
			error={errors.accept_eula}
		/>
		{#if sent > 0 && file}
			<p role="status">Uploading: {Math.round((sent / file.size) * 100)}%</p>
		{/if}
	</div>
</FormDialog>
