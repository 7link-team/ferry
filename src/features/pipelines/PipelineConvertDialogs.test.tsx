import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import messages from "../../shared/i18n/locales/pipeline-convert.json";
import noteTypes from "./convert/types.ts?raw";
import { parseActions } from "./actions-workflow";
import { PipelineExportDialog, PipelineImportDialog } from "./PipelineConvertDialogs";

vi.mock("../../shared/editor/CodeEditor", () => ({ CodeEditor: ({ value }: { value: string }) => <pre data-testid="preview">{value}</pre> }));
const jenkins = "pipeline {\n agent any\n stages { stage('Build') { steps { sh 'make'\n customStep 'x' } } }\n}";
let root: Root, host: HTMLElement;
beforeEach(async () => { vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true); await i18n.changeLanguage("en-US"); host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
const show = (node: ReactNode) => act(async () => root.render(node));
const button = (name: string) => [...document.querySelectorAll("button")].filter(item => item.textContent === name).at(-1)!;
const click = (item: HTMLElement) => act(async () => item.click());
const body = () => document.body.textContent!;
const preview = () => document.querySelector("[data-testid=preview]")?.textContent;
async function change(selector: string, value: string) {
  const item = document.querySelector<HTMLTextAreaElement | HTMLSelectElement>(selector)!;
  await act(async () => { Object.getOwnPropertyDescriptor(Object.getPrototypeOf(item), "value")!.set!.call(item, value); item.dispatchEvent(new Event(selector === "select" ? "change" : "input", { bubbles: true })); });
}
async function choose(file: File) {
  const input = document.querySelector<HTMLInputElement>("input[type=file]")!;
  Object.defineProperty(input, "files", { value: [file], configurable: true });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); await new Promise(resolve => setTimeout(resolve, 20)); });
}

describe("pipeline import dialog", () => {
  it("previews the conversion and applies it only after the confirmation", async () => {
    const onApply = vi.fn(), onClose = vi.fn();
    await show(<PipelineImportDialog onApply={onApply} onClose={onClose} />);
    expect(button("Replace pipeline content").disabled).toBe(true);
    await change("textarea", jenkins);
    expect(body()).toContain("Detected: Jenkins Pipeline (Jenkinsfile)");
    expect(preview()).toContain("run: make");
    expect(document.querySelector("li")!.textContent).toMatch(/Needs work.*customStep.*Line 4/);
    await click(button("Replace pipeline content"));
    expect(onApply).not.toHaveBeenCalled();
    expect(body()).toContain("1 item(s) still need manual work");
    await click([...document.querySelectorAll<HTMLButtonElement>("[role=dialog]:last-of-type button")].at(-1)!);
    expect(onApply).toHaveBeenCalledOnce();
    expect(parseActions(onApply.mock.calls[0]![0] as string).jobs[0]!.name).toBe("Build");
    expect(onClose).toHaveBeenCalled();
  });
  it("keeps embedded review and confirmation in the owning surface", async () => {
    const onApply = vi.fn(), onClose = vi.fn();
    await show(<div role="dialog" aria-label="Create"><PipelineImportDialog presentation="embedded" forCreation onApply={onApply} onClose={onClose} /></div>);
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    await change("textarea", jenkins);
    await click(button("Use this pipeline"));
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    expect(body()).toContain("New pipeline draft");
    expect(onApply).not.toHaveBeenCalled();
    await click(button("Back"));
    expect(preview()).toContain("run: make");
    expect(onClose).not.toHaveBeenCalled();
    await click(button("Use this pipeline"));
    await click(button("Confirm"));
    expect(onApply).toHaveBeenCalledOnce();
  });
  it("guides through the items and applies the decisions", async () => {
    const onApply = vi.fn();
    await show(<PipelineImportDialog onApply={onApply} onClose={vi.fn()} />);
    await change("textarea", jenkins);
    const pick = async (value: string) => { const item = document.querySelector<HTMLSelectElement>("[data-note-choice]")!; await act(async () => { Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(item, value); item.dispatchEvent(new Event("change", { bubbles: true })); }); };
    expect(body()).toContain("0 of 1 handled");
    await pick("script");
    expect(body()).toContain("0 of 1 handled");
    expect(preview()).toContain("exit 1");
    await change("section textarea", "echo replaced");
    expect(body()).toContain("1 of 1 handled");
    expect(preview()).toContain("echo replaced");
    expect(preview()).not.toContain("exit 1");
    await click(button("Replace pipeline content"));
    expect(body()).toContain("0 item(s) still need manual work");
    await click([...document.querySelectorAll<HTMLButtonElement>("[role=dialog]:last-of-type button")].at(-1)!);
    expect(onApply.mock.calls[0]![0]).toContain("echo replaced");
    // Another source starts over instead of matching old line numbers.
    await change("textarea", `${jenkins}\n`);
    expect(body()).toContain("0 of 1 handled");
  });
  it("reads a file, lets the format be overridden and explains failures", async () => {
    await show(<PipelineImportDialog onApply={vi.fn()} onClose={vi.fn()} />);
    await choose(Object.assign(new File(["x"], ".gitlab-ci.yml"), { text: async () => "build:\n  script: make\n" }));
    expect(body()).toContain("Detected: GitLab CI");
    await change("select", "jenkins-xml");
    expect(body()).toContain("could not be converted");
    expect(button("Replace pipeline content").disabled).toBe(true);
    const text = vi.fn();
    await choose(Object.defineProperty(Object.assign(new File(["x"], "big.yml"), { text }), "size", { value: 1024 * 1024 }));
    expect(body()).toContain("The file is larger than 512 KB.");
    expect(text).not.toHaveBeenCalled();
  });
});

describe("pipeline export dialog", () => {
  it("converts to the chosen platform and copies the result", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await show(<PipelineExportDialog definition={"jobs:\n  a:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n      - run: make\n"} onClose={vi.fn()} />);
    expect(preview()).toContain("sh 'make'");
    await change("select", "gitlab");
    expect(preview()).toContain("- make");
    await click(button("Copy"));
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("- make"));
  });
});

it("has every note code in every locale", () => {
  const codes = [...noteTypes.slice(noteTypes.indexOf("NoteCode ="), noteTypes.indexOf("export interface Note ")).matchAll(/"(\w+)"/g)].map(match => `note.${match[1]}`);
  expect(codes.length).toBeGreaterThan(30);
  expect(Object.keys(messages).filter(key => key.startsWith("note.")).sort()).toEqual(codes.sort());
  for (const values of Object.values(messages)) { expect(values).toHaveLength(6); expect(values.every(value => value.trim())).toBe(true); }
});
