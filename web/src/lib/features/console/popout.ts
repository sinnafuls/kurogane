import { resolve } from '$app/paths';
import { toast } from 'svelte-sonner';

/** Opens a server's console in a small window of its own, one per server. */
export function popOutConsole(id: string): void {
	const href = resolve('/(app)/servers/[id]/console', { id });
	// Without an address, a window that already has this name is returned as it is.
	const popup = window.open('', `kurogane-console-${id}`, 'popup,width=900,height=560');
	if (!popup) {
		toast.error('The browser blocked the window. Allow pop-ups for this panel and try again.');
		return;
	}
	let there = false;
	try {
		there = popup.location.pathname === href;
	} catch {
		// The window was taken to another site, which may not be read.
	}
	if (!there) popup.location.href = href;
	popup.focus();
}
