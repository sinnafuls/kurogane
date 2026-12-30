<!-- Everything one entry of the audit log holds. Nothing in it can be changed. -->
<script lang="ts">
	import type { AuditEntry } from '#lib/api/accounts.js';
	import { branding } from '#lib/branding.svelte.js';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { bytesLimit } from '#lib/features/console/units.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { grantWords } from '#lib/features/extensions/words.js';
	import { permissionLabel } from '#lib/features/permissions/permissions.js';
	import { describe, who, type Part } from './describe.js';

	interface Props {
		open: boolean;
		/** It stays while the dialog closes, so that its text does not blank. */
		entry: AuditEntry | undefined;
	}

	let { open = $bindable(false), entry }: Props = $props();

	const exact = new Intl.DateTimeFormat('en-GB', {
		dateStyle: 'long',
		timeStyle: 'long',
		hourCycle: 'h23'
	});

	const kinds: Record<string, string> = {
		user: 'User',
		invite: 'Invite',
		api_key: 'API key',
		server: 'Server',
		node: 'Node',
		template: 'Template',
		extension: 'Extension',
		settings: 'Settings',
		system: `${branding.name} itself`,
		unknown: 'Nobody who was signed in'
	};

	const keys: Record<string, string> = {
		two_factor: 'Two-factor',
		recovery_code: 'Recovery code',
		reason: 'Reason',
		paths: 'Paths',
		count: 'Items',
		from: 'From',
		to: 'To',
		command: 'Command',
		variables: 'Variables',
		hidden: 'Hidden variables',
		image: 'Image',
		version: 'Template version',
		server: 'Server',
		added: 'Added',
		removed: 'Removed',
		is_admin: 'Admin',
		permissions: 'Permissions',
		servers: 'Servers',
		admin: 'Admin access',
		require_two_factor: 'Two-factor required for',
		invite_days: 'Days an invite lasts',
		ip: 'Address',
		ports: 'Ports',
		name: 'Name',
		public_address: 'Public address',
		public_ip: 'IP shown for servers',
		memory_limit_bytes: 'Memory limit',
		disk_limit_bytes: 'Disk limit',
		extension: 'Extension',
		grants: 'May'
	};
	const reasons: Record<string, string> = {
		password: 'Wrong password',
		code: 'Wrong two-factor code',
		unknown_name: 'Nobody has that name'
	};
	const permissionLists = new Set(['permissions', 'added', 'removed']);
	const monospace = new Set([
		'paths',
		'from',
		'to',
		'command',
		'variables',
		'image',
		'ip',
		'ports',
		'public_address',
		'public_ip'
	]);
	// Hidden by privacy mode.
	const addresses = new Set(['public_address', 'public_ip']);

	interface Fact {
		label: string;
		/** One line each. */
		lines: Part[];
		mono: boolean;
		private: boolean;
	}

	function lines(key: string, value: unknown): Part[] {
		if (value === true) return [{ text: 'Yes' }];
		if (value === false) return [{ text: 'No' }];
		if (value === null) return [{ text: key === 'servers' ? 'All' : 'None' }];
		if (typeof value === 'number') {
			return [{ text: key.endsWith('_limit_bytes') ? bytesLimit(value) : String(value) }];
		}
		if (typeof value === 'string') {
			if (key === 'reason' && reasons[value]) return [{ text: reasons[value] }];
			return [{ text: value, untrusted: true }];
		}
		if (Array.isArray(value)) {
			if (value.length === 0) return [{ text: 'None' }];
			if (key === 'grants') {
				return value.map((item) => ({ text: grantWords(String(item)), untrusted: true }));
			}
			return value.map((item) =>
				typeof item === 'string'
					? permissionLists.has(key)
						? { text: permissionLabel(item), untrusted: true }
						: { text: item, untrusted: true }
					: { text: JSON.stringify(item), untrusted: true }
			);
		}
		return [{ text: JSON.stringify(value), untrusted: true }];
	}

	const shown = $derived.by(() => {
		if (!entry) return undefined;
		const actor = who(entry);
		const facts: Fact[] = Object.entries(entry.details).map(([key, value]) => ({
			// A key this version does not know is shown by its name.
			label: keys[key] ?? key,
			lines: lines(key, value),
			mono: monospace.has(key),
			private: addresses.has(key)
		}));
		return { ...describe(entry), actor, facts };
	});

	const term = 'text-xs text-text-secondary';
	const value = 'min-w-0 wrap-anywhere';
</script>

{#snippet parts(list: Part[])}{#each list as part, index (index)}{#if part.untrusted}<UntrustedText
				text={part.text}
			/>{:else}{part.text}{/if}{/each}{/snippet}

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[520px]">
		{#if entry && shown}
			<Dialog.Header>
				<Dialog.Title class="wrap-anywhere">{@render parts(shown.title)}</Dialog.Title>
				<Dialog.Description>
					<span class="font-mono text-xs">{entry.action}</span>. An entry cannot be edited or
					deleted.
				</Dialog.Description>
			</Dialog.Header>

			<dl class="grid grid-cols-[minmax(88px,auto)_1fr] gap-x-4 gap-y-2.5 text-[13px] leading-5">
				<dt class={term}>When</dt>
				<dd class={value}>
					<time datetime={entry.created_at}>{exact.format(Date.parse(entry.created_at))}</time>
				</dd>

				<dt class={term}>Who</dt>
				<dd class={value}>
					{#if shown.actor.untrusted}
						<UntrustedText text={shown.actor.name} />
					{:else}
						{shown.actor.name}
					{/if}
					{#if entry.actor.kind === 'api_key'}
						<span class="text-text-secondary">
							with the API key <UntrustedText text={entry.actor.api_key_name ?? ''} />
						</span>
					{:else if entry.actor.kind !== 'user'}
						<span class="text-text-secondary">({kinds[entry.actor.kind] ?? entry.actor.kind})</span>
					{/if}
				</dd>

				{#if entry.target}
					<dt class={term}>{kinds[entry.target.kind] ?? entry.target.kind}</dt>
					<dd class={value}>
						{#if entry.target.name}
							<UntrustedText text={entry.target.name} />
						{:else}
							<span class="text-text-secondary">No name was kept</span>
						{/if}
					</dd>
				{/if}

				<dt class={term}>From</dt>
				<dd class="{value} font-mono text-xs leading-5">
					{#if entry.ip}
						<span data-private>{entry.ip}</span>
					{:else}
						<span class="font-sans text-[13px] text-text-secondary">
							{entry.actor.kind === 'user' || entry.actor.kind === 'api_key'
								? 'Not shown to you'
								: 'No address'}
						</span>
					{/if}
				</dd>

				{#each shown.facts as fact (fact.label)}
					<dt class={term}>{fact.label}</dt>
					<dd class={[value, fact.mono && 'font-mono text-xs leading-5']}>
						{#each fact.lines as line, index (index)}
							<span class="block" data-private={fact.private ? true : undefined}>
								{@render parts([line])}
							</span>
						{/each}
					</dd>
				{/each}

				<dt class={term}>Entry</dt>
				<dd class="{value} font-mono text-xs leading-5 text-text-secondary">{entry.id}</dd>
			</dl>

			<Dialog.Footer showCloseButton />
		{/if}
	</Dialog.Content>
</Dialog.Root>
