// Just enough of protocol buffers for the fake node to speak `node.proto`.

/** A field as it goes on the wire: a number, then a varint, bytes, text or a double. */
export type Field = [
	number: number,
	value: bigint | number | boolean | string | Uint8Array | Double
];

export class Double {
	constructor(readonly value: number) {}
}

function varint(value: bigint): number[] {
	let rest = BigInt.asUintN(64, value);
	const bytes: number[] = [];
	do {
		const low = Number(rest & 0x7fn);
		rest >>= 7n;
		bytes.push(rest > 0n ? low | 0x80 : low);
	} while (rest > 0n);
	return bytes;
}

export function encode(fields: Field[]): Buffer {
	const parts: Buffer[] = [];
	const tag = (number: number, type: number) => Buffer.from(varint(BigInt((number << 3) | type)));
	for (const [number, value] of fields) {
		if (value instanceof Double) {
			const bytes = Buffer.alloc(8);
			bytes.writeDoubleLE(value.value);
			parts.push(tag(number, 1), bytes);
		} else if (typeof value === 'string' || value instanceof Uint8Array) {
			const bytes = Buffer.from(value);
			parts.push(tag(number, 2), Buffer.from(varint(BigInt(bytes.length))), bytes);
		} else {
			parts.push(tag(number, 0), Buffer.from(varint(BigInt(value))));
		}
	}
	return Buffer.concat(parts);
}

export interface Message {
	number: (field: number) => number;
	text: (field: number) => string;
	bytes: (field: number) => Buffer | undefined;
	all: (field: number) => Buffer[];
	has: (field: number) => boolean;
}

export function decode(data: Buffer): Message {
	const fields = new Map<number, (bigint | Buffer)[]>();
	let at = 0;
	const read = () => {
		let value = 0n;
		for (let shift = 0n; ; shift += 7n) {
			const byte = data[at++];
			value |= BigInt(byte & 0x7f) << shift;
			if (byte < 0x80) return value;
		}
	};
	while (at < data.length) {
		const tag = Number(read());
		const type = tag & 7;
		let value: bigint | Buffer;
		if (type === 0) value = read();
		else if (type === 2) {
			const length = Number(read());
			value = data.subarray(at, (at += length));
		} else if (type === 1) value = data.subarray(at, (at += 8));
		else if (type === 5) value = data.subarray(at, (at += 4));
		else throw new Error(`unexpected wire type ${type}`);
		const number = tag >> 3;
		fields.set(number, [...(fields.get(number) ?? []), value]);
	}
	const last = (field: number) => fields.get(field)?.at(-1);
	return {
		number: (field) => Number(last(field) ?? 0),
		text: (field) => ((last(field) as Buffer | undefined) ?? Buffer.alloc(0)).toString('utf8'),
		bytes: (field) => last(field) as Buffer | undefined,
		all: (field) => (fields.get(field) ?? []) as Buffer[],
		has: (field) => fields.has(field)
	};
}
