const units = ['B', 'KB', 'MB', 'GB', 'TB'];

export function fileSize(bytes: number): string {
	let value = bytes;
	let unit = 0;
	while (value >= 1024 && unit < units.length - 1) {
		value /= 1024;
		unit += 1;
	}
	return `${unit === 0 ? value : value.toFixed(1)} ${units[unit]}`;
}

const day = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short' });
const dayAndYear = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'short',
	year: 'numeric'
});
export const fullTime = new Intl.DateTimeFormat('en-GB', {
	dateStyle: 'medium',
	timeStyle: 'short'
});

/** "Just now", "4 min ago", "Yesterday", "12 Dec". */
export function modified(at: number, now: number): string {
	const minutes = Math.floor((now - at) / 60_000);
	if (minutes < 1 && minutes > -5) return 'Just now';
	if (minutes >= 1 && minutes < 60) return `${minutes} min ago`;
	const midnight = (time: number) => new Date(time).setHours(0, 0, 0, 0);
	const days = Math.round((midnight(now) - midnight(at)) / 86_400_000);
	if (minutes >= 60 && days === 0) {
		const hours = Math.floor(minutes / 60);
		return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
	}
	if (days === 1) return 'Yesterday';
	if (days > 1 && days < 7) return `${days} days ago`;
	return new Date(at).getFullYear() === new Date(now).getFullYear()
		? day.format(at)
		: dayAndYear.format(at);
}
