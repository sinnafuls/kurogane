<!--
	The members page of design 17: who the server is shared with on the left, and what the
	chosen person may do on the right. It asks the panel through `api`, and offers nothing the
	panel would refuse: what the viewer may not give or take is shown disabled, with the reason.
-->
<script lang="ts">
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount, tick } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Member, MemberInvitesApi, MembersApi } from '#lib/api/accounts.js';
	import type { User } from '#lib/api/client.js';
	import type { Permission } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import PermissionGrid from '#lib/features/permissions/permission-grid.svelte';
	import {
		ALL,
		FOR_MEMBERS,
		ordered,
		permissionSummary
	} from '#lib/features/permissions/permissions.js';
	import AddMemberDialog from './add-member-dialog.svelte';
	import MemberInvites from './member-invites.svelte';

	interface Props {
		api: MembersApi;
		/** Who is looking. */
		viewer: User;
		/** Given where the panel can send email: invites by address. */
		invites?: MemberInvitesApi;
		/** Called when the viewer has left the server and can no longer see it. */
		onLeft?: () => void;
	}

	let { api, viewer, invites, onLeft }: Props = $props();

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let failure = $state('');
	let forbidden = $state(false);
	let members = $state.raw<Member[]>([]);
	let selectedId = $state<string>();
	let draft = $state<Permission[]>([]);
	let saving = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let adding = $state(false);
	let removing = $state(false);
	/** The member chosen while there were unsaved changes. */
	let wanted = $state<string>();
	let discarding = $state(false);

	let people = $state<HTMLElement | null>(null);
	let detail = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	/**
	 * What a member may do. The owner's list is everything a member can have, with the startup
	 * command exactly when an admin gave it; only that one is read from it.
	 */
	function effective(member: Member): Permission[] {
		if (!member.is_owner) return ordered(member.permissions);
		return FOR_MEMBERS.filter(
			(name) => name !== 'startup.command' || member.permissions.includes('startup.command')
		);
	}

	function choose(id: string | undefined) {
		const member = members.find((other) => other.user_id === id);
		selectedId = member?.user_id;
		draft = member ? effective(member) : [];
		message = '';
	}

	/** The first member, or the owner when the server is shared with nobody. */
	const first = () => (members.find((member) => !member.is_owner) ?? members[0])?.user_id;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		if (!result.ok) {
			forbidden = result.code === 'forbidden';
			failure = result.message;
			status = 'error';
			return;
		}
		members = result.data;
		choose(members.some((member) => member.user_id === selectedId) ? selectedId : first());
		status = 'ready';
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	/** The list again, without blanking the page or touching what is being edited. */
	async function refresh() {
		const result = await api.list();
		if (result.ok) members = result.data;
	}

	const selected = $derived(members.find((member) => member.user_id === selectedId));
	const original = $derived(selected ? effective(selected) : []);
	const dirty = $derived(draft.join() !== original.join());
	const self = $derived(selected?.user_id === viewer.id);

	const viewerOwns = $derived(
		members.some((member) => member.is_owner && member.user_id === viewer.id)
	);
	/** The owner and admins can take anything away, and remove anyone. */
	const full = $derived(viewer.is_admin || viewerOwns);
	const held = $derived.by(() => {
		if (viewer.is_admin) return new Set(ALL);
		const me = members.find((member) => member.user_id === viewer.id);
		return new Set(me ? effective(me) : []);
	});

	/** Why the viewer cannot give a permission to someone who does not have it. */
	function ungrantable(permission: Permission): string | undefined {
		if (viewer.is_admin) return undefined;
		if (permission === 'startup.command') {
			return 'Only an admin can let someone change the startup command.';
		}
		return held.has(permission) ? undefined : 'You can only give what you have yourself.';
	}

	function locked(permission: Permission): string | undefined {
		if (!selected) return undefined;
		if (selected.is_owner) {
			if (permission !== 'startup.command') return 'The owner always has these.';
			return viewer.is_admin
				? undefined
				: 'Only an admin can let the owner change the startup command.';
		}
		if (self && !full) return 'You cannot change your own permissions.';
		if (!original.includes(permission)) return ungrantable(permission);
		return full || held.has(permission)
			? undefined
			: 'You can only take away what you have yourself.';
	}

	const editable = $derived(FOR_MEMBERS.some((permission) => !locked(permission)));

	/** Why the chosen member cannot be removed by the viewer. */
	const unremovable = $derived(
		selected && !self && !full && selected.permissions.some((name) => !held.has(name))
			? 'They have permissions you do not, so you cannot remove them.'
			: ''
	);

	const empty = $derived(!selected?.is_owner && draft.length === 0);

	function sub(member: Member): string {
		return member.is_owner ? 'Full access' : permissionSummary(member.permissions);
	}

	function initials(name: string): string {
		return Array.from(visibleText(name)).slice(0, 2).join('').toUpperCase();
	}

	async function select(member: Member) {
		if (member.user_id === selectedId) return;
		if (dirty) {
			wanted = member.user_id;
			discarding = true;
			return;
		}
		choose(member.user_id);
		await tick();
		// On a narrow screen the permissions are under the list.
		detail?.scrollIntoView({ block: 'nearest' });
	}

	async function save() {
		if (!selected || saving || !dirty || empty) return;
		const member = selected;
		// The owner is given the command or nothing: the rest is theirs anyway.
		const permissions: Permission[] = member.is_owner
			? draft.includes('startup.command')
				? ['startup.command']
				: []
			: draft;
		saving = true;
		message = '';
		const result = await api.update(member.user_id, permissions);
		saving = false;
		if (result.ok) {
			members = members.map((other) => (other.user_id === member.user_id ? result.data : other));
			if (selectedId === member.user_id) draft = effective(result.data);
			toast('Permissions saved');
			return;
		}
		if (result.code === 'not_found') {
			toast.error(`${visibleText(member.username)} is no longer a member.`);
			await load();
			return;
		}
		message = result.fields.permissions ?? result.message;
		attempt += 1;
	}

	function added(member: Member) {
		members = [...members, member];
		choose(member.user_id);
		toast(`${visibleText(member.username)} added`);
	}

	function removed() {
		const gone = selected;
		if (!gone) return;
		if (gone.user_id === viewer.id && !viewer.is_admin) {
			toast('You left the server');
			onLeft?.();
			return;
		}
		members = members.filter((member) => member.user_id !== gone.user_id);
		choose(first());
		toast(`${visibleText(gone.username)} removed`);
	}

	const name = $derived(visibleText(selected?.username ?? ''));
	const card = 'overflow-hidden rounded-lg border border-border bg-surface';
	const avatar =
		'flex size-8 shrink-0 items-center justify-center rounded-full bg-border text-xs font-semibold';
</script>

{#snippet actions()}
	{#if !(status === 'error' && forbidden)}
		<Button disabled={status !== 'ready'} onclick={() => (adding = true)}>
			<PlusIcon aria-hidden="true" />Add member
		</Button>
	{/if}
{/snippet}

<PageHeader
	title="Members"
	description="Give someone access to this server only."
	{actions}
	level={2}
/>

{#if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title>
				<h3>{forbidden ? 'You cannot manage members here' : 'Could not load the members'}</h3>
			</Empty.Title>
			<Empty.Description>
				{forbidden
					? 'Seeing who this server is shared with takes the permission to manage members.'
					: failure}
			</Empty.Description>
		</Empty.Header>
		{#if !forbidden}
			<Empty.Content>
				<Button variant="secondary" onclick={load}>Retry</Button>
			</Empty.Content>
		{/if}
	</Empty.Root>
{:else}
	<div class="flex flex-wrap items-start gap-4">
		<section
			bind:this={people}
			aria-label="People"
			aria-busy={status === 'loading'}
			class="{card} flex flex-[1_1_320px] flex-col"
		>
			{#if status === 'loading'}
				<span class="sr-only" role="status">Loading the members</span>
				{#each [0, 1, 2] as row (row)}
					<div
						class="flex min-h-16 items-center gap-3 border-b border-border px-4 py-3 last:border-0"
					>
						<Skeleton class="size-8 rounded-full" />
						<span class="flex flex-col gap-1.5">
							<Skeleton class="h-3.5 w-24" />
							<Skeleton class="h-3 w-20" />
						</span>
					</div>
				{/each}
			{:else}
				{#each members as member (member.user_id)}
					<button
						type="button"
						aria-pressed={member.user_id === selectedId}
						class="flex min-h-16 items-center gap-3 border-b border-border px-4 py-3 text-left outline-none last:border-0 hover:bg-raised focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset aria-pressed:bg-selected"
						onclick={() => select(member)}
					>
						<span class={avatar} aria-hidden="true">{initials(member.username)}</span>
						<span class="flex min-w-0 flex-1 flex-col">
							<span class="truncate font-medium"><UntrustedText text={member.username} /></span>
							<span class="text-xs leading-4 text-text-secondary">{sub(member)}</span>
						</span>
						<span class="text-[13px] text-text-secondary">
							{member.is_owner ? 'Owner' : member.user_id === viewer.id ? 'You' : ''}
						</span>
					</button>
				{/each}
				{#if members.length < 2}
					<p class="border-t border-border px-4 py-3 text-[13px] text-text-secondary">
						Nobody else has access yet. Add a member to share this server.
					</p>
				{/if}
			{/if}
		</section>

		<section
			bind:this={detail}
			aria-labelledby="member-name"
			aria-busy={status === 'loading'}
			class="{card} flex flex-[2_1_520px] scroll-mt-4 flex-col gap-5 p-4 sm:p-5"
		>
			{#if status === 'loading' || !selected}
				<div class="flex flex-col gap-2" aria-hidden="true">
					<Skeleton class="h-4 w-28" />
					<Skeleton class="h-3.5 w-44" />
				</div>
				<div class="grid gap-x-8 gap-y-3 sm:grid-cols-2" aria-hidden="true">
					{#each [0, 1, 2, 3, 4, 5] as row (row)}
						<Skeleton class="h-9" />
					{/each}
				</div>
				<h3 id="member-name" class="sr-only">Permissions</h3>
			{:else}
				<div class="flex flex-wrap items-center justify-between gap-3">
					<div class="flex min-w-0 flex-col gap-0.5">
						<h3 id="member-name" class="text-[15px] leading-[22px] font-semibold wrap-anywhere">
							<UntrustedText text={selected.username} />
						</h3>
						<p class="text-[13px] text-text-secondary">
							{#if selected.is_owner}
								Owner. Has every permission, except the startup command unless an admin gives it.
							{:else}
								{draft.length} of {FOR_MEMBERS.length} permissions allowed
							{/if}
							{#if selected.email}
								<span class="block wrap-anywhere"><UntrustedText text={selected.email} /></span>
							{/if}
						</p>
					</div>
					<div class="flex flex-wrap gap-2">
						{#if !selected.is_owner}
							<Button
								variant="destructive"
								disabled={Boolean(unremovable)}
								aria-describedby={unremovable ? 'member-unremovable' : undefined}
								onclick={() => (removing = true)}
							>
								{self ? 'Leave server' : 'Remove member'}
							</Button>
						{/if}
						{#if editable}
							<Button
								loading={saving}
								disabled={!dirty || empty}
								aria-describedby={empty ? 'member-empty' : undefined}
								onclick={save}
							>
								Save changes
							</Button>
						{/if}
					</div>
				</div>

				{#if message}
					{#key attempt}
						<Alert.Root variant="destructive">
							<Alert.Description class="text-text">{message}</Alert.Description>
						</Alert.Root>
					{/key}
				{/if}
				{#if empty}
					<p id="member-empty" class="text-[13px] text-warning">
						A member needs at least one permission. To take all of them, remove the member.
					</p>
				{/if}
				{#if unremovable}
					<p id="member-unremovable" class="text-[13px] text-text-secondary">{unremovable}</p>
				{/if}

				{#key selected.user_id}
					<PermissionGrid bind:value={draft} offered={FOR_MEMBERS} {locked} disabled={saving} />
				{/key}
			{/if}
		</section>
	</div>
{/if}

{#if invites && status === 'ready'}
	<MemberInvites api={invites} locked={ungrantable} onInvited={refresh} />
{/if}

<AddMemberDialog bind:open={adding} {api} locked={ungrantable} onAdded={added} />

<ConfirmDialog
	bind:open={removing}
	title={self ? 'Leave this server?' : `Remove ${name}?`}
	description={self
		? 'You lose access to it at once: an open console, transfers and SFTP sessions close, and your SFTP password for it is deleted. Only someone who manages its members can add you again.'
		: 'They lose access at once: an open console, transfers and SFTP sessions close within seconds, and their SFTP password for this server is deleted.'}
	action={self ? 'Leave server' : 'Remove member'}
	run={async () => {
		const result = await api.remove(selectedId ?? '');
		// One who is gone already is as good as removed.
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={removed}
	focusAfter={() => people?.querySelector('button')}
/>

<AlertDialog.Root bind:open={discarding}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title class="wrap-anywhere">Discard the changes to {name}?</AlertDialog.Title>
			<AlertDialog.Description>
				The permissions you ticked or unticked have not been saved.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Keep editing</AlertDialog.Cancel>
			<Button
				variant="destructive"
				onclick={() => {
					discarding = false;
					choose(wanted);
				}}
			>
				Discard
			</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>

<LeaveGuard when={dirty}>
	The permissions you changed for {name} have not been saved.
</LeaveGuard>
