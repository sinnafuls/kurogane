import type { Enrollment, Node } from '#lib/api/panel.js';

/** The signed-in person the preview pretends to have. */
export const viewer = { username: 'sin', is_admin: true };

const MINUTE = 60_000;

/** A token in the real format, made of digits nobody could mistake for a secret. */
const token = `kgn_${'0123456789abcdef'.repeat(4)}_${'fedcba9876543210'.repeat(4)}`;

/** `minutes` from now; negative for a token that has already expired. */
export function enrollment(minutes = 15): Enrollment {
	return {
		token,
		// A documentation host name.
		panel_address: 'panel.example.com:8443',
		expires_at: new Date(Date.now() + minutes * MINUTE).toISOString()
	};
}

export function node(name: string, state: Node['state'] = 'pending'): Node {
	return {
		id: '019400aa-0000-7000-8000-000000000001',
		name,
		public_address: '203.0.113.10',
		public_ip: null,
		memory_limit_bytes: null,
		disk_limit_bytes: null,
		state,
		update: 'unknown',
		system: null,
		usage: null,
		server_count: 0,
		memory_allocated_bytes: 0,
		disk_allocated_bytes: 0,
		mounts: [],
		last_seen_at: null,
		created_at: new Date().toISOString()
	};
}
