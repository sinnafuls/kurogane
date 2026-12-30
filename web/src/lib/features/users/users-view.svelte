<!--
	The users page of design 23: the people who have an account and the invites that are out,
	as a table or, where the table does not fit, as cards, and under them the sign-in rules. It
	asks the panel through `api`.
-->
<script lang="ts">
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import SearchIcon from '@lucide/svelte/icons/search';
	import SearchXIcon from '@lucide/svelte/icons/search-x';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Invite, SignInRules, UserEntry, UsersApi } from '#lib/api/accounts.js';
	import type { User } from '#lib/api/client.js';
	import PersonAvatar from '#lib/components/app/person-avatar.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill, { type Tone } from '#lib/components/app/pill.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
	import { plural } from '#lib/features/templates/api.js';
	import { ago, longDate, until } from '#lib/time.js';
	import InviteDialog from './invite-dialog.svelte';
	import ManageUserDialog from './manage-user-dialog.svelte';

	interface Props {
		api: UsersApi;
		/** The admin who is looking. */
		viewer: User;
		accountHref?: string;
		/** Called when the admin has changed their own role or deleted their own account. */
		onSelfChanged?: () => void;
		/** The panel can send email, so links can be sent. */
		email?: boolean;
	}

	let { api, viewer, accountHref, onSelfChanged, email = false }: Props = $props();

	type Filter = 'all' | 'admins' | 'users' | 'invited';

	const filters: { value: Filter; label: string }[] = [
		{ value: 'all', label: 'All' },
		{ value: 'admins', label: 'Admins' },
		{ value: 'users', label: 'Users' },
		{ value: 'invited', label: 'Invited' }
	];
	const requirements: { value: SignInRules['require_two_factor']; label: string }[] = [
		{ value: 'nobody', label: 'Nobody' },
		{ value: 'admins', label: 'Admins' },
		{ value: 'everyone', label: 'Everyone' }
	];
	const lifetimes = [
		{ value: 1, label: '1 day' },
		{ value: 3, label: '3 days' },
		{ value: 7, label: '7 days' }
	];

	// The table needs this much room. The list itself is measured, not the window, since the
	// sidebar may be open or closed.
	const TABLE_WIDTH = 820;
	// The table appears with this much to spare and stays until it no longer fits, so a
	// scroll bar that comes or goes with the change of layout cannot change it back.
	const SPARE = 20;

	let width = $state(0);
	let fits = false;
	const roomy = $derived.by(() => {
		if (width >= TABLE_WIDTH + SPARE) fits = true;
		else if (width < TABLE_WIDTH) fits = false;
		return fits;
	});

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let failure = $state('');
	let users = $state.raw<UserEntry[]>([]);
	let partial = $state(false);
	let invites = $state.raw<Invite[]>([]);
	let rules = $state.raw<SignInRules>();
	let savingRules = $state(false);
	let now = $state(Date.now());

	let query = $state('');
	let filter = $state<Filter>('all');
	let search = $state<HTMLInputElement | null>(null);

	let managed = $state.raw<UserEntry>();
	let managing = $state(false);
	let invite = $state.raw<Invite>();
	let inviting = $state(false);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		const [people, out, set] = await Promise.all([
			api.users(own.signal),
			api.invites(own.signal),
			api.rules(own.signal)
		]);
		if (own.signal.aborted) return;
		const failed = [people, out, set].find((result) => !result.ok);
		if (failed && !failed.ok) {
			failure = failed.message;
			status = 'error';
			return;
		}
		if (people.ok) {
			users = people.data.items;
			partial = people.data.more;
		}
		if (out.ok) invites = out.data;
		if (set.ok) rules = set.data;
		now = Date.now();
		status = 'ready';
	}

	/** After an invite was made or withdrawn. A failure leaves what is on the screen. */
	async function reloadInvites() {
		const result = await api.invites();
		if (result.ok) invites = result.data;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	const loading = $derived(status === 'loading');
	const placeholders = [0, 1, 2];

	// With only part of the list it cannot be known, and the panel says so if it is asked.
	const lastAdmin = $derived(!partial && users.filter((entry) => entry.user.is_admin).length === 1);

	interface Row {
		key: string;
		name: string;
		detail: string;
		/** Said beside the detail, which may be cut off. */
		note?: string;
		initials: string;
		avatar: string | null;
		role: string;
		pill: { tone: Tone; label: string };
		servers: number;
		/** Empty for someone who has never been seen. */
		active: string;
		manage: () => void;
	}

	function initials(name: string): string {
		return Array.from(visibleText(name)).slice(0, 2).join('').toUpperCase();
	}

	function lastActive(at: string | null): string {
		if (!at) return '';
		const text = ago(Date.parse(at), now).replace(/^on /, '');
		return text === 'just now' ? 'Now' : text.charAt(0).toUpperCase() + text.slice(1);
	}

	const rows = $derived.by(() => {
		const wanted = query.trim().toLowerCase();
		const matches = (...texts: string[]) =>
			!wanted || texts.some((text) => text.toLowerCase().includes(wanted));
		const shown: Row[] = [];

		if (filter !== 'invited') {
			for (const entry of users) {
				const { user } = entry;
				if (filter === 'admins' && !user.is_admin) continue;
				if (filter === 'users' && user.is_admin) continue;
				if (!matches(user.username, user.email)) continue;
				shown.push({
					key: user.id,
					name: user.username,
					detail: user.email,
					note: entry.email_confirmed ? undefined : 'Not confirmed',
					initials: initials(user.username),
					avatar: user.avatar,
					role: user.is_admin ? 'Admin' : 'User',
					pill: entry.two_factor
						? { tone: 'running', label: 'On' }
						: { tone: 'warning', label: 'Off' },
					servers: entry.server_count,
					active: lastActive(entry.last_active_at),
					manage: () => {
						managed = entry;
						managing = true;
					}
				});
			}
		}

		if (filter === 'all' || filter === 'invited') {
			for (const out of invites) {
				if (!matches(out.email)) continue;
				shown.push({
					key: out.id,
					name: out.email,
					detail: `Invite sent ${longDate(Date.parse(out.created_at), now)}, expires ${until(Date.parse(out.expires_at), now)}`,
					initials: initials(out.email),
					avatar: null,
					role: out.is_admin ? 'Admin' : 'User',
					pill: { tone: 'neutral', label: 'Invited' },
					servers: 0,
					active: '',
					manage: () => {
						invite = out;
						inviting = true;
					}
				});
			}
		}
		return shown;
	});

	const description = $derived.by(() => {
		if (status === 'loading') return 'Loading users';
		if (status === 'error') return 'The list could not be loaded';
		const count = users.length + invites.length;
		return `${plural(count, 'person', 'people')}. New accounts are by invite only.`;
	});

	const noInvites = $derived(filter === 'invited' && invites.length === 0 && !query.trim());

	function clearFilters() {
		query = '';
		filter = 'all';
		search?.focus();
	}

	function newInvite() {
		invite = undefined;
		inviting = true;
	}

	function changed(entry: UserEntry) {
		users = users.map((other) => (other.user.id === entry.user.id ? entry : other));
		managed = entry;
		if (entry.user.id === viewer.id && !entry.user.is_admin) onSelfChanged?.();
	}

	function removed(entry: UserEntry) {
		users = users.filter((other) => other.user.id !== entry.user.id);
		if (entry.user.id === viewer.id) onSelfChanged?.();
	}

	async function setRules(next: SignInRules) {
		const before = rules;
		if (!before || savingRules) return;
		rules = next;
		savingRules = true;
		const result = await api.setRules(next);
		savingRules = false;
		if (result.ok) {
			rules = result.data;
			toast('Sign-in rules saved');
		} else {
			rules = before;
			toast.error(`Could not save the sign-in rules. ${result.message}`);
		}
	}

	const head = 'px-3 first:pl-4';
	const cell = 'px-3';
	const rule =
		'flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 border-t border-border-subtle px-4 py-[13px] sm:px-5';
</script>

{#snippet actions()}
	<Button disabled={status !== 'ready'} onclick={newInvite}>
		<PlusIcon aria-hidden="true" />Invite user
	</Button>
{/snippet}

{#snippet none()}
	<span class="text-text-tertiary" aria-hidden="true">–</span>
	<span class="sr-only">Never</span>
{/snippet}

{#snippet manage(row: Row)}
	<Button variant="secondary" onclick={row.manage}>
		Manage
		<span class="sr-only">{visibleText(row.name)}</span>
	</Button>
{/snippet}

<PageHeader title="Users" {description} {actions} />

{#if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>Could not load users</h2></Empty.Title>
			<Empty.Description>{failure}</Empty.Description>
		</Empty.Header>
		<Empty.Content>
			<Button variant="secondary" onclick={load}>Retry</Button>
		</Empty.Content>
	</Empty.Root>
{:else}
	<div class="flex flex-wrap justify-between gap-3">
		<InputGroup.Root class="max-w-[360px] flex-[1_1_240px]">
			<InputGroup.Addon class="pl-2.5 text-text-tertiary">
				<SearchIcon class="size-4" aria-hidden="true" />
			</InputGroup.Addon>
			<InputGroup.Input
				bind:ref={search}
				bind:value={query}
				type="search"
				aria-label="Filter by name or email"
				placeholder="Filter by name or email"
				autocomplete="off"
				spellcheck={false}
				class="px-2 text-[13px] [&::-webkit-search-cancel-button]:hidden"
			/>
		</InputGroup.Root>
		<Segments label="Filter by role" options={filters} bind:value={filter} />
	</div>

	{#if !loading && rows.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><SearchXIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title>
					<h2>{noInvites ? 'No invites are out' : 'Nobody matches'}</h2>
				</Empty.Title>
				<Empty.Description>
					{noInvites
						? 'An invite is listed here until its link is used, expires or is withdrawn.'
						: 'Try another name or address, or show everyone.'}
				</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				{#if noInvites}
					<Button variant="secondary" onclick={newInvite}>Invite user</Button>
				{:else}
					<Button variant="secondary" onclick={clearFilters}>Clear filters</Button>
				{/if}
			</Empty.Content>
		</Empty.Root>
	{:else}
		<div bind:clientWidth={width}>
			{#if loading}
				<span class="sr-only" role="status">Loading users</span>
			{/if}
			{#if roomy}
				<Table.Root class="min-w-[820px] table-fixed" aria-busy={loading}>
					<colgroup>
						<col class="w-[32%]" />
						<col class="w-[11%]" />
						<col class="w-[14%]" />
						<col class="w-[10%]" />
						<col class="w-[19%]" />
						<col class="w-[14%]" />
					</colgroup>
					<Table.Header>
						<Table.Row>
							<Table.Head scope="col" class={head}>User</Table.Head>
							<Table.Head scope="col" class={head}>Role</Table.Head>
							<Table.Head scope="col" class={head}>Two-factor</Table.Head>
							<Table.Head scope="col" class={head}>Servers</Table.Head>
							<Table.Head scope="col" class={head}>Last active</Table.Head>
							<Table.Head scope="col" class="px-3"><span class="sr-only">Actions</span></Table.Head>
						</Table.Row>
					</Table.Header>
					<Table.Body class="[&_tr:last-child]:border-0">
						{#if loading}
							{#each placeholders as row (row)}
								<Table.Row class="h-[62px] hover:bg-transparent">
									<Table.Cell class="pr-3 pl-4">
										<span class="flex items-center gap-3">
											<Skeleton class="size-8 rounded-lg" />
											<span class="flex flex-col gap-1.5">
												<Skeleton class="h-3.5 w-24" />
												<Skeleton class="h-3 w-36" />
											</span>
										</span>
									</Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-3.5 w-10" /></Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-4 w-12" /></Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-3.5 w-4" /></Table.Cell>
									<Table.Cell class={cell}><Skeleton class="h-3.5 w-20" /></Table.Cell>
									<Table.Cell class={cell}></Table.Cell>
								</Table.Row>
							{/each}
						{:else}
							{#each rows as row (row.key)}
								<Table.Row class="h-[62px]">
									<th scope="row" class="py-2.5 pr-3 pl-4 text-left align-middle font-normal">
										<span class="flex items-center gap-3">
											<PersonAvatar src={row.avatar} initials={row.initials} class="rounded-lg" />
											<span class="flex min-w-0 flex-col">
												<span class="truncate font-medium"><UntrustedText text={row.name} /></span>
												<span class="flex gap-1.5 text-xs leading-4 text-text-secondary">
													<span class="truncate"><UntrustedText text={row.detail} /></span>
													{#if row.note}<span class="shrink-0">· {row.note}</span>{/if}
												</span>
											</span>
										</span>
									</th>
									<Table.Cell class="{cell} text-text-secondary">{row.role}</Table.Cell>
									<Table.Cell class={cell}>
										<Pill tone={row.pill.tone} label={row.pill.label} />
									</Table.Cell>
									<Table.Cell class="{cell} font-mono text-[13px]">{row.servers}</Table.Cell>
									<Table.Cell class="{cell} text-text-secondary">
										{#if row.active}{row.active}{:else}{@render none()}{/if}
									</Table.Cell>
									<Table.Cell class="{cell} py-0">
										<span class="flex justify-end">{@render manage(row)}</span>
									</Table.Cell>
								</Table.Row>
							{/each}
						{/if}
					</Table.Body>
				</Table.Root>
			{:else}
				<ul class="flex flex-col gap-3" aria-busy={loading}>
					{#if loading}
						{#each placeholders as card (card)}
							<li
								class="flex h-[118px] flex-col gap-4 rounded-lg border border-border bg-surface p-4"
							>
								<span class="flex items-center gap-3">
									<Skeleton class="size-8 rounded-lg" />
									<span class="flex flex-col gap-1.5">
										<Skeleton class="h-3.5 w-24" />
										<Skeleton class="h-3 w-36" />
									</span>
								</span>
								<Skeleton class="h-3.5 w-44" />
							</li>
						{/each}
					{:else}
						{#each rows as row (row.key)}
							<li class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4">
								<div class="flex items-center gap-3">
									<PersonAvatar src={row.avatar} initials={row.initials} class="rounded-lg" />
									<div class="flex min-w-0 flex-1 flex-col">
										<h2 class="font-medium wrap-anywhere"><UntrustedText text={row.name} /></h2>
										<p class="text-xs leading-4 wrap-anywhere text-text-secondary">
											<UntrustedText text={row.detail} />
											{#if row.note}· {row.note}{/if}
										</p>
									</div>
								</div>
								<div
									class="flex flex-wrap items-center justify-between gap-3 border-t border-border-subtle pt-3"
								>
									<div class="flex flex-wrap items-center gap-x-3 gap-y-2">
										<span class="sr-only">Two-factor</span>
										<Pill tone={row.pill.tone} label={row.pill.label} />
										<span class="text-[13px] text-text-secondary">
											{row.role}. {plural(row.servers, 'server')}.
											{#if row.active}Last active: {row.active}.{/if}
										</span>
									</div>
									{@render manage(row)}
								</div>
							</li>
						{/each}
					{/if}
				</ul>
			{/if}
		</div>

		{#if partial && !loading}
			<p class="text-[13px] text-text-secondary">
				Only the first {users.length} people are listed. There are more.
			</p>
		{/if}
	{/if}

	<section
		aria-labelledby="sign-in-rules"
		class="overflow-hidden rounded-lg border border-border bg-surface"
		aria-busy={loading}
	>
		<div class="px-4 py-4 sm:px-5">
			<h2 id="sign-in-rules" class="text-[15px] leading-[22px] font-semibold">Sign-in rules</h2>
		</div>
		<div class={rule}>
			<div class="flex flex-[1_1_260px] flex-col gap-px">
				<span class="font-medium">Require two-factor</span>
				<span class="text-[13px] text-text-secondary">
					People without it are asked to set it up at next sign-in.
				</span>
			</div>
			{#if rules}
				<Segments
					label="Require two-factor"
					options={requirements}
					value={rules.require_two_factor}
					disabled={savingRules}
					onChange={(value) => rules && setRules({ ...rules, require_two_factor: value })}
				/>
			{:else}
				<Skeleton class="h-8 w-56" />
			{/if}
		</div>
		<div class={rule}>
			<div class="flex flex-[1_1_260px] flex-col gap-px">
				<span class="font-medium">Invite links expire after</span>
				<span class="text-[13px] text-text-secondary">For links made from now on.</span>
			</div>
			{#if rules}
				<Segments
					label="Invite links expire after"
					options={lifetimes}
					value={rules.invite_days}
					disabled={savingRules}
					onChange={(value) => rules && setRules({ ...rules, invite_days: value })}
				/>
			{:else}
				<Skeleton class="h-8 w-44" />
			{/if}
		</div>
	</section>
{/if}

<InviteDialog
	bind:open={inviting}
	{invite}
	{api}
	{email}
	days={rules?.invite_days}
	onChanged={reloadInvites}
	focusAfter={() => search}
/>
<ManageUserDialog
	bind:open={managing}
	entry={managed}
	self={managed?.user.id === viewer.id}
	{lastAdmin}
	{api}
	onChanged={changed}
	onRemoved={removed}
	{accountHref}
	{email}
	focusAfter={() => search}
/>
