// SQL editor: CodeMirror 6 with the dialect of the tab's connection, schema-aware completion
// and colors taken from the theme's CSS variables.
import { basicSetup } from "codemirror";
import { EditorView, keymap, Decoration, type DecorationSet } from "@codemirror/view";
import { Compartment, EditorState, StateEffect, StateField, Prec } from "@codemirror/state";
import { sql, MySQL, MariaSQL, PostgreSQL, MSSQL, PLSQL, StandardSQL, type SQLDialect } from "@codemirror/lang-sql";
import { HighlightStyle, syntaxHighlighting, indentUnit } from "@codemirror/language";
import { indentWithTab } from "@codemirror/commands";
import { tags as t } from "@lezer/highlight";
import { html as htmlLang } from "@codemirror/lang-html";
import { css as cssLang } from "@codemirror/lang-css";
import type { Kind } from "./ipc";

const highlight = HighlightStyle.define([
  { tag: [t.keyword, t.operatorKeyword, t.modifier, t.controlKeyword], color: "var(--kw)", fontWeight: "600" },
  { tag: [t.string, t.special(t.string)], color: "var(--str)" },
  { tag: [t.number, t.bool, t.null], color: "var(--num)" },
  { tag: [t.lineComment, t.blockComment, t.comment], color: "var(--com)", fontStyle: "italic" },
  { tag: [t.function(t.variableName), t.standard(t.name)], color: "var(--fn)" },
  { tag: [t.typeName, t.standard(t.typeName)], color: "var(--type)" },
  { tag: [t.operator, t.punctuation, t.bracket], color: "var(--op)" },
  { tag: [t.special(t.name), t.quote], color: "var(--fn)" },
  { tag: [t.tagName, t.angleBracket], color: "var(--kw)" },
  { tag: [t.attributeName, t.propertyName], color: "var(--type)" },
  { tag: [t.attributeValue], color: "var(--str)" },
  { tag: [t.className, t.labelName], color: "var(--fn)" },
]);

const theme = EditorView.theme({
  "&": { height: "100%", backgroundColor: "var(--bg)", color: "var(--fg)", fontSize: "var(--editor-font-size, 14px)" },
  ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.55" },
  ".cm-content": { caretColor: "var(--accent)", padding: "8px 0" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)", borderLeftWidth: "2px" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection": { backgroundColor: "var(--sel) !important" },
  ".cm-gutters": { backgroundColor: "var(--bg)", color: "var(--dim)", border: "none", borderRight: "1px solid var(--border)" },
  ".cm-activeLineGutter": { backgroundColor: "var(--hover)", color: "var(--fg)" },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--hover) 45%, transparent)" },
  ".cm-matchingBracket": { backgroundColor: "var(--sel)", outline: "1px solid var(--accent)" },
  ".cm-searchMatch": { backgroundColor: "color-mix(in srgb, var(--warn) 35%, transparent)" },
  ".cm-tooltip": { backgroundColor: "var(--bg2)", border: "1px solid var(--border)", color: "var(--fg)" },
  ".cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--accent)", color: "var(--accent-fg)" },
  ".cm-panels": { backgroundColor: "var(--bg2)", color: "var(--fg)" },
  ".cm-panels input, .cm-panels button": { color: "var(--fg)" },
  ".cm-foldPlaceholder": { backgroundColor: "var(--hover)", border: "none", color: "var(--dim)" },
  ".cm-run-flash": { backgroundColor: "color-mix(in srgb, var(--accent) 22%, transparent)", transition: "background-color .6s" },
  ".cm-stmt-current": { backgroundColor: "color-mix(in srgb, var(--accent) 7%, transparent)" },
});

function dialectOf(kind: Kind | undefined): SQLDialect {
  switch (kind) {
    case "mysql":
      return MySQL;
    case "mariadb":
      return MariaSQL;
    case "postgresql":
      return PostgreSQL;
    case "mssql":
      return MSSQL;
    case "oracle":
    case "tibero":
      return PLSQL;
    default:
      return StandardSQL;
  }
}

// Flash decoration for the statement that just ran.
const flashEffect = StateEffect.define<{ from: number; to: number } | null>();
const flashField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(deco, tr) {
    deco = deco.map(tr.changes);
    for (const e of tr.effects) {
      if (e.is(flashEffect)) {
        deco = e.value && e.value.to > e.value.from ? Decoration.set([Decoration.mark({ class: "cm-run-flash" }).range(e.value.from, e.value.to)]) : Decoration.none;
      }
    }
    return deco;
  },
  provide: (f) => EditorView.decorations.from(f),
});

export type SchemaSpec = Record<string, string[]>;

export interface EditorHandle {
  view: EditorView;
  setKind(kind: Kind | undefined): void;
  setSchema(schema: SchemaSpec, defaultSchema?: string): void;
  getText(): string;
  setText(s: string): void;
  selection(): { from: number; to: number; text: string };
  cursor(): number;
  flash(from: number, to: number): void;
  replaceRange(from: number, to: number, text: string): void;
  insert(text: string): void;
  focus(): void;
  /** Locks the text (an AI run is using this tab). */
  setReadOnly(on: boolean): void;
}

export interface EditorKeys {
  runStatement: () => void;
  runScript: () => void;
  format: () => void;
  save: () => void;
  explain: (actual: boolean) => void;
}

export function createEditor(parent: HTMLElement, doc: string, kind: Kind | undefined, keys: EditorKeys, onChange: (text: string) => void): EditorHandle {
  const lang = new Compartment();
  const ro = new Compartment();
  let kindNow = kind;
  let schema: SchemaSpec = {};
  let defSchema: string | undefined;
  const langExt = () =>
    sql({
      dialect: dialectOf(kindNow),
      schema,
      defaultSchema: defSchema,
      upperCaseKeywords: true,
    });
  const runKeys = Prec.highest(
    keymap.of([
      { key: "Mod-Enter", run: () => (keys.runStatement(), true) },
      { key: "Mod-Shift-Enter", run: () => (keys.runScript(), true) },
      { key: "F5", run: () => (keys.runScript(), true) },
      { key: "Mod-Shift-f", run: () => (keys.format(), true) },
      { key: "Mod-s", run: () => (keys.save(), true), preventDefault: true },
      { key: "Mod-e", run: () => (keys.explain(false), true), preventDefault: true },
      { key: "Mod-Shift-e", run: () => (keys.explain(true), true), preventDefault: true },
    ]),
  );
  let flashTimer: number | undefined;
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        runKeys,
        basicSetup,
        keymap.of([indentWithTab]),
        indentUnit.of("  "),
        lang.of(langExt()),
        ro.of([]),
        syntaxHighlighting(highlight),
        theme,
        flashField,
        EditorView.updateListener.of((u) => {
          if (u.docChanged) onChange(u.state.doc.toString());
        }),
      ],
    }),
  });
  return {
    view,
    setKind(k) {
      kindNow = k;
      view.dispatch({ effects: lang.reconfigure(langExt()) });
    },
    setSchema(s, d) {
      schema = s;
      defSchema = d;
      view.dispatch({ effects: lang.reconfigure(langExt()) });
    },
    getText: () => view.state.doc.toString(),
    setText(s) {
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: s } });
    },
    selection() {
      const r = view.state.selection.main;
      return { from: r.from, to: r.to, text: view.state.sliceDoc(r.from, r.to) };
    },
    cursor: () => view.state.selection.main.head,
    flash(from, to) {
      view.dispatch({ effects: flashEffect.of({ from, to }) });
      clearTimeout(flashTimer);
      flashTimer = window.setTimeout(() => view.dispatch({ effects: flashEffect.of(null) }), 700);
    },
    replaceRange(from, to, text) {
      view.dispatch({ changes: { from, to, insert: text }, selection: { anchor: from + text.length } });
    },
    insert(text) {
      const r = view.state.selection.main;
      view.dispatch({ changes: { from: r.from, to: r.to, insert: text }, selection: { anchor: r.from + text.length } });
      view.focus();
    },
    focus: () => view.focus(),
    setReadOnly(on) {
      view.dispatch({ effects: ro.reconfigure(on ? [EditorState.readOnly.of(true), EditorView.editable.of(false)] : []) });
    },
  };
}

export interface CodeHandle {
  view: EditorView;
  getText(): string;
  setText(s: string): void;
  setKind(kind: Kind | undefined): void;
  insert(text: string): void;
  focus(): void;
}

/** A plain code editor (report template / CSS / dataset SQL) with the app's colors. */
export function codeEditor(
  parent: HTMLElement,
  doc: string,
  lang: "html" | "css" | "sql",
  opts: { kind?: Kind; onChange: (text: string) => void; run?: () => void; save?: () => void },
): CodeHandle {
  const langC = new Compartment();
  const langExt = (k: Kind | undefined) => (lang === "html" ? htmlLang({ autoCloseTags: true }) : lang === "css" ? cssLang() : sql({ dialect: dialectOf(k), upperCaseKeywords: true }));
  const keys = Prec.highest(
    keymap.of([
      ...(opts.run ? [{ key: "Mod-Enter", run: () => (opts.run!(), true) }] : []),
      ...(opts.save ? [{ key: "Mod-s", run: () => (opts.save!(), true), preventDefault: true }] : []),
    ]),
  );
  let applying = false;
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        keys,
        basicSetup,
        keymap.of([indentWithTab]),
        indentUnit.of("  "),
        langC.of(langExt(opts.kind)),
        syntaxHighlighting(highlight),
        theme,
        EditorView.lineWrapping,
        EditorView.updateListener.of((u) => {
          if (u.docChanged && !applying) opts.onChange(u.state.doc.toString());
        }),
      ],
    }),
  });
  return {
    view,
    getText: () => view.state.doc.toString(),
    setText(s) {
      if (s === view.state.doc.toString()) return;
      applying = true;
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: s } });
      applying = false;
    },
    setKind: (k) => view.dispatch({ effects: langC.reconfigure(langExt(k)) }),
    insert(text) {
      const r = view.state.selection.main;
      view.dispatch({ changes: { from: r.from, to: r.to, insert: text }, selection: { anchor: r.from + text.length } });
      view.focus();
    },
    focus: () => view.focus(),
  };
}
