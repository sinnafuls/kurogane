// A console socket for `tools/e2e-node.sh`. It prints what arrives, one JSON object a line.
//
// usage: node console.mjs URL [--send TEXT] [--until REGEX] [--for SECONDS] [--timeout SECONDS]
//
// With `--until` it succeeds once a line of the server's own output matches. With `--send` the
// history is let through first and only lines after the command count. With `--for` it listens
// that long and succeeds. The cookie and origin come from E2E_COOKIE and E2E_ORIGIN.
import process from 'node:process';
import { parseArgs } from 'node:util';

const { values, positionals } = parseArgs({
	allowPositionals: true,
	options: {
		send: { type: 'string' },
		until: { type: 'string' },
		for: { type: 'string' },
		timeout: { type: 'string', default: '60' }
	}
});
const until = values.until ? new RegExp(values.until) : undefined;

const socket = new WebSocket(positionals[0], {
	headers: { cookie: process.env.E2E_COOKIE ?? '', origin: process.env.E2E_ORIGIN ?? '' }
});
let done = false;
// The history holds the answers to earlier commands, which must not count for this one.
let listening = !values.send;
let sent = false;

function finish(code, why) {
	if (done) return;
	done = true;
	if (why) process.stderr.write(`console: ${why}\n`);
	process.exitCode = code;
	clearTimeout(limit);
	socket.close();
	// A panel that never answers the close must not keep the script waiting.
	setTimeout(() => process.exit(), 2000).unref();
}

const limit = setTimeout(
	() => finish(1, `nothing matched ${values.until} in ${values.timeout} s`),
	Number(values.timeout) * 1000
);
if (values.for) setTimeout(() => finish(0), Number(values.for) * 1000);

const print = (object) => process.stdout.write(`${JSON.stringify(object)}\n`);

socket.addEventListener('message', (event) => {
	const message = JSON.parse(event.data);
	if (message.type === 'state' && values.send && !sent) {
		sent = true;
		setTimeout(() => {
			listening = true;
			socket.send(JSON.stringify({ type: 'command', text: values.send }));
		}, 1000);
	}
	if (message.type === 'error') finish(1, `${message.code}: ${message.detail}`);
	if (message.type === 'skipped') print({ skipped: message.count });
	if (message.type !== 'console') return;
	for (const { seq, source, text } of message.lines) {
		print({ seq, source, text });
		if (listening && source === 'server' && until?.test(text)) finish(0);
	}
});
socket.addEventListener('error', (event) => finish(1, event.message ?? 'the socket failed'));
socket.addEventListener('close', (event) => finish(1, `closed with ${event.code}`));
