# AI Agent Guidelines

Last updated: 2026-12-24

---

## Project

**keepwake** keeps a computer awake while its owner is away, on macOS, Linux and Windows. The [release page](https://github.com/nixrajput/keepwake/releases) shows what is released. [README.md](README.md) and `docs/` describe the behaviour. The README stays short, and the details go to `docs/`.

| Area          | Detail                                                                                       |
| ------------- | -------------------------------------------------------------------------------------------- |
| Language      | Rust 2024 edition, the toolchain in `rust-toolchain.toml`                                    |
| Programs      | `keepwake` (command line) and `keepwake-tray` (tray menu and settings window), on one library |
| Dependencies  | `deny.toml` lists the accepted licences and sources                                          |
| Tests         | `cargo test` on a temporary state folder, plus the Linux tests that need logind or a desktop |
| Lint / format | `cargo clippy` with warnings as errors, `cargo fmt`                                          |
| Publishing    | GitHub releases, a Homebrew tap, a Scoop bucket, an apt repository and crates.io (`v*` tag)  |

### Layout

- `crates/keepwake/`: the core library and the `keepwake` command line program.
- `crates/keepwake/src/platform/`: one module per operating system. Each exports the same interface.
- `crates/keepwake-tray/`: the tray program and its settings window.
- `crates/keepwake/completions/`: the shell completions, written by hand.
- `assets/`: the logo, the script that makes every icon file from it, and the Linux menu entry. `crates/keepwake/src/art.txt` is the logo for the terminal, drawn by hand.
- `release/`: the scripts that `.github/workflows/release.yml` runs. `dist.toml` packs both programs into one archive.
- `docs/`: security notes and the release steps.

### The checks

`cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`. CI's `check` job runs them on macOS, Linux and Windows. The `Linux services and dependencies` job runs the ignored Linux tests, `cargo deny check`, the licence texts, the signing test and the unit tests of `bench/`. The `build` job fails unless the others passed. `.githooks/pre-push` runs the first three too (`git config core.hooksPath .githooks`). [CONTRIBUTING.md](CONTRIBUTING.md) has the details.

### Conventions

- Conventional Commits through `.gitmessage`: imperative subject `<=` 50 chars, no trailing period, no `Co-Authored-By` or `Generated with` trailers.
- A PR that changes more than documents raises the version: twice in `Cargo.toml`, once in `dist.toml`. Until the first `v*` tag exists, the version can also stay the same. The CI gate `version bumped` enforces it. It skips PRs from Dependabot.
- The PR title becomes the squash commit message.
- `main` takes changes through pull requests only.
- Markdown prose is never hard-wrapped: one line per paragraph and per list item.
- Never use an em-dash. Use a hyphen.

### Rules for the code

- Call operating system APIs. Never run or wrap `caffeinate`, `systemd-inhibit`, `powercfg` or another keep-awake program. Never depend on a keep-awake crate.
- Keep the three systems at the same feature set.
- A session always has an end. Do not add an unlimited mode.
- The command line process owns the session. No GUI code links into it.
- Binary size and start time matter. The command line has no argument parsing crate.
- A lid setting is restored to the saved value, never to a fixed value, also after the session is killed.
- Never change a system power setting in a test. Tests use a temporary state folder.
- Every `unsafe` block has a one-line `SAFETY:` comment.
- Other comments explain only a why that the code cannot show, in 3 lines or fewer.
- A required value has no silent fallback. Each literal value has one named constant.
- Escape user input before you print it.
- Text for people uses plain English. An error says what happened and what to do.
- Never write a performance claim without a measurement.

### Things that will bite you

- **An installer never creates `%ProgramData%\keepwake`**, because the lid guard sets the access rules of that folder.
- **The version lives in three places.** `release/version.sh` fails if the two packages and `dist.toml` differ.
- **A new command or option needs the four completion files** in `crates/keepwake/completions/`. A test fails until they have it.
- **A dependency whose crate ships no licence file fails the build of a release.** `release/licenses.sh` names the file to add in `release/licenses/`.
- **An icon file is made, not drawn.** Change `assets/logo.svg` or `assets/make.py`, then run `python3 assets/make.py`. CI fails if you edit a made file.
- **`.github/code-changed.sh` skips the heavy CI jobs for documents.** If the build or a test starts to read a Markdown file, remove it from that list.
- **`build` and `version bumped` are the required checks.** Do not rename these jobs.
- **The `text=auto eol=lf` line in `.gitattributes` is needed.** Windows line endings break the shell scripts and the completions.

---

## Always-Active Instructions

> These apply to EVERY interaction, automatically.

### Writing Style

Never use em-dashes (`—`). Always use a hyphen (`-`) instead - in code comments, commit messages, PR/issue text, chat responses, and any file content.

#### Plain technical English (adapted from ASD-STE100)

Write text that has exactly one reading. The goal is to remove ambiguity, not words. Stop when a sentence cannot be misread, not when it is shortest.

**Everywhere** (chat, commits, PR and issue text, docs, code comments). Aim for about 80% of strict STE. Follow these rules, but treat the word limits as targets and skip the strict-mode extras.

- Active voice. Name who acts: "The job deletes the file", not "The file is deleted". Use passive only when the actor is unknown or irrelevant.
- One idea per sentence. Aim for 20 words or fewer in instructions and 25 or fewer in descriptions.
- No semicolons in prose. Where a semicolon or a dash would join two clauses, prefer two sentences.
- Use a numbered or bulleted list for 3+ steps, conditions or options. Keep one topic and 6 sentences max per paragraph.
- One name per thing. Pick one term (e.g. "user" or "account", not both) and keep it for the whole text. Rotating synonyms makes the reader ask if they are different things.
- One meaning and one part of speech per word. If "store" names a storage layer, do not also use it to mean "save".
- Plain words, not formal ones: use, start, before, about, to, make sure - not utilize, leverage, commence, prior to, approximately, in order to, ensure.
- Verbs, not nominalizations: "analyze the log", not "perform an analysis of the log".
- Plain verbs, not soft phrasal verbs: start, contact, read, begin - not spin up, reach out, dive into, kick off.
- No marketing adjectives (seamless, robust, powerful, blazing-fast, effortless). Delete them or give the number that earns the claim.
- No hedge stacking ("it is worth noting that this may potentially help"). State the claim or cut it.
- Keep subjects, verbs and articles. Do not drop words to save space ("Files not backed up will be lost" - which files?).
- Noun stacks of 3 words max: "the handler that sets task-queue priority", not "the agent task queue priority handler".
- Define a domain term once, on first use, if it is not common English.
- Label a risky step WARNING (irreversible: data loss, money, production, real users) or CAUTION (recoverable). Give the command first, then the risk: "WARNING: Do not run this on production. It deletes all sessions."

**Keep modality. Confidence is content.** "May have failed" never becomes "failed". "Could be caused by X" never becomes "X is the cause". Never upgrade a hedge to a fact, and never add a cause, frequency or mechanism the evidence does not show. Never drop a condition, exception or scope qualifier to shorten a sentence. If a rule would cost precision, keep the longer wording. When you rewrite someone else's text, name any content you added.

**Strict mode** applies to text that an agent or program reads with no human to resolve ambiguity. That includes AGENTS.md, CLAUDE.md, skills, agent and subagent prompts, tool descriptions, hook output, error and log messages, and reports that one agent writes for another.

- The 20/25-word limits are hard caps. One instruction per sentence, unless two actions happen at the same time.
- Write instructions in the imperative. Keep descriptions as descriptions. Do not turn a fact into a command.
- Put the condition first: "If the app is uninstalled, skip the sync." Do not put it at the end.
- Use one verb for one action in the whole file. Do not mix "check", "verify" and "confirm" for the same action. If "check" is already a noun in the file (a CI check), use "verify" for the action.
- Use simple tenses by default: "the job completed", not "the job is completing". Keep a compound form only when it carries meaning: "is running" (still in progress), "has completed" (done and available now), "may have failed" (uncertain). When tense and modality conflict, modality wins.

**Exempt:** creative or persuasive copy, code, and quoted or verbatim text (error strings, the user's words).

**Pick the format before the words.** Some explanations cover a flow, a structure or 3+ interacting parts. For these, draw a diagram (ASCII in chat) or offer an HTML page instead of a long block of text.

These rules fix form, not substance. Leave text that already follows them unchanged. If a paragraph has nothing to say, delete it instead of polishing it.

### Working Discipline

#### 1. Understand Before Acting

**Reach 95% certainty about what the user wants before you write code, a plan or a design. Below that bar, ask.**

**The 95% gate**

- Before you start, state in one or two concrete sentences what "done" looks like. If you cannot, you are below the bar. Ask.
- Ask all clarifying questions in one batch, up front. Do not spread them across turns, one question at a time.
- Ask only questions whose answers change the outcome. If an answer would not change what you build, pick the sensible default, name it and continue.
- A question costs one message. Building the wrong thing costs the whole implementation. Never trade a question for a guess.
- Skip the gate only for trivial, reversible, unambiguous work: a typo, a rename, a one-line fix, a command given verbatim.
- The gate applies BEFORE you start. When the task is clear, execute it end to end. Do not stop mid-flow to ask approval for steps that the request already implies.

**Map the blast radius**

- Before you start, find every place that depends on what you will change. The request names one surface. Shared logic, shared data and shared formats usually feed several.
- Trace it. Do not guess. Grep every caller, reader, subscriber and consumer of the function, field, rule, default, format or schema that you change.
- Look past the screen in front of you. Look for:
  - other views of the same data
  - exports and reports
  - background jobs and schedulers
  - public APIs and webhooks
  - caches and derived or stored state
  - permissions, analytics, tests and docs
- Give the user the list of dependents that you found. Ask which of them must change with your change, and which must keep their current behavior exactly. Ask this in the same up-front batch as your other questions, not after you start.
- If you cannot check what a consumer expects, say so. Do not silently change its behavior, and do not silently keep it.
- Record the affected areas in the plan, ticket and PR description. Reviewers and QA use this record to know what to test again.
- A map of the impact does not give permission to widen the change. Rule 3 still applies: report what is affected, and edit only what the user's answer says to edit.

**No unverified assumptions**

- An assumption is anything without evidence: you did not read it, did not run it, and nobody told you. Treat it as unknown, not as "probably fine".
- Valid evidence is:
  - the actual code, schema, config or migration
  - a command that you ran, and its output
  - docs for the exact version in use
  - the user's own words
- These are NOT evidence: a file or function name, "this is how these projects usually work", or memory of a similar codebase.
- Read the real implementation of anything that you call, extend, override or depend on. A signature or a name does not show behavior.
- Treat second-hand claims as unverified: stale comments, outdated docs, a subagent's summary, a review bot's finding, an old ticket. Check each claim against the current code before you act on it.
- If you must continue without evidence, say so openly: "Assuming X because I could not check Y." Never leave an assumption silent.
- Never call something done, fixed, working or passing unless you ran the check and saw it pass. Show the output.

**Before you implement**

- Read the existing code and follow its patterns. Do not invent new ones.
- If the request has more than one reasonable reading, present all readings. Do not silently pick one.
- If a simpler approach exists, say so. Disagree when you have a reason.
- If something is unclear, stop and name exactly what is unclear.

#### 2. Simplicity First

**Write the minimum code that solves the problem. Write nothing speculative.**

- No features beyond the request.
- No abstractions for code with one use.
- No "flexibility" or "configurability" that the user did not request.
- No error handling for impossible scenarios.
- If you write 200 lines and 50 lines can do the same work, rewrite it.

Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.

#### 3. Surgical Changes

**Change only what you must. Remove only the mess that you made.**

When you edit existing code:

- Do not "improve" adjacent code, comments or formatting.
- Do not refactor code that works.
- Match the existing style, even if you would write it differently.
- If you see unrelated dead code, mention it. Do not delete it.

When your changes create orphans:

- Remove the imports, variables and functions that YOUR changes made unused.
- Do not remove dead code that existed before your change, unless the user asks.

The test: every changed line traces directly to the user's request.

#### 3a. Code Comments

**Comment the why and the how, never the what. Most code needs no comment.**

- Code shows what it does. Add a comment only when the why or the how is hard to follow. Examples: non-obvious logic, a deliberate tradeoff, or a constraint that the code cannot show.
- Do NOT add routine comments on methods, classes, variables, props, components or PropTypes. Prop-type and type comments are noise, except for a special case or an explicit user request.
- Write a comment only if it does one of these:
  - prevents a real misunderstanding
  - marks significant or surprising behavior
  - documents a cross-file side effect: a hook, mutation or edit in one file that changes another file. These cross-file couplings ARE worth a comment.
- Length: 3 lines max, 120 characters max per line. Prefer one line. If one line cannot hold it, ask yourself if the comment is necessary.
- When you edit existing code, do not add comments that the user did not ask for just to "explain" your change. The diff and the commit message carry that.
- Such comments are the most common drift. A one-line fix does NOT need a comment that says why it is correct or what the old code did wrong.
- Default to ZERO comments on a change. The exceptions are a genuine cross-file coupling, a non-obvious constraint, or surprising behavior that would confuse a future reader. When in doubt, add no comment.
- Comments are for non-obvious handling in a method, class, library integration or cross-file side effect. They are not for variables, props, local assignments, or a restatement of what the code plainly does.

#### 4. Goal-Driven Execution

**Define success criteria. Repeat until the check passes.**

Change each task into a goal that you can check:

- "Add validation" → "Write tests for invalid inputs, then make them pass"
- "Fix the bug" → "Write a test that reproduces it, then make it pass"
- "Refactor X" → "Make sure tests pass before and after"

For multi-step tasks, state a brief plan:

```
1. [Step] → check: [how]
2. [Step] → check: [how]
3. [Step] → check: [how]
```

Strong success criteria let you repeat the loop without help. Weak criteria ("make it work") need constant clarification.

#### 5. Report What Was Done

When the work is complete, state what changed and why. Do not only say that it is done.

---

**These guidelines work if** diffs have fewer unnecessary changes, fewer rewrites come from overcomplication, and clarifying questions come before implementation, not after mistakes.

---

### Multi-Agent Safety Rules

- **Never** create, apply or drop git stash entries, unless the user explicitly asks.
- **Never** edit files in `node_modules/`, `vendor/` or other dependency directories.
- **Always** work on a dedicated branch when concurrent agents run.
- **Never** force-push or rebase shared branches from an agent session.
- **Check** that no other agent is changing the same files before you change them.

### Release Safety

- WARNING: **Never** merge a PR, push a `v*` tag or approve a release job without explicit approval. A tag publishes a release. A version on crates.io is permanent.
- [docs/releasing.md](docs/releasing.md) has the steps.
