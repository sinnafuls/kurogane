import { toast } from 'svelte-sonner';

/** Copies text and says so. `what` names it, such as "Token". Returns whether it worked. */
export async function copyText(text: string, what: string): Promise<boolean> {
	try {
		await navigator.clipboard.writeText(text);
		toast(`${what} copied`);
		return true;
	} catch {
		toast.error(`Could not copy the ${what.toLowerCase()}`);
		return false;
	}
}
