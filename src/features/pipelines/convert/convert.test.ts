import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { parseActions } from "../actions-workflow";
import { detectFormat, exportPipeline, importPipeline, MAX_SOURCE, TARGET_FORMATS, type ConvertResult, type SourceFormat, type TargetFormat } from ".";
import { gitlabCondition } from "./gitlab-export";
import { parseActionsExpr } from "./expression";
import { Variables } from "./export-plan";
import { GroovyError, parseGroovy } from "./groovy";
import { jenkinsCron } from "./jenkins-import";
import { artifactRoot, minutes, Notes } from "./workflow";

const fixture = (name: string) => readFileSync(`src/features/pipelines/convert/fixtures/${name}`, "utf8");
type Raw = Record<string, any>;
const jobs = (result: ConvertResult): Record<string, Raw> => { expect(result.text, JSON.stringify(result.notes)).not.toBe(""); return Object.fromEntries(parseActions(result.text).jobs.map(job => [job.id, job.raw])); };
const codes = (result: ConvertResult, code: string) => result.notes.filter(note => note.code === code).map(note => note.name);
const load = (name: string, format?: SourceFormat) => importPipeline(fixture(name), format ?? detectFormat(fixture(name), name)!);
const declarative = (body: string, head = "agent any") => `pipeline {\n${head}\nstages {\n${body}\n}\n}`;
const stage = (steps: string, extra = "") => declarative(`stage('S') {\n${extra}\nsteps {\n${steps}\n}\n}`);
/** What a pipeline does, without the names and ids that differ between platforms. */
function behaviour(text: string) {
  const parsed = parseActions(text), root = parsed.document.toJS(), names = new Map(parsed.jobs.map((job, index) => [job.id, index]));
  return parsed.jobs.map(({ raw }) => {
    const job = raw as Raw;
    return {
      needs: [...(job.needs ?? [])].map((id: string) => names.get(id)).sort(), if: job.if, approval: job["ferry-approval"], runner: job["runs-on"], container: job.container, matrix: job.strategy?.matrix, allow: job["continue-on-error"], timeout: job["timeout-minutes"],
      steps: (job.steps ?? []).map((step: Raw) => ({ run: step.run?.trim(), uses: step.uses, with: step.with, if: step.if, dir: step["working-directory"], env: { ...(step.run ? { ...root.env, ...job.env } : {}), ...step.env } })),
    };
  });
}
const stable = (source: string, format: TargetFormat) => {
  const first = importPipeline(source, format), out = exportPipeline(first.text, format), second = importPipeline(out.text, format);
  expect(second.notes.filter(note => note.level === "error"), out.text).toEqual([]);
  expect(behaviour(second.text), out.text).toEqual(behaviour(first.text));
  return { first, out, second };
};

// The server's own parser reads these same files (`converted_pipelines_are_accepted`).
it.each(["declarative.jenkinsfile", "scripted.jenkinsfile", "freestyle.xml", "gitlab-ci.yml", "yunxiao.yml"])("converts %s to the file the server test parses", async name => {
  await expect(load(name).text).toMatchFileSnapshot(`fixtures/converted/${name}.yml`);
});

describe("format detection", () => {
  it.each([["declarative.jenkinsfile", "jenkinsfile"], ["scripted.jenkinsfile", "jenkinsfile"], ["freestyle.xml", "jenkins-xml"], ["gitlab-ci.yml", "gitlab"], ["yunxiao.yml", "yunxiao"]])("recognises %s from its content", (name, format) => {
    expect(detectFormat(fixture(name))).toBe(format);
  });
  it("recognises Actions, uses the file name and admits when it does not know", () => {
    expect(detectFormat("on: push\njobs:\n  a:\n    runs-on: x\n    steps: [{ run: ls }]\n")).toBe("actions");
    expect(detectFormat("job:\n  tags: [x]\n", ".gitlab-ci.yml")).toBe("gitlab");
    expect(detectFormat("hello world")).toBeUndefined();
  });
});

describe("Jenkins declarative import", () => {
  const result = load("declarative.jenkinsfile"), all = jobs(result);
  it("keeps stages of one agent in one job and separates parallel stages, approvals and post", () => {
    expect(Object.keys(all)).toEqual(["build", "checks_lint", "checks_audit", "approve", "deploy", "post_always"]);
    expect(all.build!.steps.map((step: Raw) => step.name)).toEqual(["Checkout", "Build / echo Building inputs.DEPLOY_ENV from github.sha", "Build / npm ci", "Build / npm run build", "Test / Unit tests", "Test / post / Upload junit-1"]);
    expect(all.approve).toEqual({ name: "Approve", needs: ["checks_lint", "checks_audit"], "ferry-approval": true });
    expect(all.checks_audit!.container).toEqual({ image: "node:20-alpine", options: "-u root" });
    expect(all.build!["runs-on"]).toEqual(["self-hosted", "linux", "docker"]);
    expect(all.post_always!.if).toBe("${{ always() }}");
  });
  it("resolves Groovy strings and leaves shell strings to the shell", () => {
    const root = parseActions(result.text).document.toJS();
    expect(root.env.IMAGE).toBe("registry.example.com/web:${{ github.run_number }}");
    expect(all.build!.steps[1].run).toBe("echo 'Building ${{ inputs.DEPLOY_ENV }} from ${{ github.sha }}'");
    expect(all.build!.steps[3].run).toBe("npm run build\ndocker build -t $IMAGE .");
    expect(all.build!.steps[4].env).toEqual({ CI: "true", WORKSPACE: "${{ github.workspace }}" });
  });
  it("puts `when` on the steps", () => {
    const deploy = all.deploy!.steps[1];
    expect(deploy.if).toBe("${{ (github.ref_name == 'main') && inputs.DEPLOY }}");
    expect(deploy.env).toEqual({ DEPLOY_USER: "${{ secrets.DEPLOY_USER_USR }}", DEPLOY_PASS: "${{ secrets.DEPLOY_USER_PSW }}", API_TOKEN: "${{ secrets.API_TOKEN }}", REGION: "${{ inputs.REGION }}" });
  });
  it("reports credentials, notifications, schedules and never copies a password default", () => {
    expect(result.text).not.toContain("hunter2");
    expect(codes(result, "secretRef")).toEqual(expect.arrayContaining(["ADMIN_PASSWORD", "NEXUS_DEPLOY", "API_TOKEN"]));
    expect(codes(result, "notification")).toEqual(["slackSend"]);
    expect(codes(result, "cronHash")).toEqual(["H 2 * * 1-5 → 7 2 * * 1-5"]);
    expect(result.notes.find(note => note.name === "slackSend")?.line).toBe(72);
  });
  it("closes conditions it cannot translate and fails steps it does not know", () => {
    const closed = importPipeline(stage("sh 'rm -rf /srv'", "when { triggeredBy 'TimerTrigger' }"), "jenkinsfile");
    expect(jobs(closed).s!.steps[1].if).toBe("${{ false }}");
    expect(codes(closed, "conditionClosed")).toHaveLength(1);
    const unknown = importPipeline(stage("ansiblePlaybook playbook: 'site.yml'\nsh \"deploy ${findVersion()}\""), "jenkinsfile"), steps = jobs(unknown).s!.steps;
    expect(steps.slice(1).map((step: Raw) => step.run.endsWith("exit 1"))).toEqual([true, true]);
    expect(codes(unknown, "failing")).toEqual(["ansiblePlaybook", "sh"]);
  });
  it.each([
    ["branch 'release/*'", "startsWith(github.ref_name, 'release/')"], ["not { branch 'main' }", "github.ref_name != 'main'"], ["buildingTag()", "github.ref_type == 'tag'"],
    ["anyOf { branch 'a'; branch 'b' }", "(github.ref_name == 'a') || (github.ref_name == 'b')"], ["expression { env.BRANCH_NAME ==~ /release-.*/ }", "startsWith(github.ref_name, 'release-')"],
    ["expression { return env.BRANCH_NAME.startsWith('v') && !(env.BRANCH_NAME == 'v0') }", "startsWith(github.ref_name, 'v') && (github.ref_name != 'v0')"],
  ])("translates when { %s }", (when, expected) => {
    expect(jobs(importPipeline(stage("sh 'x'", `when { ${when} }`), "jenkinsfile")).s!.steps[1].if).toBe(`\${{ ${expected} }}`);
  });
  it("converts nested blocks", () => {
    const steps = jobs(importPipeline(stage(`dir('web') { withEnv(['A=1', "B=\${env.BUILD_NUMBER}"]) { timeout(time: 90, unit: 'SECONDS') { sh 'make' } } }
      catchError(buildResult: 'SUCCESS') { bat 'build.cmd' }
      stash name: 'out', includes: 'dist/**'
      script { if (params.X == 'y') { sh 'yes' } else { sh 'no' } }`), "jenkinsfile")).s!.steps;
    expect(steps[1]).toMatchObject({ run: "make", "working-directory": "web", "timeout-minutes": 2, env: { A: "1", B: "${{ github.run_number }}" } });
    expect(steps[2]).toMatchObject({ run: "build.cmd", shell: "cmd", "continue-on-error": true });
    expect(steps[3].with).toMatchObject({ name: "out", path: "dist/**" });
    expect(steps.slice(4).map((step: Raw) => [step.run, step.if])).toEqual([["yes", "${{ inputs.X == 'y' }}"], ["no", "${{ inputs.X != 'y' }}"]]);
  });
  it("names every option it leaves out", () => {
    const result = importPipeline(stage("sh returnStatus: true, encoding: 'x', script: 'grep a b'\narchiveArtifacts artifacts: 'x', fingerprint: true"), "jenkinsfile");
    expect(jobs(result).s!.steps[1]["continue-on-error"]).toBe(true);
    expect(codes(result, "ignored")).toEqual(["sh encoding", "archiveArtifacts fingerprint"]);
    expect(codes(importPipeline("a:\n  script: x\n  id_tokens: { T: { aud: x } }\n  needs: [{ pipeline: $P, job: b }]\nb:\n  script: y\n", "gitlab"), "unsupported")).toEqual(["a: id_tokens", "a: needs pipeline"]);
  });
  it("converts a matrix with excludes", () => {
    const result = importPipeline(declarative(`stage('M') { matrix { axes { axis { name 'OS'; values 'linux', 'mac' }; axis { name 'V'; values '1', '2' } }
      excludes { exclude { axis { name 'OS'; values 'mac' }; axis { name 'V'; notValues '2' } } } stages { stage('T') { steps { sh 'test $OS $V' } } } } }`), "jenkinsfile"), job = jobs(result).m!;
    expect(job.strategy.matrix).toEqual({ OS: ["linux", "mac"], V: ["1", "2"], exclude: [{ OS: "mac", V: "1" }] });
    expect(job.steps[1].env).toEqual({ OS: "${{ matrix.OS }}", V: "${{ matrix.V }}" });
  });
});

describe("Jenkins scripted import", () => {
  const result = load("scripted.jenkinsfile"), steps = jobs(result).build!.steps as Raw[];
  it("converts recognised steps and reports the rest", () => {
    expect(steps.map(step => step.run ?? step.uses)).toEqual([
      "actions/checkout@v4", expect.stringContaining("exit 1"), "make package VERSION=1.4.0", "echo 'Skipping package'", expect.stringContaining("exit 1"), expect.stringContaining("exit 1"), expect.stringContaining("exit 1"),
    ]);
    expect(codes(result, "scripted")).toHaveLength(1);
    expect(codes(result, "failing")).toEqual(["try {", "digest", "sh", "deployTo"]);
    expect(codes(result, "include")).toEqual(["@Library('shared') _"]);
  });
  it("runs parallel nodes as parallel jobs", () => {
    const all = jobs(importPipeline("node { sh 'a' }\nparallel x: { node('l') { sh 'b' } }, y: { node { sh 'c' } }\nstage('Go') { input 'Sure?' }\nnode { sh 'd' }", "jenkinsfile"));
    expect(Object.entries(all).map(([id, job]) => [id, job.needs])).toEqual([["build", undefined], ["x", ["build"]], ["y", ["build"]], ["go", ["x", "y"]], ["build_2", ["go"]]]);
    expect(all.go!["ferry-approval"]).toBe(true);
  });
});

describe("Jenkins config.xml import", () => {
  const result = load("freestyle.xml"), job = jobs(result).build!;
  it("converts builders, parameters, triggers, bindings and publishers", () => {
    expect(job.steps.map((step: Raw) => step.uses ?? step.run.split("\n")[0])).toEqual(["actions/checkout@v4", "umask 077", "#!/bin/bash", "mvn -f server/pom.xml clean install", "echo 'Not converted: CustomBuilder'", "actions/upload-artifact@v4", "actions/upload-artifact@v4"]);
    expect(job).toMatchObject({ "timeout-minutes": 45, "runs-on": ["self-hosted", "linux"] });
    expect(job.steps[0].with).toEqual({ repository: "https://git.example.com/team/app.git", ref: "main" });
    expect(job.steps[2]).toMatchObject({ shell: "bash", env: { CHANNEL: "${{ inputs.CHANNEL }}", GIT_COMMIT: "${{ github.sha }}", UPLOAD_TOKEN: "${{ secrets.UPLOAD_TOKEN }}" } });
  });
  it("copies no secret into the result or the notes", () => {
    const everything = JSON.stringify(result);
    for (const value of ["s3cretpw", "encryptedvalue", "literal-db-pass", "abc123secret", "customtokenvalue"]) expect(everything).not.toContain(value);
    expect(codes(result, "literalSecret")).toEqual(["DB_PASSWORD"]);
  });
  it("reads the Jenkinsfile of a pipeline job and points to one kept in a repository", () => {
    const inline = importPipeline(`<?xml version='1.1' encoding='UTF-8'?>\n<flow-definition plugin="workflow-job"><definition class="org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition"><script>pipeline { agent any; stages { stage(&apos;A&apos;) { steps { sh &apos;x &amp;&amp; y&apos; } } } }</script><sandbox>true</sandbox></definition></flow-definition>`, "jenkins-xml");
    expect(jobs(inline).a!.steps[1].run).toBe("x && y");
    const external = importPipeline(`<flow-definition><definition class="org.jenkinsci.plugins.workflow.cps.CpsScmFlowDefinition"><scm class="hudson.plugins.git.GitSCM"><userRemoteConfigs><hudson.plugins.git.UserRemoteConfig><url>https://h/r.git</url></hudson.plugins.git.UserRemoteConfig></userRemoteConfigs></scm><scriptPath>ci/Jenkinsfile</scriptPath></definition></flow-definition>`, "jenkins-xml");
    expect(external.text).toBe(""); expect(codes(external, "scriptExternal")).toEqual(["https://h/r.git ci/Jenkinsfile"]);
  });
  it("refuses document types, broken XML and other job types", () => {
    expect(codes(importPipeline('<!DOCTYPE p [<!ENTITY x SYSTEM "file:///etc/passwd">]><project>&x;</project>', "jenkins-xml"), "doctype")).toHaveLength(1);
    expect(codes(importPipeline("<project><builders></project>", "jenkins-xml"), "parse")).toHaveLength(1);
    expect(codes(importPipeline("<maven2-moduleset/>", "jenkins-xml"), "unsupported")).toEqual(["<maven2-moduleset>"]);
  });
});

describe("GitLab import", () => {
  const result = load("gitlab-ci.yml"), all = jobs(result);
  it("resolves extends, defaults, references, needs and artifacts", () => {
    expect(all.compile!.steps[2].run).toBe('npm ci\nnpm run build -- --sha $CI_COMMIT_SHORT_SHA --ref "$CI_COMMIT_REF_NAME"');
    expect(all.compile).toMatchObject({ container: "node:20", "runs-on": ["self-hosted", "docker"], env: { CI_COMMIT_REF_NAME: "${{ github.ref_name }}" } });
    expect(all.compile!.steps[1].with).toEqual({ path: "node_modules/", key: "${{ hashFiles('package-lock.json') }}" });
    expect(all.unit!.steps[1].with).toEqual({ name: "compile", path: "dist" });
    expect(all.unit).toMatchObject({ needs: ["compile"], strategy: { matrix: { NODE: ["18", "20"] } }, services: { db: { image: "postgres:16" } } });
    expect(all.lint!.needs).toBeUndefined();
    expect(all.lint!["continue-on-error"]).toBe(true);
    expect(all.deploy_app).toMatchObject({ needs: ["deploy_app_approval"], env: { REPLICAS: "2", WAIT: "1" }, concurrency: { group: "production" }, environment: { name: "production", url: "https://app.example.com" } });
    expect(all.deploy_app!.if).toBe("${{ ((github.ref_name == 'main') && (inputs.DEPLOY_TARGET == 'production')) || ((github.ref_type == 'tag') && startsWith(github.ref_name, 'v')) }}");
  });
  it("reports what is missing", () => {
    expect(codes(result, "include")).toEqual(["template: Security/SAST.gitlab-ci.yml"]);
    expect(codes(result, "failing")).toEqual(["docs: trigger"]);
    expect(codes(result, "variableUnknown")).toEqual(["CI_COMMIT_SHORT_SHA"]);
    expect(codes(result, "changesTrue")).toEqual(["deploy_app: src/**"]);
    expect(codes(result, "literalSecret")).toEqual(["REGISTRY_PASSWORD"]);
    expect(JSON.stringify(result)).not.toContain("plain-registry-pass");
  });
  it("keeps jobs behind a skipped one running, and `never` rules closed", () => {
    const all = jobs(importPipeline("stages: [a, b]\nx:\n  stage: a\n  script: x\n  rules:\n    - if: $CI_COMMIT_BRANCH == \"dev\"\n      when: never\n    - when: on_success\ny:\n  stage: b\n  script: y\nz:\n  stage: b\n  script: z\n  rules: [{ exists: [Dockerfile] }]\n", "gitlab"));
    expect(all.x!.if).toBe("${{ github.ref_name != 'dev' }}");
    expect(all.y!.if).toBe("${{ !failure() }}");
    expect(all.z!.if).toBe("${{ false }}");
  });
});

describe("Yunxiao import", () => {
  const result = load("yunxiao.yml"), all = jobs(result);
  it("converts stages, sources, variables, conditions and artifacts", () => {
    expect(Object.keys(all)).toEqual(["build_job", "test_job", "deploy_approval", "deploy_job", "host_job"]);
    expect(all.build_job!.steps[0].with).toEqual({ repository: "https://codeup.aliyun.com/org/app.git", ref: "main" });
    expect(all.build_job).toMatchObject({ name: "构建镜像", container: "node:20" });
    expect(all.build_job!.steps[2].with).toEqual({ name: "dist", path: "dist/" });
    expect(all.deploy_job).toMatchObject({ needs: ["deploy_approval"], "timeout-minutes": 20, "runs-on": ["self-hosted", "linux", "amd64"], if: "${{ ('staging' == 'staging') && startsWith(github.ref_name, 'release/') }}" });
    expect(all.host_job!.steps[0].run).toContain("exit 1");
    expect(JSON.stringify(result)).not.toContain("literal-npm-token");
  });
});

describe("export", () => {
  const formats = ["declarative.jenkinsfile", "scripted.jenkinsfile", "freestyle.xml", "gitlab-ci.yml", "yunxiao.yml"];
  it.each(formats.flatMap(name => TARGET_FORMATS.map(target => [name, target] as const)))("%s → Actions → %s → Actions parses", (name, target) => {
    const out = exportPipeline(load(name).text, target);
    expect(out.text).not.toBe("");
    expect(out.text).not.toContain("${{");
    jobs(importPipeline(out.text, target));
  });
  it("keeps the meaning of a common Jenkins pipeline in both directions", () => {
    const { out } = stable(declarative(`
      stage('Build') { steps { sh 'npm ci'\n sh '''npm run build\n  echo "a\\\\tb" 'c' ''' } }
      stage('Test') { environment { CI = 'true' }\n when { branch 'main' }\n steps { sh 'npm test' }\n post { always { junit 'r.xml' }\n failure { sh 'cat log' } } }`), "jenkinsfile");
    expect(out.text).toContain("when {\n                expression { env.BRANCH_NAME == 'main' }");
    stable(declarative(`
      stage('A') { steps { sh 'a' } }
      stage('P') { parallel { stage('P1') { steps { sh 'p1' } } stage('P2') { agent { docker { image 'node:20' } } steps { withCredentials([usernamePassword(credentialsId: 'X', usernameVariable: 'U', passwordVariable: 'P')]) { sh 'p2 $U $P' } } } } }
      stage('OK') { input 'OK' }
      stage('D') { steps { dir('x') { sh 'd' } } }`), "jenkinsfile");
  });
  it("keeps the meaning of a common GitLab pipeline in both directions", () => {
    stable(`stages: [build, test, deploy]
variables: { A: "1" }
build:
  stage: build
  image: node:20
  script: [npm ci, npm run build]
  artifacts: { paths: [dist/], expire_in: 7 days }
  cache: { key: { files: [package-lock.json] }, paths: [node_modules/] }
test:
  stage: test
  tags: [linux]
  variables: { B: "2" }
  script: npm test
  after_script: [./clean.sh]
  parallel: { matrix: [{ N: ["1", "2"] }] }
  allow_failure: true
deploy:
  stage: deploy
  script: ./deploy.sh $CI_COMMIT_SHA
  timeout: 1h
  rules:
    - if: '$CI_COMMIT_REF_NAME == "main" && $CI_PIPELINE_SOURCE != "schedule"'
      when: manual
`, "gitlab");
  });
  it("keeps the meaning of a common Yunxiao pipeline in both directions", () => {
    stable(`name: n
sources: { app: { type: github, endpoint: "https://github.com/o/app.git", branch: main } }
variables: [{ key: A, value: "1" }]
stages:
  s1:
    name: Build
    jobs:
      b: { name: Build, runsOn: { group: public/cn-beijing, container: "node:20" }, steps: { x: { step: Command, name: Compile, with: { run: "npm ci\\nnpm run build", variables: [{ key: B, value: "2" }] } }, u: { step: ArtifactUpload, name: Up, with: { uploadType: flowPublic, artifact: d, filePath: [dist/] } } } }
      t: { name: Test, steps: { x: { step: Command, name: T, with: { run: npm test } } } }
  s2:
    name: Deploy
    jobs:
      d: { name: Deploy, driven: manual, timeoutMinutes: 30, condition: '"\${CI_COMMIT_REF_NAME}" == "main"', steps: { x: { step: Command, name: D, with: { run: "./deploy.sh $CI_COMMIT_SHA" } } } }
`, "yunxiao");
  });
  const source = `on:
  workflow_dispatch:
    inputs: { target: { type: choice, options: [a, b], default: b } }
jobs:
  build:
    runs-on: [self-hosted, linux]
    outputs: { v: x }
    steps:
      - uses: actions/setup-node@v4
        with: { node-version: 20 }
      - run: echo '\${{ inputs.target }} it' "\${{ github.sha }}" $GITHUB_RUN_NUMBER \${{ secrets.TOKEN }}
      - uses: docker/build-push-action@v6
      - run: echo \${{ needs.x.outputs.y }}
      - if: \${{ fromJSON(inputs.target) }}
        run: danger
      - uses: ferry/notify@v1
`;
  it.each(TARGET_FORMATS)("reports what %s cannot express", target => {
    const out = exportPipeline(source, target);
    expect(codes(out, "tool")).toEqual(["actions/setup-node@v4 node-version=20"]);
    expect(codes(out, "notification")).toHaveLength(1);
    expect(codes(out, "interpolation")).toEqual(["needs.x.outputs.y"]);
    expect(codes(out, "failing").join()).toContain("docker/build-push-action@v6");
    expect(codes(out, "conditionClosed")).toHaveLength(1);
    expect(codes(out, "unsupported")).toContain("build: outputs");
    expect(codes(out, "secretRef")).toContain("TOKEN");
    expect(out.text).toMatch(/GITHUB_RUN_NUMBER/);
    if (target === "jenkinsfile") { expect(out.text).toContain("TOKEN = credentials('TOKEN')"); expect(out.text).toContain("choices: ['b', 'a']"); } else expect(out.text).toContain(`echo ''"\${target}"' it'`);
  });
  it("negates grouped conditions without changing what they mean", () => {
    const print = (text: string) => gitlabCondition(parseActionsExpr(text), new Variables("gitlab", new Notes()));
    expect(print("startsWith(github.ref_name, 'v') && !(env.A == 'x' && env.B == 'y')")).toBe('$CI_COMMIT_REF_NAME =~ /^v/ && ($A != "x" || $B != "y")');
    expect(print("!inputs.X")).toBe('$X == null || $X == "" || $X == "false"');
  });
  it("starts a manual job only once for one approval", () => {
    const out = exportPipeline("jobs:\n  a: { runs-on: x, steps: [{ run: a }] }\n  ok: { needs: a, ferry-approval: true }\n  b: { needs: ok, runs-on: x, steps: [{ run: b }] }\n  c: { needs: [b, ok], runs-on: x, steps: [{ run: c }] }\n", "gitlab");
    expect(out.text.match(/when: manual/g)).toHaveLength(1);
  });
  it("expands a matrix into jobs for Yunxiao", () => {
    const out = exportPipeline("jobs:\n  t:\n    runs-on: x\n    strategy: { matrix: { v: [1, 2], include: [{ v: 3 }] } }\n    steps: [{ run: 'test ${{ matrix.v }}' }]\n  d: { needs: t, runs-on: x, steps: [{ run: d }] }\n", "yunxiao");
    expect([...out.text.matchAll(/run: (test \d)/g)].map(match => match[1])).toEqual(["test 1", "test 2", "test 3"]);
    expect(codes(out, "expanded")).toEqual(["t × 3"]);
  });
});

describe("untrusted input", () => {
  it.each([
    ["jenkinsfile", "pipeline { agent any\n stages { stage('A') { steps { sh 'x' } }"], ["jenkinsfile", "pipeline { agent any; stages { stage('A') { steps { sh 'x } } } }"],
    ["gitlab", "a:\n  script: [x\n"], ["yunxiao", "stages: {{"], ["gitlab", "- a\n- b\n"], ["actions", "jobs: 1"], ["jenkinsfile", "  "], ["gitlab", "stages: [a]\n"],
  ] as const)("explains malformed %s input", (format, source) => {
    const result = importPipeline(source, format);
    expect(result.text).toBe(""); expect(result.notes[0]?.level).toBe("error");
  });
  it("points to the line of a Groovy error", () => {
    expect(() => parseGroovy("a {\n  b 'x\n}")).toThrow(GroovyError);
    expect(importPipeline("pipeline {\n  agent any\n  x 'oops\n}", "jenkinsfile").notes[0]).toMatchObject({ code: "parse", line: 3 });
  });
  it("limits size, nesting and time", () => {
    expect(codes(importPipeline("x".repeat(MAX_SOURCE + 1), "gitlab"), "tooLarge")).toHaveLength(1);
    const started = performance.now();
    for (const [source, format] of [
      ["a{".repeat(5000) + "}".repeat(5000), "jenkinsfile"], ["(".repeat(20000), "jenkinsfile"], ["node { sh " + "[".repeat(3000) + "]".repeat(3000) + " }", "jenkinsfile"],
      [`node { sh '${"password ".repeat(40000)}' }`, "jenkinsfile"], [`node { sh '${"a.".repeat(100000)}' }`, "jenkinsfile"], [`a:\n  script: x\n  rules: [{ if: '${"(".repeat(50000)}' }]`, "gitlab"],
      ["<project>" + "<a>".repeat(3000) + "</a>".repeat(3000) + "</project>", "jenkins-xml"], ["a: &a [x,x,x,x,x,x,x,x,x]\nb: &b [*a,*a,*a,*a,*a,*a,*a,*a]\nc: &c [*b,*b,*b,*b,*b,*b,*b,*b]\nd: [*c,*c,*c,*c,*c,*c,*c]\n", "gitlab"],
      ["x:\n  script: x\n  extends: x\n", "gitlab"],
    ] as const) expect(importPipeline(source, format)).toHaveProperty("notes");
    expect(performance.now() - started).toBeLessThan(8000);
  });
  it("does not touch object prototypes", () => {
    for (const [source, format] of [
      ["__proto__:\n  script: x\nconstructor:\n  script: y\nj:\n  extends: __proto__\n  script: echo $__proto__ $constructor\n  variables: { __proto__: { polluted: yes } }\n", "gitlab"],
      ["stages: { __proto__: { jobs: { constructor: { steps: { __proto__: { step: Command, with: { run: ls } } } } } } }", "yunxiao"],
      [stage("withEnv(['__proto__=1', 'constructor=2']) { sh 'echo $__proto__ $constructor' }"), "jenkinsfile"],
    ] as const) { const result = importPipeline(source, format); if (result.text) for (const target of TARGET_FORMATS) exportPipeline(result.text, target); }
    expect(({} as Raw).polluted).toBeUndefined(); expect(Object.prototype).not.toHaveProperty("script");
  });
});

describe("helpers", () => {
  it.each([["H/15 * * * *", "7-59/15 * * * *"], ["@daily", "7 2 * * *"], ["H H(0-7) * * 1-5", "7 2 * * 1-5"], ["0 4 * * *", "0 4 * * *"], ["H", undefined]])("cron %s", (source, expected) => expect(jenkinsCron(source)).toBe(expected));
  it.each([[["dist/"], "dist"], [["dist/a.js", "dist/b/c.js"], "dist"], [["*.tgz"], "."], [["out/x/**", "out/y/**"], "out"], [["report.xml"], "."]])("artifact root of %j", (paths, root) => expect(artifactRoot(paths)).toBe(root));
  it.each([["1h 30m", 90], ["3600", 60], ["2 weeks", 20160], ["90 seconds", 2], ["soon", undefined]])("duration %s", (text, expected) => expect(minutes(text)).toBe(expected));
});
