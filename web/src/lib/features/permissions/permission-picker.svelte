<!--
	Chooses permissions, by group. One that cannot be changed stays visible and disabled, and
	the reason is said once under the list.
-->
<script lang="ts">
	import type { Permission } from '#lib/api/panel.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { COMMAND_WARNING, groups, ordered } from './permissions.js';

	interface Props {
		value: Permission[];
		/** The permissions to choose from. Others are not shown. */
		offered: readonly Permission[];
		/** Why a permission cannot be changed, as a whole sentence. */
		locked?: (permission: Permission) => string | undefined;
		disabled?: boolean;
	}

	let { value = $bindable(), offered, locked, disabled = false }: Props = $props();

	const uid = $props.id();

	const offeredGroups = $derived(
		groups
			.map((group) => ({
				label: group.label,
				permissions: group.permissions
					.filter((permission) => offered.includes(permission.name))
					.map((permission) => ({ ...permission, reason: locked?.(permission.name) }))
			}))
			.filter((group) => group.permissions.length > 0)
	);

	const reasons = $derived([
		...new Set(
			offeredGroups.flatMap((group) =>
				group.permissions.flatMap((p) => (p.reason ? [p.reason] : []))
			)
		)
	]);

	const shown = $derived(
		offeredGroups.map((group) => {
			// The ones the heading's box ticks and unticks: those that can be changed.
			const free = group.permissions.filter((p) => !p.reason).map((p) => p.name);
			return {
				label: group.label,
				free,
				ticked: free.filter((name) => value.includes(name)).length,
				permissions: group.permissions.map((permission) => ({
					...permission,
					on: value.includes(permission.name),
					reasonIndex: permission.reason ? reasons.indexOf(permission.reason) : -1
				}))
			};
		})
	);

	function set(names: Permission[], on: boolean) {
		const next = new Set(value);
		for (const name of names) {
			if (on) next.add(name);
			else next.delete(name);
		}
		value = ordered(next);
	}

	const item = 'flex min-h-7 items-center gap-2.5 text-[13px] pointer-coarse:min-h-11';
</script>

<div class="flex flex-col gap-3">
	{#each shown as group, index (group.label)}
		<div role="group" aria-labelledby="{uid}-{index}" class="flex flex-col">
			{#if group.free.length > 1}
				<label for="{uid}-{index}-all" class="{item} font-medium">
					<Checkbox
						id="{uid}-{index}-all"
						checked={group.ticked === group.free.length}
						indeterminate={group.ticked > 0 && group.ticked < group.free.length}
						{disabled}
						aria-label="All of {group.label}"
						onCheckedChange={(on) => set(group.free, on === true)}
					/>
					<span id="{uid}-{index}">{group.label}</span>
				</label>
			{:else}
				<span id="{uid}-{index}" class="{item} pl-[26px] font-medium">{group.label}</span>
			{/if}
			<div class="grid gap-x-4 pl-[26px] sm:grid-cols-2">
				{#each group.permissions as permission (permission.name)}
					<div
						class={permission.name === 'startup.command' && permission.on ? 'sm:col-span-2' : ''}
					>
						<label
							for="{uid}-{permission.name}"
							class={[item, permission.reason && 'text-text-secondary']}
						>
							<Checkbox
								id="{uid}-{permission.name}"
								checked={permission.on}
								disabled={disabled || Boolean(permission.reason)}
								aria-describedby={permission.reasonIndex >= 0
									? `${uid}-reason-${permission.reasonIndex}`
									: undefined}
								onCheckedChange={(checked) => set([permission.name], checked === true)}
							/>
							{permission.label}
						</label>
						{#if permission.name === 'startup.command' && permission.on}
							<p class="pb-1 pl-[26px] text-xs leading-4 text-warning">{COMMAND_WARNING}</p>
						{/if}
					</div>
				{/each}
			</div>
		</div>
	{/each}

	{#each reasons as reason, index (reason)}
		<p id="{uid}-reason-{index}" class="text-xs leading-4 text-text-secondary">{reason}</p>
	{/each}
</div>
