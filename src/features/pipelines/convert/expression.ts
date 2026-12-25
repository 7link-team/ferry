/** One condition language between the platforms: every importer produces it, every exporter prints it. */
export type Expr =
  | { k: "lit"; v: string | number | boolean | null }
  | { k: "ref"; path: string }
  | { k: "call"; name: string; args: Expr[] }
  | { k: "not"; e: Expr }
  | { k: "bin"; op: "&&" | "||" | "==" | "!="; l: Expr; r: Expr }
  /** Recognised but without an equivalent. A condition containing it must stay closed. */
  | { k: "bad"; text: string };

export const lit = (v: string | number | boolean | null): Expr => ({ k: "lit", v });
export const ref = (path: string): Expr => ({ k: "ref", path });
export const call = (name: string, ...args: Expr[]): Expr => ({ k: "call", name, args });
export const bad = (text: string): Expr => ({ k: "bad", text });
export const eq = (l: Expr, r: Expr): Expr => ({ k: "bin", op: "==", l, r });
export const ne = (l: Expr, r: Expr): Expr => ({ k: "bin", op: "!=", l, r });
const isLit = (e: Expr, v: boolean) => e.k === "lit" && e.v === v;
export const isTrue = (e: Expr) => isLit(e, true);
export const isFalse = (e: Expr) => isLit(e, false);
export const and = (l: Expr, r: Expr): Expr => isTrue(l) ? r : isTrue(r) ? l : isFalse(l) || isFalse(r) ? lit(false) : { k: "bin", op: "&&", l, r };
export const or = (l: Expr, r: Expr): Expr => isFalse(l) ? r : isFalse(r) ? l : isTrue(l) || isTrue(r) ? lit(true) : { k: "bin", op: "||", l, r };
export const not = (e: Expr): Expr => isTrue(e) ? lit(false) : isFalse(e) ? lit(true) : e.k === "not" ? e.e
  : e.k === "bin" && e.op === "==" ? { ...e, op: "!=" } : e.k === "bin" && e.op === "!=" ? { ...e, op: "==" } : { k: "not", e };

/** Negation moved down to the comparisons, for languages without a general `!`. */
export function pushNot(e: Expr, off = false): Expr {
  if (e.k === "not") return pushNot(e.e, !off);
  if (e.k === "bin" && (e.op === "&&" || e.op === "||")) return { k: "bin", op: off ? e.op === "&&" ? "||" : "&&" : e.op, l: pushNot(e.l, off), r: pushNot(e.r, off) };
  return off ? not(e) : e;
}
export function walk(e: Expr, visit: (e: Expr) => void): void {
  visit(e);
  if (e.k === "call") e.args.forEach(arg => walk(arg, visit));
  else if (e.k === "not") walk(e.e, visit);
  else if (e.k === "bin") { walk(e.l, visit); walk(e.r, visit); }
}
export const badText = (e: Expr): string | undefined => { let text: string | undefined; walk(e, node => { if (node.k === "bad") text ??= node.text; }); return text; };
const STATUS = ["always", "failure", "success", "cancelled"];
/** The status function a condition asks for. `!failure()` only lets a job run after a skipped one. */
export function statusCall(e: Expr): string | undefined {
  if (e.k === "call") return STATUS.includes(e.name) ? e.name : undefined;
  return e.k === "bin" ? statusCall(e.l) ?? statusCall(e.r) : undefined;
}
/** Remove status functions, which the target expresses outside the condition. */
export function withoutStatus(e: Expr): Expr {
  if (statusCall(e.k === "not" ? e.e : e) && (e.k === "call" || e.k === "not")) return lit(true);
  if (e.k === "not") return not(withoutStatus(e.e));
  if (e.k === "bin") return e.op === "&&" ? and(withoutStatus(e.l), withoutStatus(e.r)) : e.op === "||" ? or(withoutStatus(e.l), withoutStatus(e.r)) : e;
  return e;
}

const quote = (value: string) => `'${value.replaceAll("'", "''")}'`;
const property = (path: string) => path.split(".").map((part, index) => index === 0 ? part : /^[A-Za-z_][\w-]*$/.test(part) ? `.${part}` : `[${quote(part)}]`).join("");
export function printActions(e: Expr, nested = false): string {
  switch (e.k) {
    case "lit": return typeof e.v === "string" ? quote(e.v) : String(e.v);
    case "ref": return property(e.path);
    case "call": return `${e.name}(${e.args.map(arg => printActions(arg)).join(", ")})`;
    case "not": return `!${e.e.k === "bin" ? `(${printActions(e.e)})` : printActions(e.e)}`;
    case "bad": return "false";
    case "bin": {
      const side = (part: Expr) => printActions(part, part.k === "bin" && part.op !== e.op);
      const text = `${side(e.l)} ${e.op} ${side(e.r)}`;
      return nested ? `(${text})` : text;
    }
  }
}

type Token = { t: "str" | "num" | "name" | "op"; v: string };
export function tokenize(text: string): Token[] | undefined {
  const tokens: Token[] = [];
  for (let at = 0; at < text.length;) {
    const ch = text[at]!;
    if (/\s/.test(ch)) { at++; continue; }
    if (ch === "'") {
      let value = ""; at++;
      for (;;) {
        if (at >= text.length) return;
        if (text[at] === "'") { if (text[at + 1] === "'") { value += "'"; at += 2; continue; } at++; break; }
        value += text[at++];
      }
      tokens.push({ t: "str", v: value }); continue;
    }
    const two = text.slice(at, at + 2);
    if (["&&", "||", "==", "!=", ">=", "<="].includes(two)) { tokens.push({ t: "op", v: two }); at += 2; continue; }
    if ("()[],!.<>*".includes(ch)) { tokens.push({ t: "op", v: ch }); at++; continue; }
    let end = at;
    while (end < text.length && /[\w-]/.test(text[end]!)) end++;
    if (end === at) return;
    const word = text.slice(at, end);
    tokens.push({ t: /^-?\d/.test(word) ? "num" : "name", v: word }); at = end;
  }
  return tokens;
}
/** GitHub Actions expression text, without the `${{ }}`. Anything outside the grammar below is `bad`. */
export function parseActionsExpr(source: string): Expr {
  const tokens = tokenize(source);
  if (!tokens?.length) return bad(source.trim());
  let at = 0, depth = 0;
  const op = (value: string) => tokens[at]?.t === "op" && tokens[at]!.v === value;
  const fail = (): never => { throw new Error("expression"); };
  const expect = (value: string) => { if (!op(value)) fail(); at++; };
  const primary = (): Expr => {
    if (++depth > 400) fail();
    const token = tokens[at++];
    if (!token) return fail();
    if (token.t === "str") return lit(token.v);
    if (token.t === "num") return lit(Number(token.v));
    if (token.t === "op") {
      if (token.v === "!") return { k: "not", e: primary() };
      if (token.v === "(") { const inner = either(); expect(")"); return inner; }
      return fail();
    }
    if (["true", "false"].includes(token.v)) return lit(token.v === "true");
    if (token.v === "null") return lit(null);
    if (op("(")) {
      at++; const args: Expr[] = [];
      while (!op(")")) { args.push(either()); if (op(",")) at++; else if (!op(")")) fail(); }
      at++;
      return { k: "call", name: token.v, args };
    }
    let path = token.v;
    for (;;) {
      if (op(".")) { at++; const next = tokens[at++]; if (!next || (next.t === "op" && next.v !== "*")) return fail(); path += `.${next.v}`; }
      else if (op("[")) { at++; const next = tokens[at++]; if (next?.t !== "str" || next.v.includes(".")) return fail(); path += `.${next.v}`; expect("]"); }
      else return ref(path);
    }
  };
  const compare = (): Expr => { const l = primary(); if (op("==") || op("!=")) { const kind = tokens[at++]!.v as "==" | "!="; return { k: "bin", op: kind, l, r: primary() }; } return l; };
  const both = (): Expr => { let l = compare(); while (op("&&")) { at++; l = { k: "bin", op: "&&", l, r: compare() }; } return l; };
  function either(): Expr { let l = both(); while (op("||")) { at++; l = { k: "bin", op: "||", l, r: both() }; } return l; }
  try { const result = either(); return at === tokens.length ? result : bad(source.trim()); } catch { return bad(source.trim()); }
}
/** The value of an `if:` key, with or without `${{ }}`. */
export function parseCondition(value: unknown): Expr {
  if (typeof value === "boolean") return lit(value);
  const text = String(value ?? "").trim();
  const wrapped = /^\$\{\{([\s\S]*)\}\}$/.exec(text);
  return wrapped && !wrapped[1]!.includes("${{") ? parseActionsExpr(wrapped[1]!) : text.includes("${{") ? bad(text) : parseActionsExpr(text);
}

/** A pattern that only anchors or prefixes plain text; everything else has no Actions equivalent. */
export function regexExpr(subject: Expr, pattern: string): Expr {
  let body = pattern, start = false, end = false;
  if (body.startsWith("^")) { start = true; body = body.slice(1); }
  if (body.endsWith("$") && !body.endsWith("\\$")) { end = true; body = body.slice(0, -1); }
  if (body.endsWith(".*") && !body.endsWith("\\.*")) { end = false; body = body.slice(0, -2); }
  if (body.startsWith(".*")) { start = false; body = body.slice(2); }
  let plain = "";
  for (let at = 0; at < body.length; at++) {
    const ch = body[at]!;
    if (ch === "\\") { const next = body[++at]; if (!next || /[A-Za-z0-9]/.test(next)) return bad(`/${pattern}/`); plain += next; }
    else if ("^$.|?*+()[]{}".includes(ch)) return bad(`/${pattern}/`);
    else plain += ch;
  }
  if (!plain) return start && end ? eq(subject, lit("")) : lit(true);
  return start && end ? eq(subject, lit(plain)) : call(start ? "startsWith" : end ? "endsWith" : "contains", subject, lit(plain));
}
export function globExpr(subject: Expr, pattern: string): Expr {
  const parts = pattern.replace(/\*{2,}/g, "*").split("*");
  if (/[?[\]{}!]/.test(pattern) || parts.length > 2) return bad(pattern);
  if (parts.length === 1) return eq(subject, lit(pattern));
  const [head, tail] = parts as [string, string];
  return and(head ? call("startsWith", subject, lit(head)) : lit(true), tail ? call("endsWith", subject, lit(tail)) : lit(true));
}
export const regexEscape = (text: string) => text.replace(/[\\/^$.|?*+()[\]{}]/g, "\\$&");
