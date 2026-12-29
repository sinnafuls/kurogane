// The rule for a new password, as docs/api/auth.md states it: 12 to 1024 characters, not trimmed.
const MIN = 12;
const MAX = 1024;

export const PASSWORD_HINT = `At least ${MIN} characters.`;

/** Why the panel would refuse a new password, or nothing. */
export function passwordProblem(password: string): string | undefined {
	const length = Array.from(password).length;
	if (length < MIN) return `Use at least ${MIN} characters.`;
	if (length > MAX) return `Use at most ${MAX} characters.`;
	return undefined;
}
