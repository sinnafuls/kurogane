// A schedule's cron in words, and the common choices the form offers. Words are given only for
// the shapes that are fully understood here; anything else is shown as the cron itself. When a
// schedule fires next is never worked out here: the panel says.

export const WEEKDAYS = [
	'Sunday',
	'Monday',
	'Tuesday',
	'Wednesday',
	'Thursday',
	'Friday',
	'Saturday'
];
const MONTHS = [
	'January',
	'February',
	'March',
	'April',
	'May',
	'June',
	'July',
	'August',
	'September',
	'October',
	'November',
	'December'
];

const short = (names: string[]) => names.map((name) => name.slice(0, 3).toLowerCase());

/** A number or a name of three letters, within its field's range. */
function value(text: string, min: number, max: number, names: string[] = []) {
	const named = short(names).indexOf(text.toLowerCase());
	if (named >= 0) return named + min;
	if (!/^\d{1,2}$/.test(text)) return undefined;
	const number = Number(text);
	return number >= min && number <= max ? number : undefined;
}

const pad = (number: number) => String(number).padStart(2, '0');

function joined(items: string[]): string {
	return items.length < 2 ? items.join('') : `${items.slice(0, -1).join(', ')} and ${items.at(-1)}`;
}

/** "Monday and Thursday", "Monday to Friday", or nothing where it is not plain. */
function weekdays(field: string): string | undefined {
	const range = field.split('-');
	if (range.length === 2) {
		const [from, to] = range.map((part) => value(part, 0, 7, WEEKDAYS));
		if (from === undefined || to === undefined || from >= to || to - from > 5) return undefined;
		return `${WEEKDAYS[from]} to ${WEEKDAYS[to % 7]}`;
	}
	const days = field.split(',').map((part) => value(part, 0, 7, WEEKDAYS));
	if (days.some((day) => day === undefined)) return undefined;
	// Monday first, and Sunday, which is 0 or 7, last.
	const unique = [...new Set(days.map((day) => (day as number) % 7 || 7))].sort((a, b) => a - b);
	return joined(unique.map((day) => WEEKDAYS[day % 7]));
}

/** The expression in words, or nothing: then the cron itself is what can be shown. */
export function cronInWords(cron: string): string | undefined {
	const fields = cron.trim().split(/\s+/);
	if (fields.length !== 5) return undefined;
	const [minute, hour, date, month, weekday] = fields;
	const everyDay = date === '*' && month === '*' && weekday === '*';

	// A step is "every n" only where it divides the hour or the day evenly.
	const step = (field: string, whole: number) => {
		const found = /^\*\/(\d{1,2})$/.exec(field);
		const number = found ? Number(found[1]) : 0;
		return number > 1 && number < whole && whole % number === 0 ? number : undefined;
	};

	if (hour === '*' && everyDay) {
		if (minute === '*') return 'Every minute';
		const every = step(minute, 60);
		if (every) return `Every ${every} minutes`;
	}
	const m = value(minute, 0, 59);
	if (m === undefined) return undefined;
	const past = m === 0 ? 'on the hour' : `at :${pad(m)}`;
	if (everyDay) {
		if (hour === '*') return `Every hour, ${past}`;
		const every = step(hour, 24);
		if (every) return `Every ${every} hours, ${past}`;
	}
	const h = value(hour, 0, 23);
	if (h === undefined) return undefined;
	const at = `at ${pad(h)}:${pad(m)}`;
	if (everyDay) return `Every day ${at}`;

	if (date === '*' && month === '*') {
		const days = weekdays(weekday);
		return days && `Every ${days} ${at}`;
	}
	const d = value(date, 1, 31);
	if (d === undefined || weekday !== '*') return undefined;
	if (month === '*') {
		return d === 1 ? `First day of each month ${at}` : `Day ${d} of each month ${at}`;
	}
	const mo = value(month, 1, 12, MONTHS);
	// A date that no month of that name has, such as 30 February, never comes.
	if (mo === undefined || d > new Date(2024, mo, 0).getDate()) return undefined;
	return `Every year on ${d} ${MONTHS[mo - 1]} ${at}`;
}

export type Repeat = 'hour' | 'day' | 'week' | 'month' | 'custom';

/** The fields of the form. Those a choice does not use keep what they had. */
export interface Timing {
	repeat: Repeat;
	/** Past the hour, for every hour. */
	minute: string;
	/** "04:00". */
	time: string;
	/** 0 is Sunday. */
	weekday: string;
	/** Day of the month. */
	date: string;
	custom: string;
}

/** The choice that writes exactly this cron, or the custom field. */
export function timingOf(cron: string): Timing {
	const timing: Timing = {
		repeat: 'custom',
		minute: '0',
		time: '04:00',
		weekday: '1',
		date: '1',
		custom: cron
	};
	const [minute, hour, date, month, weekday, more] = cron.trim().split(/\s+/);
	const m = value(minute ?? '', 0, 59);
	if (more !== undefined || m === undefined || month !== '*') return timing;
	if (hour === '*' && date === '*' && weekday === '*') {
		return { ...timing, repeat: 'hour', minute: String(m) };
	}
	const h = value(hour ?? '', 0, 23);
	if (h === undefined) return timing;
	const time = `${pad(h)}:${pad(m)}`;
	if (date === '*' && weekday === '*') return { ...timing, repeat: 'day', time };
	const day = value(weekday ?? '', 0, 7);
	if (date === '*' && day !== undefined) {
		return { ...timing, repeat: 'week', time, weekday: String(day % 7) };
	}
	const d = value(date ?? '', 1, 31);
	if (d !== undefined && weekday === '*') {
		return { ...timing, repeat: 'month', time, date: String(d) };
	}
	return timing;
}

/** The cron of what the form holds, or nothing where a field of the choice is not filled in. */
export function cronOf(timing: Timing): string | undefined {
	if (timing.repeat === 'custom') return timing.custom.trim() || undefined;
	if (timing.repeat === 'hour') {
		const m = value(timing.minute.trim(), 0, 59);
		return m === undefined ? undefined : `${m} * * * *`;
	}
	const [hour, minute] = timing.time.split(':');
	const h = value(hour ?? '', 0, 23);
	const m = value(minute ?? '', 0, 59);
	if (h === undefined || m === undefined) return undefined;
	if (timing.repeat === 'day') return `${m} ${h} * * *`;
	if (timing.repeat === 'week') return `${m} ${h} * * ${timing.weekday}`;
	const d = value(timing.date.trim(), 1, 31);
	return d === undefined ? undefined : `${m} ${h} ${d} * *`;
}

/** "Today, 04:00", "Tomorrow, 04:00" or "Mon 28 Dec, 05:30", as the clock of that zone has it. */
export function inZone(at: number, now: number, timeZone: string): string {
	try {
		const format = (options: Intl.DateTimeFormatOptions, time: number) =>
			new Intl.DateTimeFormat('en-GB', { ...options, timeZone }).format(time);
		const clock = format({ hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }, at);
		const date = (time: number) =>
			format({ year: 'numeric', month: '2-digit', day: '2-digit' }, time)
				.split('/')
				.reverse()
				.join('-');
		const days = Math.round((Date.parse(date(at)) - Date.parse(date(now))) / 86_400_000);
		if (days === 0) return `Today, ${clock}`;
		if (days === 1) return `Tomorrow, ${clock}`;
		if (days === -1) return `Yesterday, ${clock}`;
		const year = date(at).slice(0, 4) !== date(now).slice(0, 4);
		const day = format(
			{ weekday: 'short', day: 'numeric', month: 'short', year: year ? 'numeric' : undefined },
			at
		).replace(',', '');
		return `${day}, ${clock}`;
	} catch {
		// A zone the panel knows and this browser does not: say the time in one it does.
		return `${inZone(at, now, 'UTC')} UTC`;
	}
}
