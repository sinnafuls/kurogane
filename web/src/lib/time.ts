const long = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'long' });
const longWithYear = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'long',
	year: 'numeric'
});

/** "12 December", with the year when it is not this one. */
export function longDate(at: number, now: number): string {
	return new Date(at).getFullYear() === new Date(now).getFullYear()
		? long.format(at)
		: longWithYear.format(at);
}

/** "just now", "5 minutes ago", "yesterday", "on 12 December": for the middle of a sentence. */
export function ago(at: number, now: number): string {
	const minutes = Math.floor((now - at) / 60_000);
	if (minutes < 1) return 'just now';
	if (minutes < 60) return minutes === 1 ? '1 minute ago' : `${minutes} minutes ago`;
	const midnight = (time: number) => new Date(time).setHours(0, 0, 0, 0);
	const days = Math.round((midnight(now) - midnight(at)) / 86_400_000);
	if (days === 0) {
		const hours = Math.floor(minutes / 60);
		return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
	}
	if (days === 1) return 'yesterday';
	if (days < 7) return `${days} days ago`;
	return `on ${longDate(at, now)}`;
}

/** "in 3 days", "in 5 hours", "in a moment". */
export function until(at: number, now: number): string {
	const minutes = Math.ceil((at - now) / 60_000);
	if (minutes <= 1) return 'in a moment';
	if (minutes < 60) return `in ${minutes} minutes`;
	const hours = Math.round(minutes / 60);
	if (hours < 24) return hours === 1 ? 'in 1 hour' : `in ${hours} hours`;
	const days = Math.round(hours / 24);
	return days === 1 ? 'in 1 day' : `in ${days} days`;
}

/**
 * "Firefox on Windows", from what a browser calls itself. Empty when nothing in it is known;
 * the text itself comes from outside and is shown as untrusted where it is shown at all.
 */
export function describeAgent(agent: string): string {
	const browser = /\bEdg(?:e|A|iOS)?\//.test(agent)
		? 'Edge'
		: /\bOPR\//.test(agent)
			? 'Opera'
			: /\b(?:Firefox|FxiOS)\//.test(agent)
				? 'Firefox'
				: /\b(?:Chrome|CriOS)\//.test(agent)
					? 'Chrome'
					: /\bSafari\//.test(agent)
						? 'Safari'
						: '';
	const system = /iPhone/.test(agent)
		? 'iPhone'
		: /iPad/.test(agent)
			? 'iPad'
			: /Android/.test(agent)
				? 'Android'
				: /Windows/.test(agent)
					? 'Windows'
					: /Macintosh|Mac OS X/.test(agent)
						? 'macOS'
						: /CrOS/.test(agent)
							? 'ChromeOS'
							: /Linux/.test(agent)
								? 'Linux'
								: '';
	if (browser && system) return `${browser} on ${system}`;
	return browser || system;
}
