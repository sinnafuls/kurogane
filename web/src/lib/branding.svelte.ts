// The panel's name and logo. The panel puts them into the page as it sends it, so nothing is
// asked for and nothing changes after the first paint. See docs/api/branding.md.
import { setDefaultTheme, type ThemeChoice } from './appearance.svelte.js';

/** What the panel is called until it is given another name. */
export const OWN_NAME = 'Kurogane';

export interface Branding {
	name: string;
	accent_dark: string | null;
	accent_light: string | null;
	default_theme: ThemeChoice;
	logo: string | null;
	icon: string | null;
}

const browser = typeof document !== 'undefined';

function meta(name: string): string | undefined {
	if (!browser) return undefined;
	return document.querySelector<HTMLMetaElement>(`meta[name="${name}"]`)?.content;
}

const shown = $state({
	name: meta('application-name') || OWN_NAME,
	logo: meta('panel-logo') ?? null
});

export const branding: Readonly<typeof shown> = shown;

/** The title of a page, such as `Users · Kurogane`. */
export function pageTitle(...parts: (string | null | undefined)[]): string {
	return [...parts.filter(Boolean), shown.name].join(' · ');
}

/** Shows a change an admin has just saved, without loading the page again. */
export function showBranding(next: Branding): void {
	shown.name = next.name;
	shown.logo = next.logo;
	setDefaultTheme(next.default_theme);

	let style = document.getElementById('panel-accent');
	if (!style) {
		style = document.createElement('style');
		style.id = 'panel-accent';
		document.head.append(style);
	}
	style.textContent = (['dark', 'light'] as const)
		.map((theme) => {
			const accent = next[`accent_${theme}`];
			return accent ? `html[data-theme='${theme}']{--accent:${accent}}` : '';
		})
		.join('');

	const links = [...document.querySelectorAll<HTMLLinkElement>('link[rel="icon"]')];
	if (next.icon) {
		const link = document.createElement('link');
		link.rel = 'icon';
		link.type = 'image/png';
		link.href = next.icon;
		links.forEach((old) => old.remove());
		document.head.append(link);
	} else {
		links.forEach((old) => old.remove());
		for (const [href, attribute, value] of [
			['/favicon.ico', 'sizes', '32x32'],
			['/favicon.svg', 'type', 'image/svg+xml']
		]) {
			const link = document.createElement('link');
			link.rel = 'icon';
			link.href = href;
			link.setAttribute(attribute, value);
			document.head.append(link);
		}
	}
}
