/**
 * A tolerant reader for the Groovy that Jenkinsfiles are written in. It knows
 * calls, blocks, literals and assignments; any other code is kept as text for
 * the importer to report. Nothing is evaluated.
 */
export type Part = string | { code: string };
export type Value =
  | { k: "str"; parts: Part[] } | { k: "num"; v: number } | { k: "bool"; v: boolean } | { k: "null" }
  | { k: "list"; items: Value[] } | { k: "map"; entries: [string, Value][] }
  | { k: "path"; name: string } | { k: "call"; name: string; args: Value[]; named: Map<string, Value> }
  | { k: "closure"; body: Statement[] } | { k: "raw"; text: string };
export interface Statement {
  k: "call" | "assign" | "if" | "raw"; name: string; args: Value[]; named: Map<string, Value>; line: number; text: string;
  body?: Statement[]; value?: Value;
  /** For `if`: the condition as written, and the else branch. */
  condition?: string; other?: Statement[];
}
export interface Token { t: "id" | "num" | "str" | "op" | "nl" | "eof"; v: string; parts?: Part[]; at: number; end: number; line: number }
export class GroovyError extends Error { constructor(readonly detail: string, readonly line: number) { super(detail); } }

const operators = ["==~", "<=>", "...", "=~", "==", "!=", "&&", "||", "<=", ">=", "->", "?.", "?:", "::", "++", "--", "+=", "-=", "**", ".."];

export function lex(source: string): Token[] {
  const tokens: Token[] = [], open: string[] = [];
  let at = 0, line = 1;
  const push = (t: Token["t"], v: string, start: number, from: number, parts?: Part[]) => tokens.push({ t, v, at: start, end: at, line: from, ...(parts ? { parts } : {}) });
  const newlines = (from: number, to: number) => { for (let i = from; i < to; i++) if (source[i] === "\n") line++; };
  function text(delimiter: string, interpolate: boolean, escapes: "full" | "slash"): Part[] {
    const parts: Part[] = []; let plain = ""; const from = line;
    for (;;) {
      if (at >= source.length) throw new GroovyError("unterminated string", from);
      if (source.startsWith(delimiter, at)) { at += delimiter.length; break; }
      const ch = source[at]!;
      if (ch === "\n") { if (delimiter === "'" || delimiter === '"') throw new GroovyError("unterminated string", from); line++; }
      if (ch === "\\") {
        const next = source[at + 1];
        if (next === undefined) throw new GroovyError("unterminated string", from);
        if (escapes === "slash") { plain += next === "/" ? "/" : `\\${next}`; at += 2; continue; }
        if (next === "\n") { line++; at += 2; continue; }
        if (next === "\r" && source[at + 2] === "\n") { line++; at += 3; continue; }
        if (next === "u" && /^[0-9a-fA-F]{4}$/.test(source.slice(at + 2, at + 6))) { plain += String.fromCharCode(parseInt(source.slice(at + 2, at + 6), 16)); at += 6; continue; }
        plain += { n: "\n", t: "\t", r: "\r", b: "\b", f: "\f" }[next] ?? next; at += 2; continue;
      }
      if (interpolate && ch === "$") {
        let code: string | undefined;
        if (source[at + 1] === "{") {
          let depth = 1, end = at + 2;
          while (end < source.length && depth) { if (source[end] === "{") depth++; else if (source[end] === "}") depth--; end++; }
          if (depth) throw new GroovyError("unterminated ${ }", line);
          code = source.slice(at + 2, end - 1).trim(); newlines(at, end); at = end;
        } else {
          let end = at + 1;
          if (/[A-Za-z_]/.test(source[end] ?? "")) {
            while (/\w/.test(source[end] ?? "") || (source[end] === "." && /[A-Za-z_]/.test(source[end + 1] ?? ""))) end++;
            code = source.slice(at + 1, end); at = end;
          }
        }
        if (code !== undefined) { if (plain) parts.push(plain); plain = ""; parts.push({ code }); continue; }
      }
      plain += ch; at++;
    }
    if (plain || !parts.length) parts.push(plain);
    return parts;
  }
  if (source.startsWith("#!")) while (at < source.length && source[at] !== "\n") at++;
  while (at < source.length) {
    const start = at, from = line, ch = source[at]!;
    if (ch === "\n") { at++; line++; const top = open.at(-1); if (!top || top === "{") push("nl", "\n", start, from); continue; }
    if (/\s/.test(ch)) { at++; continue; }
    if (ch === "\\" && /^\\\r?\n/.test(source.slice(at, at + 3))) { at = source.indexOf("\n", at) + 1; line++; continue; }
    if (source.startsWith("//", at)) { while (at < source.length && source[at] !== "\n") at++; continue; }
    if (source.startsWith("/*", at)) { const end = source.indexOf("*/", at + 2); if (end < 0) throw new GroovyError("unterminated comment", line); newlines(at, end); at = end + 2; continue; }
    const quote = ["'''", '"""', "'", '"'].find(mark => source.startsWith(mark, at));
    if (quote) { at += quote.length; const parts = text(quote, quote[0] === '"', "full"); push("str", "", start, from, parts); continue; }
    if (ch === "/") {
      const last = tokens.at(-1);
      // After a value `/` divides; anywhere else it opens a slashy string.
      const divides = last && (last.t === "num" || last.t === "str" || (last.t === "op" && [")", "]", "}"].includes(last.v)) || (last.t === "id" && /\s/.test(source[at + 1] ?? " ")));
      if (!divides) { at++; const parts = text("/", true, "slash"); push("str", "", start, from, parts); continue; }
    }
    if (/[A-Za-z_$]/.test(ch)) { while (/[\w$]/.test(source[at] ?? "")) at++; push("id", source.slice(start, at), start, from); continue; }
    if (/\d/.test(ch)) { while (/[\w]/.test(source[at] ?? "") || (source[at] === "." && /\d/.test(source[at + 1] ?? ""))) at++; push("num", source.slice(start, at), start, from); continue; }
    const operator = operators.find(item => source.startsWith(item, at)) ?? ch;
    at += operator.length;
    if ("([{".includes(operator)) open.push(operator);
    else if (")]}".includes(operator)) { const top = open.pop(); if (!top || "([{".indexOf(top) !== ")]}".indexOf(operator)) throw new GroovyError(`unexpected ${operator}`, line); }
    push("op", operator, start, from);
  }
  if (open.length) throw new GroovyError(`missing ${")]}"["([{".indexOf(open.at(-1)!)]}`, line);
  push("eof", "", at, line);
  return tokens;
}

export function parseGroovy(source: string): Statement[] {
  const tokens = lex(source);
  let at = 0, depth = 0;
  const peek = (offset = 0) => tokens[Math.min(at + offset, tokens.length - 1)]!;
  const op = (v: string, offset = 0) => peek(offset).t === "op" && peek(offset).v === v;
  const skipLines = () => { while (peek().t === "nl" || op(";")) at++; };
  const ended = () => ["nl", "eof"].includes(peek().t) || op(";") || op("}");
  /** Skip to a token at this nesting level for which `stop` holds. */
  const skipBalanced = (stop: () => boolean) => {
    let level = 0;
    while (peek().t !== "eof") {
      if (level === 0 && stop()) return;
      const token = tokens[at++]!;
      if (token.t === "op") { if ("([{".includes(token.v)) level++; else if (")]}".includes(token.v)) level--; }
    }
  };
  const slice = (from: number) => source.slice(tokens[from]!.at, at > from ? tokens[at - 1]!.end : tokens[from]!.end);

  function block(): Statement[] {
    if (++depth > 200) throw new GroovyError("nesting is too deep", peek().line);
    at++;
    const body = statements();
    if (!op("}")) throw new GroovyError("missing }", peek().line);
    at++; depth--;
    return body;
  }
  function statements(): Statement[] {
    const result: Statement[] = [];
    for (;;) { skipLines(); if (peek().t === "eof" || op("}")) return result; result.push(statement()); }
  }
  function args(close: string | undefined, target: Value[], named: Map<string, Value>) {
    for (;;) {
      while (peek().t === "nl") at++;
      if (close && op(close)) { at++; return; }
      const labelled = (peek().t === "id" || (peek().t === "str" && peek().parts!.every(part => typeof part === "string"))) && op(":", 1);
      if (labelled) { const token = tokens[at]!; at += 2; while (peek().t === "nl") at++; named.set(token.t === "id" ? token.v : token.parts!.join(""), value()); }
      else target.push(value());
      if (op(",")) { at++; continue; }
      if (close) { if (!op(close)) throw new GroovyError(`expected ${close}`, peek().line); at++; }
      return;
    }
  }
  function path(): string { let name = tokens[at++]!.v; while (op(".") && peek(1).t === "id") { name += `.${peek(1).v}`; at += 2; } return name; }
  function value(): Value {
    if (++depth > 200) throw new GroovyError("nesting is too deep", peek().line);
    const from = at, token = peek();
    let result: Value | undefined;
    if (token.t === "str") { at++; result = { k: "str", parts: token.parts! }; }
    else if (token.t === "num") { at++; result = { k: "num", v: Number.parseFloat(token.v) }; }
    else if (op("[")) {
      at++;
      if (op(":") && op("]", 1)) { at += 2; result = { k: "map", entries: [] }; }
      else { const items: Value[] = [], named = new Map<string, Value>(); args("]", items, named); result = named.size ? { k: "map", entries: [...named] } : { k: "list", items }; }
    } else if (op("{")) result = { k: "closure", body: block() };
    else if (token.t === "id") {
      const name = path();
      if (name === "true" || name === "false") result = { k: "bool", v: name === "true" };
      else if (name === "null") result = { k: "null" };
      else if (op("(")) { at++; const list: Value[] = [], named = new Map<string, Value>(); args(")", list, named); result = { k: "call", name, args: list, named }; }
      else if (name !== "new") result = { k: "path", name };
    }
    const boundary = () => ended() || op(",") || op(")") || op("]") || op("{");
    if (!result || !boundary()) {
      const before = at; at = from;
      skipBalanced(() => ended() || op(",") || op(")") || op("]"));
      if (at < before || at === from) throw new GroovyError(`unexpected ${peek().v}`, peek().line);
      result = { k: "raw", text: slice(from) };
    }
    depth--;
    return result;
  }
  function statement(): Statement {
    const from = at, line = peek().line;
    const make = (k: Statement["k"], name: string, rest: Partial<Statement> = {}): Statement => ({ k, name, args: [], named: new Map(), line, text: slice(from), ...rest });
    const saved = depth;
    try {
      const word = peek().t === "id" ? peek().v : "";
      if (word === "if" && op("(", 1)) {
        at++; const open = at++;
        skipBalanced(() => op(")"));
        const condition = source.slice(tokens[open]!.end, peek().at); at++;
        const branch = () => { while (peek().t === "nl") at++; return op("{") ? block() : [statement()]; };
        const body = branch();
        let next = at; while (tokens[next]?.t === "nl") next++;
        let other: Statement[] | undefined;
        if (tokens[next]?.t === "id" && tokens[next]!.v === "else") { at = next + 1; other = branch(); }
        if (ended()) return make("if", "if", { condition, body, ...(other ? { other } : {}) });
      } else if (word && !["for", "while", "try", "switch", "import", "return", "throw", "new", "class"].includes(word)) {
        if (["def", "final", "String", "boolean", "int"].includes(word) && peek(1).t === "id" && op("=", 2)) at++;
        const name = path();
        if (op("=")) { at++; const item = value(); if (ended()) return make("assign", name, { value: item }); }
        else {
          const list: Value[] = [], named = new Map<string, Value>();
          let body: Statement[] | undefined;
          if (op("(")) { at++; args(")", list, named); }
          else if (!ended() && !op("{") && (["str", "num", "id"].includes(peek().t) || op("["))) args(undefined, list, named);
          if (op("{")) body = block();
          // Two blocks on one line are not valid Groovy, but it is clear what they mean.
          if (ended() || (body && peek().t === "id" && peek(1).t !== "op" || body && op("{", 1))) return make("call", name, { args: list, named, ...(body ? { body } : {}) });
        }
      }
    } catch (cause) { if (!(cause instanceof GroovyError)) throw cause; depth = saved; }
    // Other code: take the whole statement, with the else/catch branches that belong to it.
    at = from;
    for (;;) {
      skipBalanced(ended);
      let next = at;
      while (tokens[next]?.t === "nl") next++;
      if (["else", "catch", "finally"].includes(tokens[next]?.v ?? "") && tokens[next]!.t === "id") { at = next; continue; }
      break;
    }
    if (at === from) at++;
    return make("raw", tokens[from]!.v);
  }
  const result = statements();
  if (peek().t !== "eof") throw new GroovyError(`unexpected ${peek().v}`, peek().line);
  return result;
}
