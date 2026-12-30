// Dark or light, as this browser shows the panel. The script in `app.html` sets it before the
// first paint; this keeps it right while the page is open.
export type ThemeChoice = 'dark' | 'light' | 'system';

const KEY = 'kurogane:theme';

const isChoice = (value: unknown): value is ThemeChoice =>
	value === 'dark' || value === 'light' || value === 'system';

function stored(): ThemeChoice | null {
	try {
		const value = localStorage.getItem(KEY);
		return isChoice(value) ? value : null;
	} catch {
		return null;
	}
}

const browser = typeof document !== 'undefined';
const lightSystem = browser ? matchMedia('(prefers-color-scheme: light)') : undefined;
const given = browser ? document.documentElement.dataset.defaultTheme : undefined;

let chosen = $state(stored());
let panelDefault = $state<ThemeChoice>(isChoice(given) ? given : 'dark');
let systemLight = $state(lightSystem?.matches ?? false);

export const appearance = {
	/** What this person chose, or else what the panel starts people with. */
	get choice(): ThemeChoice {
		return chosen ?? panelDefault;
	},
	get theme(): 'dark' | 'light' {
		const choice = chosen ?? panelDefault;
		return choice === 'light' || (choice === 'system' && systemLight) ? 'light' : 'dark';
	}
};

function paint() {
	if (!browser) return;
	const root = document.documentElement;
	root.dataset.theme = appearance.theme;
	const meta = (name: string, content: string) =>
		document.querySelector(`meta[name="${name}"]`)?.setAttribute('content', content);
	meta('color-scheme', appearance.theme);
	meta('theme-color', getComputedStyle(root).getPropertyValue('--background').trim());
}

export function chooseTheme(choice: ThemeChoice): void {
	chosen = choice;
	try {
		localStorage.setItem(KEY, choice);
	} catch {
		// Storage can be blocked. The choice then lasts for this visit only.
	}
	paint();
}

/** Takes over a default that an admin has just changed. */
export function setDefaultTheme(choice: ThemeChoice): void {
	panelDefault = choice;
	paint();
}

lightSystem?.addEventListener('change', (event) => {
	systemLight = event.matches;
	paint();
});
if (browser) {
	// What another tab chose.
	addEventListener('storage', (event) => {
		if (event.key !== KEY && event.key !== null) return;
		chosen = stored();
		paint();
	});
}
