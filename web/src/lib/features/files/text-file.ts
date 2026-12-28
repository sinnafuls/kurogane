// What an editor needs to give a file back exactly as it was, apart from what was typed.

/** Files over this are offered as a download instead. */
export const EDIT_LIMIT = 2 * 1024 * 1024;

export interface TextFile {
	text: string;
	bom: boolean;
	/** Put between lines on saving. Null keeps every `\r` as part of its line, for mixed endings. */
	eol: '\n' | '\r\n' | '\r' | null;
}

const BOM = '\ufeff';

/** Nothing when the bytes are not text: saving such a file through a string would damage it. */
export function decodeText(bytes: Uint8Array): TextFile | undefined {
	let text: string;
	try {
		text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
	} catch {
		return undefined;
	}
	if (text.includes('\0')) return undefined;
	const bom = text.startsWith(BOM);
	if (bom) text = text.slice(1);

	const crlf = text.split('\r\n').length - 1;
	const cr = text.split('\r').length - 1 - crlf;
	const lf = text.split('\n').length - 1 - crlf;
	let eol: TextFile['eol'] = null;
	if (!crlf && !cr) eol = '\n';
	else if (!cr && !lf) eol = '\r\n';
	else if (!crlf && !lf) eol = '\r';
	return { text, bom, eol };
}

export function encodeText(text: string, bom: boolean): Uint8Array {
	return new TextEncoder().encode(bom ? BOM + text : text);
}
