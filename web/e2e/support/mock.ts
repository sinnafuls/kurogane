// Answers for endpoints that a test gives itself: the pages are real, and so is everything
// else they ask the panel.
import type { Page } from '@playwright/test';

export interface Asked {
	method: string;
	/** The path after `/api/v1`. */
	path: string;
	body: any;
	headers: Record<string, string>;
}

/** A status and what comes with it. A string is the code of a refusal. */
export type Answer = [status: number, body?: unknown];

/**
 * Sends every request whose path under `/api/v1` matches to `answer`, and returns them as they
 * come in. An unanswered request is left for the panel.
 */
export async function mockApi(
	page: Page,
	paths: RegExp,
	answer: (asked: Asked) => Answer | undefined
): Promise<Asked[]> {
	const asked: Asked[] = [];
	await page.route(
		(url) => url.pathname.startsWith('/api/v1') && paths.test(url.pathname.slice(7)),
		async (route) => {
			const request = route.request();
			const one: Asked = {
				method: request.method(),
				path: new URL(request.url()).pathname.slice(7),
				body: request.postDataJSON(),
				headers: request.headers()
			};
			const reply = answer(one);
			if (!reply) return route.fallback();
			asked.push(one);
			const [status, body] = reply;
			if (status >= 400) {
				const refusal = typeof body === 'string' ? { code: body } : (body as object);
				return route.fulfill({
					status,
					headers: { 'content-type': 'application/problem+json' },
					body: JSON.stringify({ title: 'No', status, ...refusal })
				});
			}
			return route.fulfill(body === undefined ? { status } : { status, json: body });
		}
	);
	return asked;
}

export const uuid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
