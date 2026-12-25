# Pipeline import and export (T98)

Status: implemented in `src/features/pipelines/convert/`, dialogs in `src/features/pipelines/PipelineConvertDialogs.tsx`.

## Goal and approach

Import pipelines from Jenkins (Pipeline scripts and form-based jobs), GitLab CI and Alibaba Cloud Yunxiao Flow (the CI of Codeup), and export to the same platforms. Ferry's GitHub Actions YAML is the hub: every import produces it and every export reads it, so three importers and three exporters cover all directions (X → Actions → Y). Conversion runs in the browser; nothing is uploaded and nothing in the editor changes before a confirmation.

Principles:

- **Nothing is dropped silently.** Every result is `{ text, notes[] }`; a note has a level, a code (translated text), the construct, and where known the line and a snippet.
- **Fail closed.** Work that cannot be translated becomes a step that prints its name and exits 1. A condition that cannot be translated becomes `false`. The run stops visibly instead of deploying without a check.
- **Secrets are names only.** Credential ids become `${{ secrets.NAME }}`. Literals in variables, parameters and script arguments that look like passwords are replaced and reported; snippets are redacted; unknown XML elements are reported by tag name only.
- **The output always parses.** An import that does not pass `parseActions` is returned as a failure.

Rejected options:

| Option | Reason |
|---|---|
| Regular expressions over Jenkinsfiles | Strings, comments and nested blocks make them wrong without notice. A small tokenizer and parser knows what it did not understand. |
| Run Groovy, or Jenkins' own converter endpoint | Executes untrusted code, or needs a Jenkins server. |
| Pairwise converters | Twelve directions to maintain; notes and safety rules would differ. |
| A separate stored intermediate format | Actions YAML already is one that users can read and edit. |
| Conversion on the server | No benefit, and pipeline files with credentials would leave the browser. |
| AI translation | Not reproducible, and it cannot promise to report what it left out. |

## Mapping

| Actions (hub) | Jenkins | GitLab CI | Yunxiao Flow |
|---|---|---|---|
| job | consecutive stages on one agent; parallel branch; matrix | job | job |
| `needs` | stage order, `parallel` | `needs`, stage order | stage order, `needs` |
| `runs-on` labels | `agent { label }` | `tags` | `runsOn.labels` |
| `container` | `agent { docker }` | `image` | `runsOn.container` |
| `services` | – | `services` | – |
| `run` | `sh`, `bat`, `powershell`, `pwsh`, `echo` | `before_script` + `script` | `Command` |
| step `if` | `when`, `if` in `script` | shell `if` | shell `if` |
| job `if` | `when { expression }` | `rules`, `only`/`except` (import) | `condition` |
| `always()`, `failure()` | `post` | `when`, `after_script` | `condition` of a job |
| `ferry-approval` job | `input` | `when: manual`, `allow_failure: false` | `driven: manual` |
| `workflow_dispatch.inputs` | `parameters` | `variables` with description/options | `variables` |
| `env` | `environment`, `withEnv` | `variables` | `variables` |
| secrets | `credentials()`, `withCredentials` | CI/CD variables | variable groups |
| upload/download artifact | `archiveArtifacts`, `stash`/`unstash`, `junit` | `artifacts`, `dependencies`, `reports:junit` | `ArtifactUpload` (upload only) |
| `actions/cache` | – | `cache` | `cache.cacheDirs` |
| `strategy.matrix` | `matrix` | `parallel`, `parallel:matrix` | expanded into jobs |
| `continue-on-error` | `catchError`, `warnError` | `allow_failure` | `continueOnFail` |
| `timeout-minutes` | `timeout` | `timeout` (job) | `timeoutMinutes` |
| `concurrency` | `disableConcurrentBuilds` | `resource_group` (job) | – |
| `on.schedule` | `triggers { cron }` | schedule in the project settings | schedule in the settings |

Decisions that are easy to miss:

- Jenkins stages share a workspace, Actions jobs do not. Consecutive stages on the same agent therefore become one job with steps named `Stage / step`; export turns these names back into stages. Parallel branches, a matrix, an own agent and an approval start a new job, with a note that files must be passed as artifacts.
- `when` goes on steps, not jobs, so later stages still run. In GitLab and Yunxiao a job left out does not hold back later ones; in Actions it does. Jobs behind a conditional job get `!failure()`.
- GitLab merges `extends`, `default` and `!reference` before conversion. `rules` become one condition. `changes` counts as changed (note), `exists` stays closed.
- Freestyle publishers run after success or always, following their setting.
- Jenkins `H` in cron becomes a fixed number with the same frequency.
- Ferry starts pipelines by hand or from a scheduled task. `on:` keeps push and schedule for information, always with a note.
- Artifacts are downloaded to the common directory that upload-artifact strips, so files are back where the source platform puts them.

## What does not convert

- Jenkins: shared libraries, scripted code other than recognised steps (loops, `try`, `returnStdout`, functions, `docker.image().inside`), Dockerfile and Kubernetes agents, plugin steps, SSH and certificate credentials, `post` conditions `changed`/`fixed`/`regression`/`unstable`, `PATH+X`, Maven project and other job types. A job whose Jenkinsfile lives in a repository only yields a pointer to that file.
- GitLab: `include`, `trigger`, `secrets`, `id_tokens`, `dotenv` reports, `artifacts:untracked`, rule-level variables, retry, delayed start, service commands.
- Yunxiao: components (`component:`), steps without a documented `run`, plugins, quality gates, template syntax, package uploads. Exports cannot fetch an artifact in a later job, because the documentation only shows artifact references for components; the step fails with a note.
- Exports: marketplace actions other than checkout, cache, artifacts and `setup-*`; reusable workflows; job outputs; `GITHUB_OUTPUT`/`GITHUB_ENV`; `hashFiles` outside a GitLab cache key; expressions other than plain context values.
- Yunxiao exports contain `<…>` placeholders for the runner group, repository and service connection.
- Recognition of literal secrets is a heuristic (names such as `*_PASSWORD`, `*_TOKEN`, `--password x`, `user:password@host`, `Bearer …`). A secret without such a hint is copied like any other script text.

## Untrusted input

Input is limited to 512 KB (files are checked before reading), nesting to 200 levels, matrices to 200 jobs and YAML aliases to 100. XML with a document type or entity is refused before `DOMParser` runs. Nothing is evaluated. Maps keyed by input names have no prototype.

## Sources

Read on 2026-12-25:

- Jenkins: <https://www.jenkins.io/doc/book/pipeline/syntax/>, <https://www.jenkins.io/doc/pipeline/steps/workflow-durable-task-step/>, <https://www.jenkins.io/doc/pipeline/steps/credentials-binding/>
- Jenkins sources: `jenkinsci/jenkins` (`tasks/ArtifactArchiver.java`, `tasks/Shell.java`, `tasks/CommandInterpreter.java`), `jenkinsci/workflow-cps-plugin` (`CpsFlowDefinition.java`, `CpsScmFlowDefinition.java`), `jenkinsci/job-dsl-plugin` (FreeStyleJob and WorkflowJob templates; trigger, step, wrapper, credentials-binding, build-parameter and SCM contexts) for the element names in `config.xml`
- GitLab: <https://docs.gitlab.com/ci/yaml/>, read from its source <https://gitlab.com/gitlab-org/gitlab/-/raw/master/doc/ci/yaml/_index.md> because the site timed out
- Yunxiao Flow, below <https://help.aliyun.com/zh/yunxiao/user-guide/>: `pipelined-task-jobs`, `pipeline-steps`, `pipeline-stage-stages`, `pipeline-sources`, `variables`, `environment-variables`, `cache`, `step-product-artifacts`, `step-steps-list`, `yaml-preliminary-experience`, `migrating-from-jenkins-to-flow`, `pipeline-component`, `pipeline-plug-in-plugins`, `timing-trigger-pipeline`, `code-source-trigger`, `use-template-syntax-for-dynamic-pipeline-rendering`
- Yunxiao step parameters: <https://atomgit.com/flow-steps/system_steps> (`Command`, `JunitReport`, `JavaBuild`, `ArtifactUpload`)

Not reachable or not read; names come from general knowledge and need a check against a real installation:

- the Jenkins page for basic steps (`archiveArtifacts`, `stash`, `dir`, `timeout`, `retry`, `catchError`, `withEnv`) and the `junit` step
- sources of the git, credentials-binding, junit, mailer, workspace-cleanup, PowerShell, Gradle and NodeJS plugins
- the GitLab page of predefined variables
- `jenkinsci` Maven project jobs, which are refused

No output was loaded into a real Jenkins, GitLab or Yunxiao.

## Deciding on each note

Every note of an import carries an id and, where it has one, its place in the result. `convert/resolve.ts` applies a person's decisions to the converted text as a pure function, so the preview always shows what will be applied and an undecided item keeps its safe default.

| Note | Ways to handle it |
|---|---|
| Step without a counterpart | command (a suggestion for common plugins), or remove the step |
| Condition without a counterpart | rewrite as an Actions expression, always run, or keep it from running |
| Variable defined elsewhere | value, secret (not where a condition reads it), or define it on the platform |
| Tool installation | container image for jobs that have none |
| Lost notification | a last job with `ferry/notify@v1` and a chosen channel |
| GitLab `include` | paste the file; it is merged as GitLab does and converted again |
| Runner labels, secret names | change them everywhere |
| Everything else | accept; it can be edited after the import |

Decisions belong to one source text and are dropped when it changes. "Accept the rest" skips items that have a better answer than accepting. A variable named like a password is never offered a plain value. Exports list their notes without this guide.
