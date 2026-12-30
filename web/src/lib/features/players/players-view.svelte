<!--
	The players page of design 8. What it shows of a player is what the game last saved; only
	who is online comes from the log.
-->
<script lang="ts">
	import UsersIcon from '@lucide/svelte/icons/users';
	import { onMount, tick } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type {
		Action,
		GameApi,
		ListedPlayer,
		Player,
		PlayerDetails,
		PlayerItem,
		Players
	} from '#lib/api/game.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { fullTime, modified } from '#lib/features/files/format.js';
	import { isOff } from '#lib/features/game/state.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	interface Props {
		api: GameApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	type Tab = 'players' | 'whitelist' | 'operators' | 'bans';
	const tabs: { value: Tab; label: string }[] = [
		{ value: 'players', label: 'Players' },
		{ value: 'whitelist', label: 'Whitelist' },
		{ value: 'operators', label: 'Operators' },
		{ value: 'bans', label: 'Bans' }
	];

	let data = $state.raw<Players>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	let now = $state(Date.now());
	let tab = $state<Tab>('players');
	let selected = $state('');
	let details = $state.raw<PlayerDetails>();
	let detailsFailure = $state('');
	let panel = $state<HTMLElement | null>(null);

	let open = $state(false);
	let action = $state<Action>('kick');
	/** The player the dialog is about; empty when the dialog asks for the name. */
	let target = $state('');
	let name = $state('');
	let reason = $state('');
	let to = $state('');
	let errors = $state<Record<string, string>>({});
	let switching = $state(false);
	let poller: Poller | undefined;

	async function load(signal?: AbortSignal) {
		const uuid = selected;
		const [list, one] = await Promise.all([
			api.players(signal),
			uuid ? api.player(uuid, signal) : undefined
		]);
		if (signal?.aborted) return;
		now = Date.now();
		if (list.ok) {
			data = list.data;
			failure = undefined;
			stale = '';
		} else if (data) stale = list.message;
		else failure = list;
		if (one && uuid === selected) {
			if (one.ok) details = one.data;
			detailsFailure = one.ok ? '' : one.message;
		}
	}

	onMount(() => {
		poller = pollWhileVisible(load, 15_000);
		return () => poller?.stop();
	});

	async function choose(player: Player) {
		selected = player.uuid;
		details = undefined;
		detailsFailure = '';
		const result = await api.player(player.uuid);
		if (selected !== player.uuid) return;
		if (result.ok) details = result.data;
		else detailsFailure = result.message;
		await tick();
		panel?.focus();
	}

	const mayAct = $derived(server.permissions.includes('console.write'));
	const running = $derived(server.status.state === 'running');
	/** The ones that the panel can do without the game, by changing its files. */
	const offline: Action[] = ['op', 'deop', 'ban', 'unban', 'whitelist', 'unwhitelist'];

	/** Why an action cannot be done now, or nothing. */
	function blocked(which: Action): string | undefined {
		if (running) return undefined;
		if (!isOff(server)) return 'Wait until the server runs or is stopped.';
		return offline.includes(which) ? undefined : 'The server is not running.';
	}

	const words: Record<Action, { verb: string; done: string }> = {
		kick: { verb: 'Kick', done: 'Kick sent' },
		ban: { verb: 'Ban', done: 'Ban sent' },
		unban: { verb: 'Unban', done: 'Unban sent' },
		op: { verb: 'Make operator', done: 'Operator added' },
		deop: { verb: 'Remove operator', done: 'Operator removed' },
		whitelist: { verb: 'Add to whitelist', done: 'Added to the whitelist' },
		unwhitelist: { verb: 'Remove from whitelist', done: 'Removed from the whitelist' },
		message: { verb: 'Message', done: 'Message sent' },
		teleport: { verb: 'Teleport', done: 'Teleport sent' }
	};

	function ask(which: Action, player = '') {
		action = which;
		target = player;
		name = '';
		reason = '';
		to = '';
		open = true;
	}

	async function act() {
		const player = target || name.trim();
		if (!player) {
			errors = { player: 'Enter a name.' };
			return undefined;
		}
		if (action === 'message' && !reason.trim()) {
			errors = { reason: 'Enter a message.' };
			return undefined;
		}
		let place: string | { x: number; y: number; z: number } | undefined;
		if (action === 'teleport') {
			const parts = to.trim().split(/[\s,]+/);
			const [x, y, z] = parts.map(Number);
			if (parts.length === 3 && [x, y, z].every(Number.isFinite)) place = { x, y, z };
			else if (parts.length === 1 && parts[0]) place = parts[0];
			else {
				errors = { to: 'Enter a player’s name, or x, y and z.' };
				return undefined;
			}
		}
		const result = await api.act({
			action,
			player,
			reason: reason.trim() || undefined,
			to: place
		});
		if (result.ok) {
			toast(words[action].done);
			poller?.now();
		}
		return result;
	}

	async function setWhitelist(enabled: boolean) {
		if (!data) return;
		switching = true;
		const result = await api.setWhitelist(enabled);
		switching = false;
		if (result.ok) {
			data = { ...data, whitelist_enabled: enabled };
			poller?.now();
		} else toast.error(result.message);
	}

	const description = $derived.by(() => {
		if (!data) return 'Who has played on this server.';
		if (data.online == null) return 'Who is online cannot be told from the server’s log.';
		return data.max == null ? `${data.online} online.` : `${data.online} online of ${data.max}.`;
	});

	const nameOf = (player: Player) => player.name ?? player.uuid;
	const ago = (at: string | null | undefined) => (at ? modified(Date.parse(at), now) : 'Unknown');
	const playtime = (seconds: number | null | undefined) =>
		seconds == null
			? '–'
			: seconds < 3600
				? `${Math.floor(seconds / 60)} min`
				: `${Math.floor(seconds / 3600)} h`;
	const dimension = (id: string) => id.replace(/^minecraft:/, '').replaceAll('_', ' ');
	const position = (player: Player) =>
		player.position
			? [player.position.x, player.position.y, player.position.z].map(Math.floor).join(' ')
			: '–';

	const listed = $derived.by((): ListedPlayer[] => {
		if (!data || tab === 'players') return [];
		return data[tab];
	});
	const adding: Record<Exclude<Tab, 'players'>, Action> = {
		whitelist: 'whitelist',
		operators: 'op',
		bans: 'ban'
	};
	const removing: Record<Exclude<Tab, 'players'>, Action> = {
		whitelist: 'unwhitelist',
		operators: 'deop',
		bans: 'unban'
	};

	const why = $props.id();
</script>

{#snippet button(which: Action, player: string, label = words[which].verb, about = '')}
	<Button
		variant={which === 'kick' || which === 'ban' ? 'destructive' : 'secondary'}
		size="sm"
		disabled={Boolean(blocked(which))}
		title={blocked(which)}
		aria-label={about || undefined}
		aria-describedby={blocked(which) ? `${why}-state` : undefined}
		onclick={() => ask(which, player)}
	>
		{label}
	</Button>
{/snippet}

{#snippet items(title: string, list: PlayerItem[])}
	<section class="flex flex-col gap-1">
		<h4 class="text-xs font-medium text-text-secondary">{title}</h4>
		{#if list.length === 0}
			<p class="text-[13px] text-text-tertiary">Empty</p>
		{:else}
			<ul aria-label={title} class="flex flex-col text-[13px]">
				{#each list as item (item.slot)}
					<li class="flex justify-between gap-3">
						<span class="min-w-0 wrap-anywhere">
							<UntrustedText text={item.item.replace(/^minecraft:/, '')} />
						</span>
						<span class="font-mono text-text-secondary">×{item.count}</span>
					</li>
				{/each}
			</ul>
		{/if}
	</section>
{/snippet}

<PageHeader title="Players" {description} level={2}>
	{#snippet actions()}
		<Segments label="Show" options={tabs} bind:value={tab} />
	{/snippet}
</PageHeader>

{#if mayAct && !running}
	<p id="{why}-state" class="text-[13px] text-text-secondary">
		{isOff(server)
			? 'The server is off: operators, bans and the whitelist can be changed, for players it already knows. Kick, message and teleport need it running.'
			: 'Nothing can be changed until the server runs or is stopped.'}
	</p>
{/if}
{#if stale}
	<p role="status" class="text-[13px] text-warning">Not up to date. {stale}</p>
{/if}

<LoadState what="players" {failure} loading={!data && !failure} onRetry={() => void load()}>
	{#if data && tab === 'players'}
		{#if data.items.length === 0}
			<Empty.Root class="border">
				<Empty.Header>
					<Empty.Media variant="icon"><UsersIcon aria-hidden="true" /></Empty.Media>
					<Empty.Title><h3>No players yet</h3></Empty.Title>
					<Empty.Description>Someone who joins appears once the game has saved.</Empty.Description>
				</Empty.Header>
			</Empty.Root>
		{:else}
			<div class={['grid items-start gap-5', selected && 'xl:grid-cols-[minmax(0,1fr)_360px]']}>
				<ul
					aria-label="Players"
					class="divide-y divide-border-subtle rounded-lg border border-border bg-surface"
				>
					{#each data.items as player (player.uuid)}
						<li class="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3">
							<button
								type="button"
								aria-pressed={selected === player.uuid}
								class="flex min-w-40 flex-1 flex-col items-start rounded-sm text-left aria-pressed:underline pointer-coarse:min-h-11"
								onclick={() => void choose(player)}
							>
								<span class="text-sm font-medium wrap-anywhere">
									<UntrustedText text={nameOf(player)} />
								</span>
								<span class="text-xs text-text-secondary">
									{[player.operator && 'Operator', player.whitelisted && 'Whitelisted']
										.filter(Boolean)
										.join(', ')}
								</span>
							</button>
							{#if data.online != null && player.online}
								<Pill tone="running" label="Online" />
							{:else}
								<span class="text-xs text-text-secondary">Seen {ago(player.last_seen)}</span>
							{/if}
							{#if player.health != null}
								<span class="font-mono text-xs text-text-secondary">
									Health {Math.round(player.health)} · Food {player.food ?? '–'} ·
									<UntrustedText text={position(player)} />
								</span>
							{/if}
							<span class="w-24 text-xs text-text-secondary">
								{playtime(player.playtime_seconds)} played
							</span>
						</li>
					{/each}
				</ul>

				{#if selected}
					{const player = $derived(data.items.find((entry) => entry.uuid === selected) ?? details)}
					{#if player}
						<section
							bind:this={panel}
							tabindex="-1"
							aria-label="Player {visibleText(nameOf(player))}"
							class="flex min-w-0 flex-col gap-4 rounded-lg border border-border bg-surface p-4"
						>
							<div class="flex items-start justify-between gap-3">
								<div class="min-w-0">
									<h3 class="text-[15px] font-semibold wrap-anywhere">
										<UntrustedText text={nameOf(player)} />
									</h3>
									<p class="text-xs text-text-secondary">
										{player.saved_at
											? `Saved by the game ${fullTime.format(Date.parse(player.saved_at))}`
											: 'The game has saved no data of this player.'}
									</p>
								</div>
								<Button variant="ghost" size="sm" onclick={() => (selected = '')}>Close</Button>
							</div>
							<dl class="grid grid-cols-2 gap-x-3 gap-y-1 text-[13px]">
								{#each [['Health', player.health == null ? '–' : `${Math.round(player.health)}${player.max_health ? ` of ${Math.round(player.max_health)}` : ''}`], ['Food', player.food ?? '–'], ['Level', player.level ?? '–'], ['Mode', player.mode ?? '–'], ['Dimension', player.dimension ? dimension(player.dimension) : '–'], ['Position', position(player)], ['Deaths', player.deaths ?? '–'], ['Played', playtime(player.playtime_seconds)]] as [term, value] (term)}
									<dt class="text-text-secondary">{term}</dt>
									<dd class="wrap-anywhere"><UntrustedText text={String(value)} /></dd>
								{/each}
							</dl>
							{#if mayAct && player.name}
								<div class="flex flex-wrap gap-2">
									{@render button('message', player.name)}
									{@render button('teleport', player.name)}
									{@render button('kick', player.name)}
									{@render button('ban', player.name)}
									{@render button(player.operator ? 'deop' : 'op', player.name)}
									{@render button(player.whitelisted ? 'unwhitelist' : 'whitelist', player.name)}
								</div>
							{/if}
							{#if details?.uuid === selected}
								{@render items('Inventory', details.inventory)}
								{@render items('Armour', details.armor)}
								{@render items('Off hand', details.offhand)}
								{@render items('Ender chest', details.ender_chest)}
							{:else if detailsFailure}
								<p role="alert" class="text-[13px] text-danger">{detailsFailure}</p>
							{:else}
								<p role="status" class="text-[13px] text-text-secondary">Loading the inventory</p>
							{/if}
						</section>
					{/if}
				{/if}
			</div>
		{/if}
	{:else if data && tab !== 'players'}
		<div class="flex flex-col gap-3">
			{#if tab === 'whitelist'}
				<label class="flex items-center gap-3 text-sm">
					<Switch
						checked={data.whitelist_enabled}
						disabled={!mayAct || switching || Boolean(blocked('whitelist'))}
						onCheckedChange={(enabled) => void setWhitelist(enabled)}
					/>
					Only players on the whitelist can join
				</label>
			{/if}
			{#if mayAct}
				<div>{@render button(adding[tab], '', `${words[adding[tab]].verb}…`)}</div>
			{/if}
			{#if listed.length === 0}
				<p class="text-[13px] text-text-secondary">Nobody is on this list.</p>
			{:else}
				<ul
					aria-label={tabs.find((entry) => entry.value === tab)?.label}
					class="divide-y divide-border-subtle rounded-lg border border-border bg-surface"
				>
					{#each listed as entry (entry.uuid + entry.name)}
						<li class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
							<div class="flex min-w-0 flex-col">
								<span class="text-sm font-medium wrap-anywhere">
									<UntrustedText text={entry.name} />
								</span>
								<span class="text-xs text-text-secondary wrap-anywhere">
									{#if entry.level != null}Level {entry.level}{/if}
									{#if entry.reason}<UntrustedText text={entry.reason} />{/if}
									{#if entry.expires}· until <UntrustedText text={entry.expires} />{/if}
								</span>
							</div>
							{#if mayAct}
								{@render button(
									removing[tab],
									entry.name,
									'Remove',
									`${words[removing[tab]].verb}: ${visibleText(entry.name)}`
								)}
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</div>
	{/if}
</LoadState>

<FormDialog
	bind:open
	bind:errors
	title={target ? `${words[action].verb}: ${visibleText(target)}` : words[action].verb}
	description={running
		? 'It is sent to the server’s console.'
		: 'The server is off, so the game’s own list is changed.'}
	action={words[action].verb}
	destructive={action === 'kick' || action === 'ban'}
	blocked={blocked(action)}
	submit={act}
>
	{#if !target}
		<TextField label="Player name" mono bind:value={name} error={errors.player} maxlength={17} />
	{:else if errors.player}
		<p role="alert" class="text-[13px] text-danger">{errors.player}</p>
	{/if}
	{#if action === 'kick' || action === 'ban'}
		<TextField
			label="Reason (optional)"
			bind:value={reason}
			error={errors.reason}
			maxlength={200}
		/>
	{:else if action === 'message'}
		<TextField label="Message" bind:value={reason} error={errors.reason} maxlength={200} />
	{:else if action === 'teleport'}
		<TextField label="To a player, or x y z" mono bind:value={to} error={errors.to} />
	{/if}
</FormDialog>
