// What a person chose for this browser. Nothing of it is sent to the panel.
const KEYS = {
	/** Covers addresses until they are pointed at, for streaming. */
	privacy: 'kurogane:privacy',
	/** Asks before a stop or a restart. A kill always asks. */
	confirmPower: 'kurogane:confirm-power'
} as const;

type Name = keyof typeof KEYS;

function read(name: Name): boolean {
	try {
		return localStorage.getItem(KEYS[name]) === '1';
	} catch {
		return false;
	}
}

const chosen = $state<Record<Name, boolean>>({
	privacy: read('privacy'),
	confirmPower: read('confirmPower')
});

export const preferences: Readonly<Record<Name, boolean>> = chosen;

export function setPreference(name: Name, on: boolean): void {
	chosen[name] = on;
	try {
		localStorage.setItem(KEYS[name], on ? '1' : '0');
	} catch {
		// Storage can be blocked. The choice then lasts for this visit only.
	}
}

/** Takes over what another tab chose. */
export function rereadPreferences(): void {
	for (const name of Object.keys(KEYS) as Name[]) chosen[name] = read(name);
}
