# DBeaver – AI Agent Instructions

## Overview

DBeaver Community Edition (CE) is a free, open-source, multi-platform database management tool written in Java. 
It supports 100+ database drivers (mostly JDBC) and is built on Eclipse RCP with an OSGi plugin architecture.
The commercial products share the same model layer as DBeaver CE + browser-based (GitHub repo `cloudbeaver`) and CLI (GitHub repo `dbvr`).

## Repository Layout

- plugins/bundles: main source code, OSGi bundles
- test: test plugins
- features: Eclipse feature descriptors
- product: Eclipse product configurations + aggregator

## Codebase

- Language: Java (25)
- Platform: OSGi / Eclipse Equinox
- UI: Eclipse RCP (SWT + JFace)
- DB connectivity: JDBC or custom implementation (e.g. WMI)
- SQL parsing: JSQLParser, ANTLR4 (LSM module)
- Testing: JUnit 5, Mockito, custom OSGi test runner

### Build System

- Apache Maven + Eclipse Tycho. 
- Each plugin is packaged as `eclipse-plugin`; test plugins as `eclipse-test-plugin`.

### Building

- To perform full product build run `mvn package -f product/aggregate/pom.xml -T1C -Pproduct-dbeaver-ce,product-dbeaver-eclipse-ce`  
- Building a single bundle with `mvn package` in bundle folder usually fails.
- To build other products(s) use different profiles. You can find maven profiles list in file `product/pom.xml`.

### Running tests

- Running tests in a single bundle usually fail because OSGI needs ALL bundles to be included in build OR be installed in .m2.
- To run tests over full repo run `mvn verify -f product/aggregate/pom.xml -T1C -Pproduct-dbeaver-ce,product-dbeaver-eclipse-ce`. This will run tests for desktop dbeaver ce and dbeaver eclipse plugin.

### Repo dependencies

- All dbeaver-related repositories are in organization https://github.com/dbeaver
- Each repo may have file `project.deps` in its root. This file is a simple text file, each line contains short name of repository this repository depends on.
- All GitHub repos must be cloned in the same folder (DBEAVER_DEV_HOME - the parent folder of this repository)
- If dep repo is missing on disk AI agent can clone it in DBEAVER_DEV_HOME

### Bundle dependencies

- All OSGI dependencies come from Eclipse P2 repos (not Maven).
- You can find them in root POMs (repos with layout=p2).
- This includes standard Eclipse P2 for RCP development + DBeaver custom P2 (see `repo.p2.eclipse.url`).
- Custom P2 repo source repo is `dbeaver-deps-ce` - it converts classic Maven dependencies into P2 bundles.
- Dependencies between bundles are declared in `Require-Bundle` manifest header, not in `pom.xml`.

### Plugin packaging rules

- Every plugin has a `META-INF/MANIFEST.MF` (bundle metadata) and a `pom.xml` with packaging `eclipse-plugin`.
- `plugin.xml` declares Eclipse extension points and extensions.
- Bundle source code is in the `src` folder specified in `build.properties` (as required by Tycho).

### License header

- For OSS repos every Java file must begin with Apache 2.0 license header (`docs/license_header.txt`). Variable ${current-year} must be set to the current year.
- If any existing Java file is modified then current year must be updated too.

### Annotations

- Use `@NotNull` and `@Nullable` from `org.jkiss.code` on all method parameters and return types where applicable.
- Expose object properties to the UI via `@Property` (from `org.jkiss.dbeaver.model.meta`) on getter methods. Object properties are needed in UI rendering.

### Code style

- Follow code style of the existing code. The most recent code has good code style.
- Leave comments in code for all non-obvious algorithms. Do not comment simple or obvious functions.
- Java package imports must be in alphabetical order. SDK import must be separated with one empty line from others and be in the end imports section.
- After code changes/refactoring imports which no longer needed must be removed.

### Hardcode

- Do not hardcode constants, use constants declared in libraries or existing *Constants classes in dbeaver codebase or create new ones if needed.
- Do not hardcode UI text messages, use NLS *Messages bundles instead. But messages in exceptions should be in English.

### Logging

- Use `org.jkiss.dbeaver.Log`.
- Do not use `System.out` or any other logging system unless directly requested.

### Exception handling

- `DBException` and its subclasses are the standard checked exceptions for database errors.
- Wrap `SQLException` and other exception from libraries in `DBException` when surfacing to upper layers.
- Using unchecked runtime exceptions is allowed only in rare cases (when there are no other options).

### Long-running tasks

- Long-running methods should accept a `DBRProgressMonitor monitor` as the first parameter. 
- Use Jobs (by default extend AbstractJob class) or utils like RuntimeUtils to perform asynchronous tasks.

### NLS / Localizations

- Each plugin that has user-visible strings has a `*Messages.java` + `*Messages.properties` (and locale variants).
- Reference strings as `*Messages.MY_STRING_KEY`.
- `plugin.xml` uses `%key` references to the `plugin.properties` file.
- Whenever adding text constant add English localization at least.

## Common Pitfalls / Known Issues

- UI thread safety: All SWT/UI updates must run on the display thread. Use functions like `UIUtils.asyncExec(Runnable)` if needed.
- Java 21 required: The target platform requires `JavaSE-21`. Do not use preview features.

## Creating unit tests

- Create unit tests for all model (non-UI) functions if possible.
- Test plugins are in the `test/` directory.
- Each test plugin mirrors a production plugin: `test/org.jkiss.dbeaver.ext.postgresql.test/`.
- Tests extend `DBeaverUnitTest` (from `org.jkiss.dbeaver.osgi.test.runner`) or use `@RunWithApplication`/`@RunWithProduct` annotations for integration tests that need a running OSGi container.
- Tests are run by Maven Tycho as part of the standard build. 
- There is no separate test-only Maven command; tests execute during `mvn install` or `mvn verify` when the `desktop`.

## Branches and Git Workflow

- `devel` — the main development branch; all PRs must target this branch.
- Release branches — `release_VERSION`, exist for each release; never commit to them directly.
- Pull requests that only fix typos, formatting, or trivial refactoring are generally not accepted per the contributor guide.
- Naming convention: issues, commit messages, and PR titles should follow the format `dbeaver/repo#issueNumber title` (e.g., `dbeaver/dbeaver#12345 Fix NPE in PostgreSQL dialect`).
- Branch naming: branches should follow the format `dbeaver/repo#issueNumber-issueTitle` (e.g., `dbeaver/dbeaver#12345-fix-npe-postgresql`).
- Linking PRs to issues: add `Closes org/project#issueNumber` in the PR description (e.g., `Closes dbeaver/dbeaver#12345`).
- Keep AI-assisted contributions focused and small, and ensure each change is understood and reviewed by a human contributor.
- AI tools disclosure: if AI tools were used to generate code, mention it in the PR description. Example: *This PR was generated with AI (GitHub Copilot)*.

## Bobr fork: parallel agents

This repository (`01zhas/Bobr`) is a fork that gradually becomes Bobr 1.0: a standalone Rust client without Eclipse, SWT and OSGi. JDBC and vendor drivers stay on the JVM. The Linear project holds the plan; its milestones and "blocked by" links set the order. Several agents (Claude, Codex, others) work on it at the same time. For work in this fork, this section overrides the sections above where they differ.

### Sources of truth

- Linear: who does what, task status, dependencies.
- `docs/bobr/migration.md`: module map, decisions, measurements. It may not exist yet.
- `docs/bobr/ui-style.md`: the look and motion of the client, with exact values.
- `docs/bobr/ui-elements.tsv`: every interface element of DBeaver, its state in the client and its issues.
- Git: code and history.

### Claiming a task

Work only on a Linear issue that you have claimed. One issue has one agent, one branch and one worktree.

1. Pick an issue in `Todo` with no open "blocked by" issue. Take the highest priority, then the lowest number. If Olzhas named an issue, take that one. A blocking issue is closed when it is `Done`, or `In Review` with its required checks passed and a `HANDOFF` comment. It stays open if checks failed or were not run, or if its result is a decision that Olzhas has not made yet.
2. Compare its "Затрагивает" (files touched) list with every issue in `In Progress`. If any file overlaps, pick another issue.
3. Comment on the issue: `CLAIM: <agent> <session link or branch name>`, for example `CLAIM: codex agent/BOBR-12-csv-tests`. All agents may share one Linear account, so the assignee field does not identify you.
4. Wait at least one minute (`sleep 60`), then read the comments again. Two agents can claim within seconds, and each sees only its own claim if it reads too early. The earliest claim that is still active keeps the issue, by comment time. If yours is not the earliest, comment `RELEASE: <agent> <same reference>` and pick another issue. Do not edit files before this check.
5. Move the issue to `In Progress`, then start editing.

A claim ends with `RELEASE`, `HANDOFF`, `TAKEOVER` or `Done`. You may comment `TAKEOVER: <agent> <reference>` only if the claim had no comments for 24 hours and its session is not running, or if Olzhas asks you to.

If you cannot reach Linear, do not choose a task yourself. Work only on the issue that Olzhas named in your prompt, and give Olzhas the comment text to post. If no issue was named, ask for one and change nothing.

### Two lanes

Olzhas decided on 2026-12-22 that work runs in parallel in two lanes, UI and components, and then asked for many agents at once to speed it up. Every issue belongs to exactly one lane:

- **UI**: milestones 8 and 9, and BOBR-105, 107, 125, 126, 129, 132, 134, 137, 169 and 170.
- **Components**: every other issue.

Rules for both lanes:

- Take issues only from your lane and add it to the claim: `CLAIM: claude <reference>, lane: UI` or `lane: components`. The order of issues inside the lane does not change.
- If your lane has no free issue, take a free issue of the other lane that blocks an issue of your lane. If there is none, stop and tell Olzhas what blocks the lane.
- A new issue gets the milestone of its lane. If a UI issue does not fit milestone 8 or 9, start its description with `Направление: UI`; that puts it in the UI lane too.

### Stages

Olzhas split the plan on 2026-12-22: the first demo of the new client supports PostgreSQL (stage 1). Its demo is built. On 2026-12-23 Olzhas opened stage 2: «на 2 этапе я хочу работало ВСЕ кроме поддержка других баз», «много модулей не связано с базами а ядрами. Их переноси. Остальные полностью», «концетрируйся на мак потому что у меня мак и на нем я буду тестить», «Другие базы, Ui 1 в 1 и Windows отложи на 3 этап», and then «Вообще убери вид 1 в 1 потом решим что с UI».

- The stage of an issue is its Linear label: `Этап 1`, `Этап 2`, `Этап 3` or `Этап 4`. Read the labels live; do not keep a copy of the lists.
- Stage 2: every function of DBeaver works in the new client, except support of other databases and what Bobr does not port (next bullet): core modules, import and export, ER diagrams, charts, tasks and backups, the PostgreSQL debugger, sessions and locks, spatial data, Git, extensions, CLI and settings. Modules that are not tied to one database reach the `rust` state in the coverage map, not `partial`. PostgreSQL is the database used for checks.
- Not ported at all, decided by Olzhas on 2026-12-23: what is paid or not needed («все, что не нужно, все, что платно … просто вырезая из функционала, чтобы он даже не был на расте»), and the AI assistant. Do not file or take issues for it, also not for such a function inside a ported module (offers of paid editions, commercial drivers, Eclipse-only plumbing). Do not exclude by yourself anything an ordinary user of the free DBeaver uses: ask Olzhas. The old Java code stays for now.
- Stage 3 is MySQL/MariaDB, SQLite, SQL Server, Oracle, ClickHouse, the generic JDBC module that serves every other database, Windows, and the issues that depend on these. Olzhas chose on 2026-12-23 not to port the other database modules.
- Stage 4 is work Olzhas put off on 2026-12-23 («убери все 5, но оставь на какой-нибудь 4-й этап»): the macOS trackpad and tooltip settings, the SQLite sample database, UI languages other than English and Russian, the PostgreSQL-derived servers inside `ext.postgresql` (Redshift, CockroachDB, TimescaleDB and others), and the tip of the day. Stages 1 to 3 end without it, and no agent takes it until Olzhas opens stage 4. It is put off, not excluded: a whole module has the state `deferred` in the coverage map.
- Closing the issues of a stage does not end it. Stage 2 is over when every one of its modules is `rust`, `excluded` or `deferred` in the coverage map; functions of stage 4 do not keep a module from `rust`. When the last issue of a module closes and a function is still missing, file an issue for it; when nothing is missing and checks exist, set the module to `rust`. What is missing now: `docs/bobr/stage-remainder.md`.
- The 1.0 release and the removal of Eclipse (BOBR-142 to 147) depend on stage 3, come after it and have no stage label.
- Order of work: first defects of the stage 1 demo and free stage 1 issues; then free stage 2 issues: core modules and whatever other issues wait for first, then the functions. Among core modules start with those closest to the `rust` state, then by Linear milestone, priority and number. Take an issue of your lane, or one of the other lane that blocks an issue of your lane. Do not take a stage 3 issue until Olzhas opens stage 3 or names that issue.
- A defect of the stage 1 demo gets the label `Этап 1`. A new issue gets `Этап 2`, or `Этап 3` if it belongs to stage 3. An old DBeaver defect gets `Этап 2` only if the new client has it too; otherwise it gets no stage label and waits unless it blocks a port.
- Look of the client: Olzhas chose it on 2026-12-24: «мне понравились мягкие карточки и графит и чтобы далее UI на это ориентировался и плавность и анимации а не резкие появления». Every change in `rust/crates/bobr-ui` follows `docs/bobr/ui-style.md`: DBeaver's layout, sizes and proportions stay, and only fonts, colours, rounding, shadows and lines are restyled; things appear and change with short, cheap transitions. BOBR-195 (`Этап 2`) moves the existing windows to this look; an issue that adds or changes a window applies it to that window. «DBeaver 1:1» sections in older issues still hold for actions, states, positions and proportions, but not for DBeaver's colours, fonts and square corners, and they need no pixel comparison.
- Elements of the client: Olzhas asked on 2026-12-24 to carry over the interface elements of the current DBeaver «даже если функционал еще не готов и добавить заглушку. Но с обязательством что будет готов». Every element of `docs/bobr/ui-elements.tsv` stands in its DBeaver place. An unfinished function is a stub that names its Linear issue; the stub rules are in `docs/bobr/ui-style.md`. An issue is not ready for `In Review` while the list still has rows with its number that are not `есть` or, for a `ui_issue`, `заглушка`. Update the rows in the commit that changes the interface and run `python3 tools/bobr/ui/elements.py`. What Olzhas excluded gets no stub.
- Olzhas tests on macOS, so macOS is a stage 2 platform (BOBR-209). Cloud sessions build and test on Linux; macOS is built and tested by the GitHub checks, and a macOS check that your change breaks is yours to fix. Say which macOS behaviour was not checked. Checks and fixes for Windows are not acceptance criteria until stage 3 (BOBR-187). Do not remove existing Windows code.
- Olzhas decided on 2026-12-22 that the native client runs JDBC in a separate local JVM process (BOBR-68, decision 15 in `docs/bobr/migration.md`), so BOBR-82 and 98 no longer wait for that decision.
- A progress report to Olzhas starts with modules, not issues. It gives stage 2 first: modules ported of the stage 2 modules, then issues done (`Done` or `In Review`) of the `Этап 2` issues; canceled issues are not counted. Then the same numbers of stage 1 while any of its issues is open. A stage module is a `bundle` row of `tools/bobr/coverage/map.tsv` that names an issue with the stage label; `excluded` and `deferred` rows are not counted. Give their total and how many are ported. For stage 2 a module is needed whole when all its issues, apart from BOBR-142 and 143, are labelled `Этап 1` or `Этап 2`; otherwise stage 2 needs only part of it. Give both counts too.

### Parallel agents

- At most six agents work on migration issues at the same time, both lanes together. Several of them may work in the UI lane, each in its own module of `bobr-ui`; the coordinator chooses the split between the lanes. An agent that only plans or edits these rules is not counted. A waiting agent (usage limit, question to Olzhas) still counts. Agents that Olzhas starts himself, such as Codex, count too.
- There are two schedules, one per lane. A scheduled run first counts the working threads and other agents that do migration issues, in both lanes. If there are six, it changes nothing and ends. This is how a finished or stopped agent gets replaced; do not add schedules.
- A thread may reserve a chain of dependent issues. It names the chain in every claim: `lane: components, chain: BOBR-60 → 79 → 66`. While that thread is working, other agents do not take any issue of the chain. When the thread has finished or stopped, the rest of the chain is free.
- Chains reserved in the UI lane on 2026-12-22, during stage 1: BOBR-101 → 103 → 118; BOBR-116 → 165 → 128; BOBR-104 → 122; BOBR-107 → 127. The claim comments in Linear say who holds a chain now.
- While the next issue of a chain is blocked, and after the chain is done, the thread takes another free issue of its lane that is not in another chain.

### Shared files

- These files do not count as an overlap between any two agents: `docs/bobr/migration.md`, `rust/README.md`, `rust/Cargo.toml`, `rust/Cargo.lock`, `rust/deny.toml`, `tools/bobr/coverage/map.tsv`, `docs/bobr/ui-elements.tsv`, `rust/crates/bobr-ffi/BRIDGE.md`, the `src/lib.rs` of each Rust crate, and in `rust/crates/bobr-ui` its `Cargo.toml`, `Cargo.lock`, `README.md`, `locales/en.yml`, `locales/ru.yml` and `src/theme/theme.json`. The lines that mount a module into the main window do not count either, once that window is on `devel`. Any other shared file is still an overlap.
- Put new code in its own module or crate, so that a `lib.rs` needs only the lines that declare or export it. Do not reorder or reformat the rest.
- Change only the lines your issue needs, just before you push, on top of a fresh `origin/devel`. On a conflict or a rejected push keep the other agents' lines, regenerate `Cargo.lock` with Cargo, repeat the affected checks and push again.
- In `docs/bobr/migration.md` add your own decision and table lines. Take the next free decision number at push time. Do not rewrite another agent's lines, including the next task that another lane or chain recorded.

### Working skills

Olzhas wants every agent in this fork to work with three skills. Read them after you claim a task and before you edit:

| Skill | Use it for |
| --- | --- |
| `.agents/skills/caveman/SKILL.md` | Chat replies and progress notes: answer first, no filler |
| `.agents/skills/ponytail/SKILL.md` | Every code change: the smallest complete change, level `full` |
| `.agents/skills/rust-anything/SKILL.md` and its `languages/java.md` | Rust ports: record the original's behavior first, one unit at a time, the Java traps, never loosen a check to make it pass |

If your tool cannot load skills, open these files and follow them as plain instructions. If a file is missing, continue by this document and say so in `HANDOFF`. Do not fetch another version: the copies are pinned in `.agents/skills/THIRD_PARTY.md`. Do not install the skills' hooks, plugins or MCP servers.

Olzhas's instructions come first, then this document, then the skills. Known conflicts are settled like this:

- Caveman: write to Olzhas in Russian, in sentences that are clear on the first read. Linear comments, `HANDOFF`, commits, code comments and documents stay in normal prose. Never shorten away failed or skipped checks.
- Ponytail: "one small test" does not replace the tests, measurements and checks that the issue or the migration brief requires. License headers, `@NotNull`/`@Nullable` and NLS rules above still apply.
- `rust-anything` asks for the user's approval of each plan and unit. Here a claimed Linear issue is that approval. Its `--accept-*`, `--force` and tolerance options, accepted differences and dropped cases still need Olzhas's decision.
- `rust-anything` keeps plans and claims in `rust/MAP.md`. Here they stay in Linear and `docs/bobr/migration.md`.
- The `rust-anything` CLI is optional. It bridges Java through JNI, while this fork uses the Java FFM API first, so do not commit its generated bridge or run `enable`, `app` or `app lift` on this repository. You may use it outside the repository, for example `analyze`, or `record` on a copy of one class. Install only the pinned version: `cargo install rust-anything --version 6.3.0 --locked`. Its verdict does not replace the tests of this repository.
- Delegated reviews and extra agents that a skill suggests are not required.

### Isolation

- Never edit in a checkout that another agent uses. Create a worktree from `devel` next to the repositories from `project.deps`: `git worktree add ../Bobr-<ISSUE> -b agent/<ISSUE>-<slug> devel`. If your environment already gives you a separate clone or a fixed branch name, use that.
- Do not touch branches, worktrees, stashes or uncommitted changes that you did not create.
- Build with `package` or `verify`, not `install`: agents on one machine share `~/.m2`.
- Edit only the files listed in your issue. If you need another file, check for overlap again and add it to the issue first.
- `AGENTS.md`, `docs/bobr/migration.md`, root and aggregate POMs, CI workflows and shared Rust manifests are common conflict points. Edit them only if your issue lists them, and do not reformat them.

### Scope and publishing

- One issue is one independently revertible change. Put extra findings in a new `Backlog` issue. Fix existing DBeaver bugs separately from Rust ports.
- A missing speed gain does not stop a Rust port: Olzhas decided this on 2026-12-22. Measure and record the result, also when Rust is slower, then finish the port. Ignore older issue texts that reject a candidate below a speed threshold. Matching results, passing tests and a working rollback stay required.
- Memory is the main gain: Olzhas decided this on 2026-12-22 and counts a 10% cut as a big win. Every port and every benchmark measures RAM together with speed: the whole process with native memory (RSS or PSS and the peak), not only the Java heap. Record both results, also when Rust uses more. 10% is a goal, not a threshold that stops a port.
- Every progress report to Olzhas gives the approximate change of the whole application against the original DBeaver, in percent, for speed and for RAM. Take it from a measurement of the whole application and name its commit. Do not add up or pass off gains of single functions as the whole. If it is not measured yet, or the difference is within the noise, say so.
- Until the switch to the native client is accepted, Java stays the default, and the standard build must work without Cargo and without the native library, unless the issue records Olzhas's decision to change that.
- Do not push, open pull requests, merge or change remotes unless Olzhas asks for it. Never open pull requests to `dbeaver/dbeaver`.
- Branches and commits use the Linear issue ID (`BOBR-12 Add CSV export tests`), not the `dbeaver/repo#issueNumber` format.
- Rust never receives a JDBC `Connection` or a `ResultSet`, unless the issue records Olzhas's decision to change that. JDBC of the native client runs in a separate local JVM process (decision 15); the existing Java client keeps JDBC in its own process.
- Only the new native client may handle connection passwords in Rust: it takes them from the login form or the OS credential store and passes them to the driver. They never go into files or logs. Rust code called from the existing Java client gets no passwords.
- Do not put passwords, connection strings or data from real databases in Linear, commits or logs.

### Finishing or handing off

Comment `HANDOFF: <agent> <reference>` with the base SHA, the branch or patch location, commands run and their results, checks not run, and the next step.

- Work complete: move the issue to `In Review`. Only Olzhas's acceptance moves it to `Done`. Work that depends on it may start before that. If Olzhas rejects it, redo the dependent work too.
- Work incomplete: move the issue back to `Todo`.
