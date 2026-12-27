const KB = 1024;
const MB = KB ** 2;
const GB = KB ** 3;

/** An amount in use, with one decimal so it does not jump as it changes. */
export function bytesUsed(bytes: number): string {
	if (bytes >= GB) return `${(bytes / GB).toFixed(1)} GB`;
	return `${Math.round(bytes / MB)} MB`;
}

/** A limit, without a pointless ".0". */
export function bytesLimit(bytes: number): string {
	if (bytes >= GB) return `${Number((bytes / GB).toFixed(1))} GB`;
	return `${Math.round(bytes / MB)} MB`;
}

export function bytesPerSecond(bytes: number): string {
	if (bytes >= MB) return `${(bytes / MB).toFixed(1)} MB/s`;
	return `${Math.round(bytes / KB)} KB/s`;
}

/** CPU limits are in percent of one core. */
export function coreCount(limitPercent: number): string {
	const cores = Number((limitPercent / 100).toFixed(1));
	return cores === 1 ? '1 core' : `${cores} cores`;
}

export function uptime(milliseconds: number): string {
	const minutes = Math.max(0, Math.floor(milliseconds / 60_000));
	const hours = Math.floor(minutes / 60);
	const days = Math.floor(hours / 24);
	const two = (value: number) => String(value).padStart(2, '0');
	if (days > 0) return `${days}d ${two(hours % 24)}h`;
	if (hours > 0) return `${hours}h ${two(minutes % 60)}m`;
	return `${minutes}m`;
}

const startFormat = new Intl.DateTimeFormat(undefined, {
	weekday: 'short',
	hour: '2-digit',
	minute: '2-digit',
	hourCycle: 'h23'
});

/** A weekday and time, such as "Wed 15:05". */
export function startedText(at: number): string {
	const parts = startFormat.formatToParts(at);
	const part = (type: string) => parts.find((entry) => entry.type === type)?.value ?? '';
	return `${part('weekday')} ${part('hour')}:${part('minute')}`;
}
