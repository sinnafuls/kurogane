// CodeMirror, loaded only when a file is opened. Every colour comes from the design tokens.
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
import { json } from '@codemirror/lang-json';
import { xml } from '@codemirror/lang-xml';
import { yaml } from '@codemirror/lang-yaml';
import {
	bracketMatching,
	HighlightStyle,
	indentOnInput,
	StreamLanguage,
	syntaxHighlighting,
	type StreamParser
} from '@codemirror/language';
import { properties } from '@codemirror/legacy-modes/mode/properties';
import { shell } from '@codemirror/legacy-modes/mode/shell';
import { toml } from '@codemirror/legacy-modes/mode/toml';
import {
	highlightSelectionMatches,
	openSearchPanel,
	search,
	searchKeymap
} from '@codemirror/search';
import {
	Compartment,
	EditorState,
	StateEffect,
	StateField,
	type Extension
} from '@codemirror/state';
import {
	Decoration,
	drawSelection,
	EditorView,
	highlightActiveLine,
	highlightActiveLineGutter,
	highlightSpecialChars,
	keymap,
	lineNumbers
} from '@codemirror/view';
import { tags } from '@lezer/highlight';
import type { TextFile } from './text-file.js';

// As the mode does it, with the separator named so that it can be dimmed.
const keyValue: StreamParser<unknown> = {
	...(properties as StreamParser<unknown>),
	token(stream, state) {
		const style = properties.token(stream, state as never);
		return style === null && /^[=:]$/.test(stream.current()) ? 'operator' : style;
	}
};

function language(name: string): Extension {
	const extension = name.slice(name.lastIndexOf('.') + 1).toLowerCase();
	if (extension === 'json' || extension === 'mcmeta') return json();
	if (extension === 'yml' || extension === 'yaml') return yaml();
	if (extension === 'xml') return xml();
	if (extension === 'toml') return StreamLanguage.define(toml);
	if (['properties', 'ini', 'cfg', 'conf'].includes(extension)) {
		return StreamLanguage.define(keyValue);
	}
	if (['sh', 'bash', 'env'].includes(extension)) return StreamLanguage.define(shell);
	return [];
}

const colours = HighlightStyle.define([
	{ tag: [tags.comment, tags.meta], color: 'var(--text-tertiary)' },
	{ tag: [tags.operator, tags.punctuation, tags.bracket], color: 'var(--text-tertiary)' },
	{
		tag: [
			tags.string,
			tags.number,
			tags.bool,
			tags.null,
			tags.atom,
			tags.quote,
			tags.attributeValue
		],
		color: 'var(--accent)'
	},
	{
		tag: [tags.propertyName, tags.definition(tags.variableName), tags.tagName, tags.attributeName],
		color: 'var(--text)'
	},
	{ tag: [tags.keyword, tags.heading], color: 'var(--text)', fontWeight: '600' }
]);

// The search panel's own words are lower case.
const phrases = {
	next: 'Next',
	previous: 'Previous',
	all: 'All',
	'match case': 'Match case',
	regexp: 'Regexp',
	'by word': 'By word',
	replace: 'Replace',
	'replace all': 'Replace all',
	close: 'Close',
	go: 'Go'
};

const theme = EditorView.theme({
	'&': { height: '100%', backgroundColor: 'var(--well)', color: 'var(--text)', fontSize: '13px' },
	// The focus ring is drawn over the editor, because the gutter would hide an outline.
	'&.cm-focused': { outline: 'none' },
	'&.cm-focused::after': {
		content: '""',
		position: 'absolute',
		inset: '0',
		border: '2px solid var(--accent)',
		pointerEvents: 'none',
		zIndex: '400'
	},
	'.cm-content:focus-visible': { outline: 'none' },
	'.cm-scroller': { fontFamily: 'var(--font-mono)', lineHeight: '24px' },
	'.cm-content': { padding: '12px 0', caretColor: 'var(--text)' },
	'.cm-line': { padding: '0 16px 0 6px' },
	'.cm-gutters': {
		backgroundColor: 'var(--well)',
		color: 'var(--text-tertiary)',
		border: 'none'
	},
	'.cm-lineNumbers .cm-gutterElement': { padding: '0 16px 0 16px', minWidth: '52px' },
	'.cm-activeLine': { backgroundColor: 'color-mix(in srgb, var(--raised) 80%, transparent)' },
	'.cm-activeLineGutter': { backgroundColor: 'var(--raised)', color: 'var(--text)' },
	'.cm-cursor': { borderLeftColor: 'var(--text)' },
	'&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground':
		{ backgroundColor: 'color-mix(in srgb, var(--accent) 28%, transparent)' },
	'.cm-selectionMatch, .cm-searchMatch': {
		backgroundColor: 'color-mix(in srgb, var(--accent) 18%, transparent)'
	},
	'.cm-searchMatch-selected': { outline: '1px solid var(--accent)' },
	'.cm-specialChar': { color: 'var(--warning)' },
	'.cm-problemLine': {
		backgroundColor: 'color-mix(in srgb, var(--danger) 14%, transparent)',
		boxShadow: 'inset 2px 0 0 var(--danger)'
	},
	'.cm-panels': {
		backgroundColor: 'var(--surface)',
		color: 'var(--text)',
		borderColor: 'var(--border)'
	},
	'.cm-panel.cm-search': { padding: '8px 40px 8px 8px', fontFamily: 'var(--font-sans)' },
	'.cm-panel.cm-search label': { fontSize: '12px', color: 'var(--text-secondary)' },
	'.cm-textfield, .cm-button': {
		backgroundColor: 'var(--well)',
		backgroundImage: 'none',
		color: 'var(--text)',
		border: '1px solid var(--border)',
		borderRadius: 'var(--radius-control)',
		fontSize: '12px'
	},
	'.cm-panel.cm-search [name="close"]': {
		color: 'var(--text)',
		right: '8px',
		top: '8px',
		width: '28px',
		height: '28px'
	},
	'@media (pointer: coarse)': {
		'.cm-textfield, .cm-button, .cm-panel.cm-search label': {
			minHeight: '44px',
			minWidth: '44px',
			justifyContent: 'center',
			display: 'inline-flex',
			alignItems: 'center'
		},
		'.cm-panel.cm-search [name="close"]': { minWidth: '44px', minHeight: '44px' }
	}
});

// The line a problem is on. It is no longer known once the text changes.
const setProblemLine = StateEffect.define<number | null>();
const problemLine = StateField.define({
	create: () => Decoration.none,
	update(marks, transaction) {
		let next = transaction.docChanged ? Decoration.none : marks;
		for (const effect of transaction.effects) {
			if (!effect.is(setProblemLine)) continue;
			const lines = transaction.state.doc.lines;
			if (effect.value === null || effect.value < 1 || effect.value > lines) {
				next = Decoration.none;
			} else {
				const mark = Decoration.line({ class: 'cm-problemLine' });
				next = Decoration.set([mark.range(transaction.state.doc.line(effect.value).from)]);
			}
		}
		return next;
	},
	provide: (field) => EditorView.decorations.from(field)
});

export interface CodeEditor {
	/** The whole text with the file's own line endings. */
	text: () => string;
	/** Replaces the whole text. It counts as a change. */
	setText: (text: string) => void;
	/** Replaces one part of the text. */
	change: (spec: { from: number; to: number; insert: string }) => void;
	/** Selects a part of the text, scrolls to it and takes focus. */
	reveal: (from: number, to: number) => void;
	/** Marks the line a problem is on, counted from 1. Null removes the mark. */
	markLine: (line: number | null) => void;
	/** Where a line starts and ends in the text, or nothing when there is no such line. */
	lineRange: (line: number) => { from: number; to: number } | undefined;
	setReadOnly: (readOnly: boolean) => void;
	/** Opens the search within the text and puts focus in its field. */
	find: () => void;
	/** For a file that now has another name: highlights and labels it as such. */
	rename: (name: string, label: string) => void;
	destroy: () => void;
}

interface Options {
	parent: HTMLElement;
	name: string;
	file: TextFile;
	readOnly: boolean;
	label: string;
	onChange: () => void;
	onCursor: (line: number, column: number) => void;
	onSave: () => void;
}

export function createEditor(options: Options): CodeEditor {
	const { file } = options;
	const editable = new Compartment();
	const highlighting = new Compartment();
	const labelled = new Compartment();
	const labelledAs = (label: string) => EditorView.contentAttributes.of({ 'aria-label': label });
	const access = (readOnly: boolean) => [
		EditorState.readOnly.of(readOnly),
		EditorView.contentAttributes.of({ 'aria-readonly': String(readOnly), tabindex: '0' })
	];

	const view = new EditorView({
		parent: options.parent,
		state: EditorState.create({
			doc: file.text,
			extensions: [
				file.eol === null ? EditorState.lineSeparator.of('\n') : [],
				lineNumbers(),
				highlightActiveLine(),
				highlightActiveLineGutter(),
				highlightSpecialChars({ addSpecialChars: /[\u200c\u200d\u202a-\u202c\u2060\u2068]/g }),
				history(),
				drawSelection(),
				indentOnInput(),
				bracketMatching(),
				search({ top: true }),
				EditorState.phrases.of(phrases),
				highlightSelectionMatches(),
				// Tab is left unbound, so it moves to the next control like everywhere else.
				keymap.of([
					{
						key: 'Mod-s',
						preventDefault: true,
						run: () => {
							options.onSave();
							return true;
						}
					},
					...searchKeymap,
					...historyKeymap,
					...defaultKeymap
				]),
				highlighting.of(language(options.name)),
				syntaxHighlighting(colours),
				problemLine,
				theme,
				// Which of the editor's own defaults apply; the colours above follow the theme by themselves.
				EditorView.darkTheme.of(document.documentElement.dataset.theme !== 'light'),
				labelled.of(labelledAs(options.label)),
				editable.of(access(options.readOnly)),
				EditorView.updateListener.of((update) => {
					if (update.docChanged) options.onChange();
					if (update.docChanged || update.selectionSet) report();
				})
			]
		})
	});

	function report() {
		const head = view.state.selection.main.head;
		const line = view.state.doc.lineAt(head);
		options.onCursor(line.number, head - line.from + 1);
	}
	report();

	return {
		text: () => view.state.doc.sliceString(0, undefined, file.eol ?? '\n'),
		setText: (text) =>
			view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } }),
		change: (spec) => view.dispatch({ changes: spec }),
		reveal(from, to) {
			const end = view.state.doc.length;
			const anchor = Math.min(from, end);
			view.dispatch({
				selection: { anchor, head: Math.min(to, end) },
				effects: EditorView.scrollIntoView(anchor, { y: 'center' })
			});
			view.focus();
		},
		markLine: (line) => view.dispatch({ effects: setProblemLine.of(line) }),
		lineRange(line) {
			if (line < 1 || line > view.state.doc.lines) return undefined;
			const found = view.state.doc.line(line);
			return { from: found.from, to: found.to };
		},
		setReadOnly: (readOnly) => view.dispatch({ effects: editable.reconfigure(access(readOnly)) }),
		find: () => void openSearchPanel(view),
		rename: (name, label) =>
			view.dispatch({
				effects: [highlighting.reconfigure(language(name)), labelled.reconfigure(labelledAs(label))]
			}),
		destroy: () => view.destroy()
	};
}
