import { createContext } from 'svelte';
import type { User } from '#lib/api/client.js';

/** Who is signed in, for the pages inside the signed-in layout. */
export interface Session {
	readonly user: User;
	signOut: () => Promise<void>;
	/** For when the panel answers that nobody is signed in any more. Leads to the sign-in form. */
	ended: () => void;
}

export const [getSession, setSession] = createContext<Session>();
