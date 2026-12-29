// A mail server that keeps every letter and takes no sign-in, for email with security off.
import { once } from 'node:events';
import { createServer, type AddressInfo, type Socket } from 'node:net';

export interface Letter {
	to: string;
	/** The plain text body. */
	text: string;
	/** The link the letter carries. */
	link: string;
}

function read(to: string, data: string): Letter {
	// The first part is the plain text, in base64.
	const part = /Content-Type: text\/plain[^]*?\r\n\r\n([^]*?)\r\n--/.exec(data)?.[1] ?? '';
	const text = Buffer.from(part, 'base64').toString();
	return { to, text, link: /https?:\/\/\S+/.exec(text)?.[0] ?? '' };
}

function serve(socket: Socket, keep: (letter: Letter) => void): void {
	let held = '';
	let to = '';
	let data: string[] | undefined;
	const say = (line: string) => socket.write(`${line}\r\n`);
	socket.on('error', () => {});
	socket.on('data', (chunk) => {
		held += chunk.toString();
		const lines = held.split('\r\n');
		held = lines.pop() ?? '';
		for (const line of lines) {
			if (data) {
				if (line !== '.') data.push(line.replace(/^\./, ''));
				else {
					keep(read(to, data.join('\r\n')));
					data = undefined;
					say('250 ok');
				}
				continue;
			}
			const command = line.slice(0, 4).toUpperCase();
			if (command === 'RCPT') to = /<(.*)>/.exec(line)?.[1] ?? '';
			if (command === 'DATA') {
				data = [];
				say('354 go on');
			} else if (command === 'QUIT') {
				say('221 bye');
				socket.end();
			} else say('250 ok');
		}
	});
	say('220 localhost');
}

export async function mailServer() {
	const letters: Letter[] = [];
	const sockets = new Set<Socket>();
	const server = createServer((socket) => {
		sockets.add(socket);
		socket.on('close', () => sockets.delete(socket));
		serve(socket, (letter) => letters.push(letter));
	});
	server.listen(0, '127.0.0.1');
	await once(server, 'listening');
	return {
		port: (server.address() as AddressInfo).port,
		letters,
		close() {
			for (const socket of sockets) socket.destroy();
			server.close();
		}
	};
}
