/** What the interface shows for a server. Asleep is offline with a flag; unknown means its node is offline. */
export type ServerState =
	| 'installing'
	| 'install_failed'
	| 'offline'
	| 'asleep'
	| 'starting'
	| 'running'
	| 'stopping'
	| 'crashed'
	| 'unknown';
