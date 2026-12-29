<!--
	Permissions as design 17 draws them: a column for each group, a row for each permission
	with its name in the API under it. One that cannot be changed stays visible and disabled,
	and the reason is said once under the grid.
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
		offeredGroups.map((group) => ({
			label: group.label,
			permissions: group.permissions.map((permission) => ({
				...permission,
				on: value.includes(permission.name),
				reasonIndex: permission.reason ? reasons.indexOf(permission.reason) : -1
			}))
		}))
	);

	function set(name: Permission, on: boolean) {
		const next = new Set(value);
		if (on) next.add(name);
		else next.delete(name);
		value = ordered(next);
	}
</script>

<div class="flex flex-col gap-5">
	<div class="grid grid-cols-[repeat(auto-fit,minmax(min(280px,100%),1fr))] gap-x-8 gap-y-6">
		{#each shown as group, index (group.label)}
			<div role="group" aria-labelledby="{uid}-{index}" class="flex flex-col">
				<h3 id="{uid}-{index}" class="pb-2 text-[13px] font-medium text-text-secondary">
					{group.label}
				</h3>
				{#each group.permissions as permission (permission.name)}
					<div class="border-t border-border">
						<label
							for="{uid}-{permission.name}"
							class={[
								'flex min-h-12 items-center gap-3 py-1.5',
								permission.reason && 'text-text-secondary'
							]}
						>
							<Checkbox
								id="{uid}-{permission.name}"
								checked={permission.on}
								disabled={disabled || Boolean(permission.reason)}
								aria-describedby={permission.reasonIndex >= 0
									? `${uid}-reason-${permission.reasonIndex}`
									: undefined}
								onCheckedChange={(checked) => set(permission.name, checked === true)}
							/>
							<span class="flex flex-col">
								<span>{permission.label}</span>
								<span class="font-mono text-xs leading-4 text-text-secondary">
									{permission.name}
								</span>
							</span>
						</label>
						{#if permission.name === 'startup.command' && permission.on}
							<p class="pb-2 pl-7 text-xs leading-4 text-warning">{COMMAND_WARNING}</p>
						{/if}
					</div>
				{/each}
			</div>
		{/each}
	</div>

	{#if reasons.length > 0}
		<div class="flex flex-col gap-1">
			{#each reasons as reason, index (reason)}
				<p id="{uid}-reason-{index}" class="text-xs leading-4 text-text-secondary">{reason}</p>
			{/each}
		</div>
	{/if}
</div>
