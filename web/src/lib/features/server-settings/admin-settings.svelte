<!-- The part of a server's settings that only admins have. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { UserEntry } from '#lib/api/accounts.js';
	import type { Mount, Result, Server, UpdateServer } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { limitRules, parseLimit, type LimitKind } from '#lib/features/servers/new-server.js';
	import type { SettingsApi } from './api.js';
	import SettingsSection from './settings-section.svelte';

	interface Props {
		api: SettingsApi;
		server: Server;
		onChanged: () => void;
	}

	let { api, server, onChanged }: Props = $props();

	const uid = $props.id();

	let users = $state.raw<UserEntry[]>();
	let mounts = $state.raw<Mount[]>();
	let chosen = $state<string[]>([]);
	let failure = $state.raw<Extract<Result<unknown>, { ok: false }>>();

	async function load() {
		failure = undefined;
		const [people, all, assigned] = await Promise.all([api.users(), api.mounts(), api.assigned()]);
		if (!people.ok) failure = people;
		else if (!all.ok) failure = all;
		else if (!assigned.ok) failure = assigned;
		else {
			users = people.data.items;
			chosen = assigned.data.map((mount) => mount.id);
			// A server can only have the mounts of its node.
			mounts = all.data.filter(
				(mount) => mount.node_ids.includes(server.node.id) || chosen.includes(mount.id)
			);
		}
	}

	onMount(() => void load());

	// As with the name, a field follows the panel until it is typed in.
	const inUnit = (kind: LimitKind, value: number) => String(value / limitRules[kind].unit);
	const storedOwner = $derived(server.owner_id);
	const storedMemory = $derived(inUnit('memory', server.limits.memory_bytes));
	const storedCpu = $derived(inUnit('cpu', server.limits.cpu_percent));
	const storedDisk = $derived(inUnit('disk', server.limits.disk_bytes));
	const storedTags = $derived(server.tags.join(', '));
	let owner = $derived(storedOwner);
	let memory = $derived(storedMemory);
	let cpu = $derived(storedCpu);
	let disk = $derived(storedDisk);
	let tags = $derived(storedTags);

	/** Which form is on its way, and what the panel said about the last one sent. */
	let pending = $state('');
	let errors = $state<Record<string, string>>({});
	let suspending = $state(false);

	async function send(form: string, call: () => Promise<Result<unknown>>, done: string) {
		if (pending) return;
		pending = form;
		errors = {};
		const result = await call();
		pending = '';
		if (result.ok) {
			toast(done);
			onChanged();
		} else if (Object.keys(result.fields).length > 0) errors = result.fields;
		else if (result.code !== 'unauthenticated') toast.error(result.message);
	}

	const change = (form: string, body: UpdateServer, done: string) =>
		send(form, () => api.change(body), done);

	function saveOwner(event: SubmitEvent) {
		event.preventDefault();
		void change('owner', { owner_id: owner }, 'Owner changed');
	}

	function saveLimits(event: SubmitEvent) {
		event.preventDefault();
		const limits: NonNullable<UpdateServer['limits']> = {};
		const wrong: Record<string, string> = {};
		// Only what was changed is sent, so that nothing is rounded on the way.
		for (const [kind, key, text, stored] of [
			['memory', 'memory_bytes', memory, storedMemory],
			['cpu', 'cpu_percent', cpu, storedCpu],
			['disk', 'disk_bytes', disk, storedDisk]
		] as const) {
			if (text === stored) continue;
			const parsed = parseLimit(kind, text);
			if ('error' in parsed) wrong[limitRules[kind].field] = parsed.error;
			else limits[key] = parsed.value;
		}
		if (Object.keys(wrong).length > 0) errors = wrong;
		else void change('limits', { limits }, 'Limits saved');
	}

	function saveTags(event: SubmitEvent) {
		event.preventDefault();
		// shortcut: a tag cannot hold a comma here; upgrade when someone needs one that does.
		const list = tags
			.split(',')
			.map((tag) => tag.trim())
			.filter(Boolean);
		void change('tags', { tags: list }, 'Tags saved');
	}

	function saveMounts(event: SubmitEvent) {
		event.preventDefault();
		void send('mounts', () => api.assign(chosen), 'Mounts saved. They apply at the next start.');
	}
</script>

<LoadState what="admin settings" {failure} loading={!users} onRetry={() => void load()}>
	<SettingsSection
		title="Owner"
		description="The new owner is taken off the members. The old one keeps no access."
	>
		<form novalidate onsubmit={saveOwner} class="flex flex-col items-start gap-3">
			<SelectField label="Owner" bind:value={owner} error={errors.owner_id}>
				{#each users ?? [] as entry (entry.user.id)}
					<option value={entry.user.id}>{entry.user.username} ({entry.user.email})</option>
				{/each}
			</SelectField>
			<Button type="submit" loading={pending === 'owner'}>Change owner</Button>
		</form>
	</SettingsSection>

	<SettingsSection title="Limits" description="New limits apply from the server's next start.">
		<form novalidate onsubmit={saveLimits} class="flex flex-col items-start gap-3">
			<div class="grid w-full gap-3 sm:grid-cols-3">
				<TextField
					label="Memory (GB)"
					type="number"
					mono
					bind:value={memory}
					error={errors['limits.memory_bytes']}
				/>
				<TextField
					label="CPU (cores)"
					type="number"
					mono
					bind:value={cpu}
					error={errors['limits.cpu_percent']}
				/>
				<TextField
					label="Disk (GB)"
					type="number"
					mono
					bind:value={disk}
					error={errors['limits.disk_bytes']}
				/>
			</div>
			<Button type="submit" loading={pending === 'limits'}>Save limits</Button>
		</form>
	</SettingsSection>

	<SettingsSection title="Tags" description="Labels to find servers by in the list.">
		<form novalidate onsubmit={saveTags} class="flex flex-col items-start gap-3">
			<TextField
				label="Tags"
				bind:value={tags}
				error={errors.tags}
				hint="Up to 10, separated by commas."
			/>
			<Button type="submit" loading={pending === 'tags'}>Save tags</Button>
		</form>
	</SettingsSection>

	<SettingsSection
		title="Mounts"
		description="Directories of the node that show inside the server."
	>
		{#if mounts?.length}
			<form novalidate onsubmit={saveMounts} class="flex flex-col items-start gap-3">
				<ul aria-label="Mounts" class="flex flex-col gap-3">
					{#each mounts as mount (mount.id)}
						<li class="flex items-start gap-3 text-[13px]">
							<Checkbox
								id="{uid}-{mount.id}"
								class="mt-0.5"
								checked={chosen.includes(mount.id)}
								onCheckedChange={(on) => {
									chosen = on ? [...chosen, mount.id] : chosen.filter((id) => id !== mount.id);
								}}
							/>
							<label for="{uid}-{mount.id}" class="flex min-w-0 flex-col wrap-anywhere">
								<span class="font-medium"><UntrustedText text={mount.name} /></span>
								<span class="font-mono text-xs text-text-secondary">
									<UntrustedText text="{mount.source} at {mount.target}" />
								</span>
								{#if mount.read_only}
									<span class="text-xs text-text-secondary">Read only</span>
								{/if}
							</label>
						</li>
					{/each}
				</ul>
				{#if errors.mount_ids}
					<p class="text-[13px] text-danger" role="alert">{errors.mount_ids}</p>
				{/if}
				<Button type="submit" loading={pending === 'mounts'}>Save mounts</Button>
			</form>
		{:else}
			<p class="text-[13px] text-text-secondary">No mount is set up for this server's node.</p>
		{/if}
	</SettingsSection>
</LoadState>

<SettingsSection
	title="Suspension"
	description={server.suspended
		? 'This server is suspended. Only admins may use it.'
		: 'Stops the server and closes it to everyone but admins.'}
>
	<div>
		{#if server.suspended}
			<Button
				loading={pending === 'suspend'}
				onclick={() => send('suspend', () => api.suspend(false), 'Suspension lifted')}
			>
				Lift suspension
			</Button>
		{:else}
			<Button variant="destructive" onclick={() => (suspending = true)}>Suspend server</Button>
		{/if}
	</div>
</SettingsSection>

<ConfirmDialog
	bind:open={suspending}
	title="Suspend {server.name}?"
	description="The server is stopped, open consoles and SFTP sessions close, and only admins may use it until the suspension is lifted."
	action="Suspend server"
	run={async () => {
		const result = await api.suspend(true);
		if (result.ok) {
			toast('Server suspended');
			onChanged();
		}
		return result;
	}}
/>
