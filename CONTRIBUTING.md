# Contributing to keepwake

Thanks for your interest in contributing. keepwake keeps a computer awake on macOS, Linux and Windows, and reports from real computers, above all about lids and sleep, are very welcome.

## Code of Conduct

Please review and adhere to our [Code of Conduct](https://github.com/nixrajput/.github/blob/main/CODE_OF_CONDUCT.md). We expect all contributors to be respectful, considerate, and inclusive when interacting with the project and its community.

## Getting set up

Install the [prerequisites](docs/install.md#build-from-source). `rust-toolchain.toml` selects the version of Rust.

```sh
git clone https://github.com/nixrajput/keepwake.git
cd keepwake
git config core.hooksPath .githooks
git config commit.template .gitmessage
cargo test
```

Run the two `git config` commands once per clone. The first one adds a hook that refuses a push to `main` and runs the checks before each push. To bypass the hook in an emergency, use `git push --no-verify`.

## The checks

Every one of these must pass before a PR can merge. CI runs them on macOS, Linux and Windows, and `cargo deny` on Linux. To install it, run `cargo install cargo-deny --version 0.22.3 --locked`:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo deny check
```

Every icon file comes from `assets/logo.svg` and the drawing in `assets/make.py`. If you change one of them, make the files again. You need Python, `rsvg-convert` and ImageMagick. CI fails if a file is out of date. The second command only checks the files, and it needs only Python:

```sh
python3 assets/make.py
python3 assets/make.py --check
```

One macOS test opens a real window for about 2 seconds, so `cargo test` leaves it out and CI runs it by name. To run it yourself:

```sh
cargo test -p keepwake-tray --test window -- --ignored
```

CI also runs the Linux tests that need logind or a desktop service, and it runs the tray with a fake panel. To run them yourself on Linux, you need Docker and jq:

```sh
cargo build
program=$(cargo test -p keepwake --lib --no-run --message-format=json | jq -r 'select(.executable != null).executable')
bash .github/linux-services/run.sh "$program" target/debug
```

CI also tests the scripts in `release/`. If you change one, run these. They need jq, Python 3 and OpenSSL 3.5 or newer. The `openssl` of macOS is too old, so run `brew install openssl@3.5` and put `$(brew --prefix openssl@3.5)/bin` first in your `PATH`:

```sh
bash release/test-ignore.sh
bash release/test-version.sh
bash release/test-sign.sh
```

These two need Debian or Ubuntu, with a C compiler, `apt-utils` and `gpg`:

```sh
bash release/test-deb.sh
bash release/test-apt.sh
```

CI also runs the unit tests of `bench/` on Linux. If you change that folder, run them. They need Python 3.14 or newer and a C compiler, and on Linux also libsystemd:

```sh
python3 -m unittest discover bench
```

To catch a compile error for another system before you push:

```sh
cargo check --target x86_64-unknown-linux-gnu
cargo check --target x86_64-pc-windows-msvc
```

A pull request that changes only documents skips the three test systems and the Linux job. `build` still reports.

## Workflow

1. **Fork and branch.** Branch off `main` with a descriptive name (`feat/battery-limit`, `fix/linux-lid`). Do not push to `main`.
2. **Write the test first.** Every feature and bugfix lands with a test. Bugs get a test that reproduces them before the fix. A test must not change a system power setting, and it uses a temporary state folder, never the real one.
3. **Keep the diff surgical.** Every changed line should trace to the change you are making. No drive-by refactors, no speculative abstractions.
4. **Bump the version.** A PR that changes more than documents raises it: twice in `Cargo.toml`, once in `dist.toml`. Then run `cargo check` to update `Cargo.lock`. Until the first release, the version can also stay the same. CI enforces it (`version bumped`), but skips PRs from Dependabot.
5. **Update the docs.** Add a `CHANGELOG.md` line for each change that a user can see, and change the README and `docs/` in the same PR.
6. **Open the PR.** Fill in the template. The PR title becomes the squash commit message on merge, so write it in Conventional Commit form (`feat: add a battery limit`) and keep it under ~50 characters.

## Conventions

- **Commits:** follow `.gitmessage` (`feat:`, `fix:`, `docs:`, `chore:`, `ci:`, `test:`, `refactor:`, `build:`, `perf:`), imperative subject, no trailing period.
- **Code:** [AGENTS.md](AGENTS.md) lists the rules for the code.
- **Completions:** if you add a command or an option, add it to the four files in `crates/keepwake/completions/`. A test fails until you do.
- **Dependencies:** do not add one for a few lines of code. Every dependency needs a licence that `deny.toml` accepts, and its text. If the crate ships no licence file, `release/licenses.sh` fails and names the file to add in `release/licenses/`.
- **Actions:** pin a GitHub Action to a full commit SHA, with its version in a comment.
- **Claims:** do not write a performance claim without a measurement and its raw data.
- **Releases:** [docs/releasing.md](docs/releasing.md) describes a release.

## Reporting issues

Bugs and feature requests go to [Issues](https://github.com/nixrajput/keepwake/issues) - the templates ask for the system, the version and the command, which is usually enough to act on. Security issues follow [SECURITY.md](SECURITY.md) instead - never a public issue.

## Thank you

Every issue, repro, and PR makes this project more useful. Thanks for taking the time.
