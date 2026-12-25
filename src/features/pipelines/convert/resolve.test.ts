import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { parseActions } from "../actions-workflow";
import { choicesFor, detectFormat, importPipeline, resolveImport, suggest, type Resolutions, type SourceFormat } from ".";

const stage = (steps: string, extra = "") => `pipeline {\n agent any\n stages {\n stage('S') {\n${extra}\nsteps {\n${steps}\n}\n}\n}\n}`;
type Raw = Record<string, any>;
const jobs = (text: string): Record<string, Raw> => Object.fromEntries(parseActions(text).jobs.map(job => [job.id, job.raw]));
const start = (source: string, format: SourceFormat = "jenkinsfile", includes = {}) => {
  const result = importPipeline(source, format, includes);
  expect(result.text, JSON.stringify(result.notes)).not.toBe("");
  const note = (code: string, name = "") => { const found = result.notes.find(item => item.code === code && item.name.includes(name)); expect(found, `${code} ${name}`).toBeDefined(); return found!; };
  return { result, note, resolve: (answers: Resolutions) => resolveImport(result, format, answers) };
};

it("changes only the step a decision belongs to", () => {
  const { note, resolve, result } = start(stage("sh 'make'\nfooPublish 'x'\nbarPublish 'y'\nsh 'test'"));
  const foo = note("failing", "fooPublish"), bar = note("failing", "barPublish");
  expect(foo.targets).toHaveLength(1);
  const out = resolve({ [foo.id]: { choice: "remove" }, [bar.id]: { choice: "script", value: "echo bar\n" } });
  expect(Object.values(jobs(out.text))[0]!.steps.map((step: Raw) => step.run).filter(Boolean)).toEqual(["make", "echo bar", "test"]);
  expect([...out.handled].sort()).toEqual([foo.id, bar.id].sort());
  expect(resolve({}).text).toBe(result.text);
});

it("never leaks its own markers into the pipeline", () => {
  for (const name of ["declarative.jenkinsfile", "scripted.jenkinsfile", "freestyle.xml", "gitlab-ci.yml", "yunxiao.yml"]) {
    const source = readFileSync(`src/features/pipelines/convert/fixtures/${name}`, "utf8"), format = detectFormat(source, name)!;
    const result = importPipeline(source, format);
    expect(result.text).not.toMatch(/\u0001|\\x01|\\u0001/);
    expect(new Set(result.notes.map(item => item.id)).size).toBe(result.notes.length);
    for (const item of result.notes.filter(item => item.code === "failing" || item.code === "conditionClosed")) expect(item.targets?.length, item.name).toBeGreaterThan(0);
    // Every first choice, with its suggestion, still gives a pipeline that parses.
    const answers = Object.fromEntries(result.notes.flatMap(item => { const choice = choicesFor(item, format)[0]; return choice ? [[item.id, { choice, value: suggest(item, choice) || "x", inputs: { "channel-id": "1", body: "done" } }]] : []; }));
    expect(parseActions(resolveImport(result, format, answers).text).jobs.length).toBeGreaterThan(0);
  }
});

it("a closed condition is rewritten, opened or kept, and a wrong one is refused", () => {
  const { note, resolve } = start(stage("sh 'deploy'", "when { expression { return currentBuild.number > 3 } }"));
  const closed = note("conditionClosed"), condition = (text: string) => { const job = Object.values(jobs(text))[0]!; return [job.if, ...job.steps.map((step: Raw) => step.if)].filter(Boolean); };
  expect(new Set(condition(resolve({ [closed.id]: { choice: "accept" } }).text))).toEqual(new Set(["${{ false }}"]));
  expect(condition(resolve({ [closed.id]: { choice: "always" } }).text)).toEqual([]);
  expect(condition(resolve({ [closed.id]: { choice: "condition", value: "github.ref_name == 'main'" } }).text)).toContain("${{ github.ref_name == 'main' }}");
  const wrong = resolve({ [closed.id]: { choice: "condition", value: "github.ref_name = main" } });
  expect(wrong.invalid.has(closed.id)).toBe(true);
  expect(wrong.handled.has(closed.id)).toBe(false);
  expect(condition(wrong.text)).toContain("${{ false }}");
});

it("variables take a value or a secret, but a password never becomes plain text", () => {
  const source = "a:\n  image: $API_HOST/app:$DEPLOY_TOKEN\n  script: ./x $API_HOST\n  rules:\n    - if: $API_HOST == \"it's\"\n", { note, resolve } = start(source, "gitlab");
  const host = note("variableExternal", "API_HOST"), token = note("variableExternal", "DEPLOY_TOKEN");
  expect(choicesFor(token, "gitlab")).not.toContain("value");
  const text = resolve({ [host.id]: { choice: "value", value: "it's" } }).text;
  expect(jobs(text).a).toMatchObject({ container: "it's/app:${{ vars.DEPLOY_TOKEN }}", if: "${{ 'it''s' == 'it''s' }}" });
  const env = parseActions(resolve({ [host.id]: { choice: "value", value: "api.example.com" }, [token.id]: { choice: "secret", value: "PROD_TOKEN" } }).text).document.toJS().env;
  expect(env).toMatchObject({ API_HOST: "api.example.com", DEPLOY_TOKEN: "${{ secrets.PROD_TOKEN }}" });
  // A condition cannot read a secret, so that choice is refused where one is used.
  expect(resolve({ [host.id]: { choice: "secret", value: "HOST" } }).invalid.has(host.id)).toBe(true);
  const refused = resolve({ [token.id]: { choice: "value", value: "hunter2" } });
  expect(refused.text).not.toContain("hunter2");
});

it("a built-in variable without a counterpart may use an expression", () => {
  const { note, resolve } = start("a:\n  script: ./x $CI_COMMIT_SHORT_SHA\n", "gitlab"), sha = note("variableUnknown", "SHORT_SHA");
  expect(parseActions(resolve({ [sha.id]: { choice: "value", value: suggest(sha, "value") } }).text).document.toJS().env.CI_COMMIT_SHORT_SHA).toBe("${{ github.sha }}");
});

it("a missing GitLab file is merged under the file that includes it", () => {
  const source = "include:\n  - local: /ci/base.yml\nbuild:\n  extends: .base\n  script: make\n", before = start(source, "gitlab");
  const include = before.note("include", "local: /ci/base.yml");
  expect(choicesFor(include, "gitlab")[0]).toBe("include");
  const after = start(source, "gitlab", { [include.name]: ".base:\n  image: node:20\n  script: ignored\nlint:\n  script: npm run lint\n" });
  expect(after.result.notes.filter(item => item.code === "include")).toEqual([]);
  const all = jobs(after.result.text);
  expect(all.build).toMatchObject({ container: "node:20" });
  expect(all.build!.steps.at(-1).run).toBe("make");
  expect(all.lint!.steps.at(-1).run).toBe("npm run lint");
  // A file that includes itself ends instead of looping.
  expect(start(source, "gitlab", { [include.name]: "include:\n  - local: /ci/base.yml\n.base:\n  image: a\n" }).result.text).not.toBe("");
});

it("notifications, tools and runner labels have a replacement", () => {
  const { note, resolve } = start("pipeline {\n agent { label 'linux' }\n tools { nodejs 'node-20' }\n stages { stage('S') { steps { sh 'make'\n slackSend message: 'x' } } }\n}");
  const slack = note("notification"), tool = note("tool"), label = note("labels", "linux");
  expect(suggest(tool, "image")).toBe("node:20");
  const out = resolve({ [slack.id]: { choice: "notify", inputs: { "channel-id": "7", body: "done" } }, [tool.id]: { choice: "image", value: "node:20" }, [label.id]: { choice: "runner", value: "docker, big" } });
  const all = jobs(out.text), [build, notify] = Object.values(all);
  expect(build).toMatchObject({ container: "node:20", "runs-on": ["self-hosted", "docker", "big"] });
  expect(notify).toMatchObject({ needs: [Object.keys(all)[0]], if: "${{ always() }}", steps: [{ uses: "ferry/notify@v1", with: { "channel-id": "7", body: "done" } }] });
  expect(notify!.container).toBeUndefined();
  expect(resolve({ [slack.id]: { choice: "notify", inputs: { "channel-id": "", body: "" } } }).invalid.has(slack.id)).toBe(true);
});
