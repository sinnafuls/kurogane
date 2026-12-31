// The panel's side of an extension's frame, as docs/api/extensions.md describes it. The page in
// the frame is not trusted: everything that comes over the port is checked for its type and
// size and counted, and nothing but what the contract names goes back.
import { toast } from 'svelte-sonner';
import { extensionsApi } from '#lib/api/extensions.js';
import type { Permission } from '#lib/api/panel.js';
import { visibleText } from '#lib/components/app/untrusted-text.svelte';

export interface FrameOptions {
	/** The whole path of the page. */
	page: string;
	/** Names the frame for people who do not see it. */
	title: string;
	extension: string;
	/** The extension's name, which its messages are shown with. */
	name: string;
	slot: 'console.below' | 'server.tab' | 'admin.page' | 'person.page';
	/** Left out on a page that is about no server. */
	serverId?: string;
	person: { username: string; permissions: Permission[] };
	/** The frame will not work from here on, and why. */
	onStopped: (why: 'silent' | 'left' | 'flood') => void;
	onSessionEnded: () => void;
	/** An address the browser would not open now: the person is asked, and their click opens it. */
	onAsk: (url: string) => void;
	/** The frame asked for another height. */
	onHeight?: (px: number) => void;
}

const READY_MS = 10_000;
const WINDOW_MS = 10_000;
/** More messages than this in one window, of any sort, and the port is closed. */
const FLOOD = 1000;
const LIMITS = { call: 40, open: 5, resize: 200, toast: 3 };
const CALLS_AT_ONCE = 4;
const MAX_METHOD = 64;
const MAX_INPUT = 128 * 1024;
const MAX_URL = 2048;
const MAX_TOAST = 200;
export const ROW_HEIGHT = 48;
const ROW_MAX = 160;
const PAGE_MIN = 120;
const PAGE_MAX = 20_000;

const TOKENS = [
	'--background',
	'--sidebar',
	'--well',
	'--surface',
	'--raised',
	'--selected',
	'--border',
	'--border-subtle',
	'--border-strong',
	'--text',
	'--text-secondary',
	'--text-tertiary',
	'--accent',
	'--running',
	'--warning',
	'--danger',
	'--radius-control',
	'--radius-panel',
	'--control-height',
	'--font-sans',
	'--font-mono'
];

function look() {
	const root = document.documentElement;
	const style = getComputedStyle(root);
	return {
		theme: root.dataset.theme === 'light' ? 'light' : 'dark',
		tokens: Object.fromEntries(TOKENS.map((name) => [name, style.getPropertyValue(name).trim()]))
	};
}

/**
 * The address to open for what a frame asked, or nothing where it may not be opened: only
 * `http`, `https` or a path of the panel that begins with one `/`.
 */
export function openable(url: unknown, origin: string): string | undefined {
	if (typeof url !== 'string' || url.length === 0 || url.length > MAX_URL) return;
	// Browsers drop some of these and read `\` as `/`, which would hide where it leads.
	if (/[\u0000-\u001f\u007f-\u009f\\]/.test(url) || url !== url.trim()) return;
	const path = url.startsWith('/');
	if (path ? url.startsWith('//') : !/^https?:\/\//i.test(url)) return;
	let parsed: URL;
	try {
		parsed = new URL(url, origin);
	} catch {
		return;
	}
	if (path && parsed.origin !== origin) return;
	// Its own pages belong in a frame, not under the panel's address in a tab.
	if (parsed.origin === origin && parsed.pathname.startsWith('/extension-files/')) return;
	return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.href : undefined;
}

const record = (value: unknown): Record<string, unknown> | undefined =>
	typeof value === 'object' && value !== null && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: undefined;

/** The input of a call as JSON would carry it, or nothing where it cannot or is too large. */
function asJson(input: unknown): { value: unknown } | undefined {
	try {
		const text = JSON.stringify(input ?? null);
		if (text === undefined || new TextEncoder().encode(text).length > MAX_INPUT) return;
		return { value: JSON.parse(text) };
	} catch {
		// A cycle, or a BigInt.
		return;
	}
}

export const openLink = (url: string) => window.open(url, '_blank', 'noopener,noreferrer');

/** Puts the frame into `container`. Returns what takes it away again and closes the port. */
export function hostFrame(container: HTMLElement, options: FrameOptions): () => void {
	// Only the panel's own extension files are framed.
	if (!options.page.startsWith('/extension-files/')) {
		options.onStopped('silent');
		return () => {};
	}

	const frame = document.createElement('iframe');
	// Before the address. Never with `allow-same-origin`.
	frame.setAttribute('sandbox', 'allow-scripts');
	frame.setAttribute('referrerpolicy', 'no-referrer');
	frame.title = options.title;
	frame.className = 'block w-full border-0';
	// A frame whose colour scheme differs from its element's gets an opaque backdrop. A page that
	// declares none is `light`; `normal` here would follow the panel's.
	frame.style.colorScheme = 'light';
	frame.style.height = options.slot === 'console.below' ? `${ROW_HEIGHT}px` : '60svh';

	let port: MessagePort | undefined;
	let sent = false;
	let ready = false;
	let over = false;
	let calls = 0;
	let windowStart = 0;
	let total = 0;
	let counts: Record<string, number> = {};
	let shownLook = '';

	const timer = setTimeout(() => stop('silent'), READY_MS);
	const observer = new MutationObserver(() => {
		const next = look();
		const text = JSON.stringify(next);
		if (text === shownLook) return;
		shownLook = text;
		port?.postMessage({ event: 'theme', ...next });
	});

	function close() {
		over = true;
		clearTimeout(timer);
		observer.disconnect();
		port?.close();
		port = undefined;
	}

	function stop(why: Parameters<FrameOptions['onStopped']>[0]) {
		if (over) return;
		close();
		frame.remove();
		options.onStopped(why);
	}

	/** Whether this is one too many of its sort. */
	function tooMany(method: keyof typeof LIMITS): boolean {
		counts[method] = (counts[method] ?? 0) + 1;
		return counts[method] > LIMITS[method];
	}

	function receive({ data }: MessageEvent) {
		if (over) return;
		const now = performance.now();
		if (now - windowStart > WINDOW_MS) {
			windowStart = now;
			total = 0;
			counts = {};
		}
		if (++total > FLOOD) return stop('flood');

		const message = record(data);
		if (!message) return;
		if (!ready) {
			if (message.ready !== true) return;
			ready = true;
			clearTimeout(timer);
			return;
		}
		const { id, method } = message;
		if (!(typeof id === 'string' && id.length <= 64) && !Number.isFinite(id)) return;
		const answer = (ok: unknown) => port?.postMessage({ id, ok });
		const refuse = (code: string, text: string) =>
			port?.postMessage({ id, error: { code, message: text } });
		if (method !== 'call' && method !== 'open' && method !== 'resize' && method !== 'toast') {
			return refuse('unknown_method', 'There is no such method.');
		}
		if (tooMany(method)) return refuse('rate_limited', 'Too many requests. Try again in a moment.');
		const params = record(message.params);
		if (!params) return refuse('bad_request', 'The parameters are missing.');

		if (method === 'resize') {
			const { height } = params;
			if (typeof height !== 'number' || !Number.isFinite(height)) {
				return refuse('bad_request', 'The height is not a number.');
			}
			const [min, max] = options.slot === 'console.below' ? [0, ROW_MAX] : [PAGE_MIN, PAGE_MAX];
			const px = Math.round(Math.min(max, Math.max(min, height)));
			frame.style.height = `${px}px`;
			options.onHeight?.(px);
			return answer(null);
		}
		if (method === 'toast') {
			const { text } = params;
			if (typeof text !== 'string' || !text.trim()) {
				return refuse('bad_request', 'There is no text.');
			}
			// Cut before it is made visible, so that a huge text costs nothing.
			const said = visibleText(text.slice(0, MAX_TOAST * 2));
			const short = said.length > MAX_TOAST ? `${said.slice(0, MAX_TOAST)}…` : said;
			toast(`${visibleText(options.name)}: ${short}`);
			return answer(null);
		}
		if (method === 'open') {
			const url = openable(params.url, location.origin);
			if (!url) return refuse('bad_request', 'That address cannot be opened.');
			// One click in the frame, one tab, also where the browser lets this panel open any.
			// With `noopener` a blocked tab cannot be told from an opened one, so it is asked first.
			if (navigator.userActivation?.isActive && document.activeElement === frame) {
				openLink(url);
			} else options.onAsk(url);
			return answer(null);
		}
		void run(params, answer, refuse);
	}

	async function run(
		params: Record<string, unknown>,
		answer: (ok: unknown) => void,
		refuse: (code: string, text: string) => void
	) {
		const { method } = params;
		if (typeof method !== 'string' || !method || method.length > MAX_METHOD) {
			return refuse('bad_request', 'The method is not a name.');
		}
		const input = asJson(params.input);
		if (!input) return refuse('bad_request', 'The input is not JSON, or is too large.');
		if (calls >= CALLS_AT_ONCE) {
			return refuse('rate_limited', 'Too many calls at once. Try again in a moment.');
		}
		calls++;
		const result = await extensionsApi.call(
			options.extension,
			method,
			input.value,
			options.serverId,
			options.slot === 'person.page'
		);
		calls--;
		if (over) return;
		if (result.ok) return answer(result.data.result);
		if (result.code === 'unauthenticated') options.onSessionEnded();
		refuse(result.code, result.message);
	}

	frame.addEventListener('load', () => {
		if (over) return;
		// The port is sent once. A second load is another document, which gets nothing.
		if (sent) return stop('left');
		sent = true;
		const channel = new MessageChannel();
		port = channel.port1;
		port.onmessage = receive;
		const first = look();
		shownLook = JSON.stringify(first);
		observer.observe(document.documentElement, { attributes: true });
		// A sandboxed frame has no origin that could be named. Only this window gets it.
		frame.contentWindow?.postMessage(
			{
				kurogane: 1,
				slot: options.slot,
				server: options.serverId === undefined ? null : { id: options.serverId },
				person: {
					username: options.person.username,
					permissions: [...options.person.permissions]
				},
				...first
			},
			'*',
			[channel.port2]
		);
	});

	frame.src = options.page;
	container.append(frame);

	return () => {
		close();
		frame.remove();
	};
}
