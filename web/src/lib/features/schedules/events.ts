// The triggers, conditions and limits of a schedule that fires when something happens.
import type { ScheduleCondition, ScheduleTrigger } from '#lib/api/data.js';

export const TRIGGERS: { value: ScheduleTrigger; label: string }[] = [
	{ value: 'time', label: 'At set times' },
	{ value: 'server.crashed', label: 'When the server crashes' },
	{ value: 'server.running', label: 'When the server is running' },
	{ value: 'server.offline', label: 'When the server goes offline' },
	{ value: 'backup.succeeded', label: 'When a backup succeeds' },
	{ value: 'backup.failed', label: 'When a backup fails' },
	{ value: 'resource.high', label: 'When a resource alert begins' }
];

export const triggerLabel = (trigger: ScheduleTrigger) =>
	TRIGGERS.find((option) => option.value === trigger)?.label ?? trigger;

export function conditionInWords(condition: ScheduleCondition): string {
	if (condition.kind === 'hours') {
		return `Between ${condition.from} and ${condition.to} (${condition.time_zone})`;
	}
	if (condition.kind === 'exit_code') {
		return condition.is === 'zero' ? 'The exit code is 0' : 'The exit code is not 0';
	}
	return condition.is ? 'It ran out of memory' : 'It did not run out of memory';
}

/** The fields of the conditions that the form offers. An empty one is no condition. */
export interface Conditions {
	hours: boolean;
	from: string;
	to: string;
	zone: string;
	exit: '' | 'zero' | 'nonzero';
	memory: '' | 'yes' | 'no';
	/** More of a kind than the form has fields for, which only the API can add. Kept. */
	more: ScheduleCondition[];
}

export function conditionsForm(list: ScheduleCondition[], zone: string): Conditions {
	const form: Conditions = {
		hours: false,
		from: '22:00',
		to: '06:00',
		zone,
		exit: '',
		memory: '',
		more: []
	};
	for (const condition of list) {
		if (condition.kind === 'hours' && !form.hours) {
			Object.assign(form, { hours: true, from: condition.from, to: condition.to });
			form.zone = condition.time_zone;
		} else if (condition.kind === 'exit_code' && !form.exit) {
			form.exit = condition.is;
		} else if (condition.kind === 'out_of_memory' && !form.memory) {
			form.memory = condition.is ? 'yes' : 'no';
		} else form.more.push(condition);
	}
	return form;
}

/** The hours come first, which is how a refusal of them is put beside their fields. */
export function conditionsOf(form: Conditions, trigger: ScheduleTrigger): ScheduleCondition[] {
	const list: ScheduleCondition[] = [];
	if (form.hours) {
		list.push({ kind: 'hours', from: form.from, to: form.to, time_zone: form.zone });
	}
	if (form.exit) list.push({ kind: 'exit_code', is: form.exit });
	if (form.memory) list.push({ kind: 'out_of_memory', is: form.memory === 'yes' });
	list.push(...form.more);
	// Only a crash has an exit code and can have run out of memory.
	return trigger === 'server.crashed' ? list : list.filter((one) => one.kind === 'hours');
}
