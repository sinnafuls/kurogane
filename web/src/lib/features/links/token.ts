import { goto } from '$app/navigation';

/**
 * Takes the token of a one-time link from the part of the address after `#`, and removes it
 * from the address so that it is in no history entry, bookmark or shared screen. The token is
 * returned and kept nowhere else.
 */
export async function takeToken(): Promise<string> {
	const token = location.hash.slice(1);
	if (location.hash) {
		// The router takes no navigation until the page has started, which is a moment after
		// the first components are mounted.
		await new Promise((resolve) => setTimeout(resolve));
		await goto(location.pathname + location.search, { shallow: true, replace: true, state: {} });
	}
	return token;
}

export type TakeToken = typeof takeToken;
