# Releasing keepwake

A tag `vX.Y.Z` on `main` starts [release.yml](../.github/workflows/release.yml). It tests, builds, signs and publishes.

```text
verify -> tokens, test, crates-verify, 5 builds, sbom -> package -> sign -> attest -> release -> homebrew, scoop, crates
```

| Job | Secret or right |
| --- | --- |
| `tokens` | the two package tokens, environment `release-packages`, waits for approval |
| `sign` | `KEEPWAKE_SIGNING_KEY`, environment `release-signing`, waits for approval |
| `attest` | OpenID token, to write attestations |
| `release` | may write to this repo, environment `github-release`, waits for approval |
| `homebrew` | `HOMEBREW_TAP_GITHUB_TOKEN`, environment `release-packages`, waits for approval |
| `scoop` | `SCOOP_TAP_GITHUB_TOKEN`, environment `release-packages`, waits for approval |
| `crates` | OpenID token, environment `crates-io`, waits for approval. crates.io returns a token that lasts minutes |
| all others | read this repo, no secret |

Each job takes the files of an earlier job by id and digest. There is one build job per target, and the job `package` accepts only the one archive that belongs to it. So a build of one target cannot change the archive of another.

## Who can publish

WARNING: A tag runs the `release.yml` of its own commit. The checks and the approvals in that file find mistakes. A person who can push a tag can push a changed file without them.

| Setting | What it does |
| --- | --- |
| Ruleset for all tags | Only an administrator can create, change or delete a tag. |
| Environments with a reviewer | The signing key, the package tokens and the crates.io token are given out only after an approval. |
| Immutable releases | Nobody can change the files or the tag of a published release. |
| Trusted publishing only | crates.io accepts new versions only from this workflow and its environment. |

What this means if a token is stolen:

- **A token of a CI job:** it cannot create a tag or approve anything. The approvals guard the signing, the GitHub release and the package channels.
- **A token of the owner:** the approvals do not protect the GitHub release. The token passes the ruleset as administrator. It can publish a GitHub release with its own files, also with a valid GitHub attestation. The false release has no valid `SHA512SUMS.sig`, if the user checks it with a copy of the public key from before the theft.
- **A token of the owner that can also approve** (a classic token with the `repo` scope, or a fine-grained one with "Deployments: write"): nothing of the release survives. It can approve a changed workflow, and that workflow can use the signing key or send it away. If this happens, treat the signing key as leaked.

So use a [narrow token for daily work](#a-narrow-token-for-daily-work), and rotate the key and all tokens. Rotation limits how long a stolen secret works. It does not stop its use before that. Approve only a run that you started. Read the commit of the tag before you approve.

## Set up once

1. Make the first signing key, as below. Commit the public key.
2. Add a ruleset for all tags that restricts creation, update and deletion. Only the administrator role may bypass it.
3. Turn on "Enable release immutability" in the settings of the repo.
4. Create `nixrajput/homebrew-keepwake` and `nixrajput/scoop-keepwake`, public, each with a README.
5. Create the environments `release-signing`, `github-release`, `release-packages` and `crates-io`. For each one:
   - Limit it to tags that match `v*`.
   - Add yourself as a required reviewer.
   - Turn off "Allow administrators to bypass configured protection rules".
6. Store the private key in `release-signing`, as below.
7. Make the two package tokens, as in [Tokens](#tokens). Store them in `release-packages`.
8. Publish both packages to crates.io by hand once. Then, for each package:
   - Add a trusted publisher: this repo, workflow `release.yml`, environment `crates-io`.
   - Turn on "Require trusted publishing for all new versions".

## Tokens

| Token | Exact permission | Longest life | Where |
| --- | --- | --- | --- |
| `HOMEBREW_TAP_GITHUB_TOKEN` | fine-grained, only `nixrajput/homebrew-keepwake`, "Contents: read and write" | 90 days | environment `release-packages` |
| `SCOOP_TAP_GITHUB_TOKEN` | fine-grained, only `nixrajput/scoop-keepwake`, "Contents: read and write" | 90 days | environment `release-packages` |
| `GITHUB_TOKEN` | each job in `release.yml` names its own rights | one job | GitHub makes it |
| crates.io | trusted publishing, nothing is stored | 30 minutes | crates.io makes it |

GitHub adds "Metadata: read" to each fine-grained token. Give nothing else.

The job `tokens` runs before anything is published. It fails if a token is missing, expired, valid for more than 90 days, not fine-grained, or not able to push. It warns in the last 14 days.

To replace a token:

1. Make a new one at <https://github.com/settings/personal-access-tokens/new> with an expiry of 90 days or less.
2. Run `gh secret set <name> --env release-packages --repo nixrajput/keepwake` and paste it.
3. Delete the old one at <https://github.com/settings/personal-access-tokens>.

### A narrow token for daily work

The normal login of `gh` has the `repo` scope. A thief who has that token can approve a release job, so the thief can sign. Use a fine-grained token every day, and the full login only for the setup.

1. Make a fine-grained token: only `nixrajput/keepwake`, 90 days or less, with "Contents", "Issues" and "Pull requests" as read and write, and "Actions" and "Commit statuses" as read. Do not give it "Administration", "Deployments", "Environments", "Secrets" or "Workflows".
2. Run `gh auth logout`, then `gh auth login --with-token`, paste the token and press Ctrl+D. `gh` then keeps it in the keychain.
3. Approve releases in the browser. That needs no token.
4. For the setup, log in to a separate folder, and log out after it:

   ```sh
   export GH_CONFIG_DIR="$(mktemp -d)"
   gh auth login --web
   # the setup commands
   gh auth logout
   unset GH_CONFIG_DIR
   ```

   A logout does not end the token. Revoke "GitHub CLI" at <https://github.com/settings/applications>. This also ends every other login of `gh` that uses the browser.

With the narrow token, `gh` can no longer:

- approve a job, or change secrets, environments, rulesets and settings
- start a workflow, for example the rehearsal. Use the "Run workflow" button in the browser
- push a change of a file in `.github/workflows` over HTTPS
- show all check results of a pull request, because these tokens have no permission for checks
- reach any other repo or organisation, or create a repo or a gist. Each other owner needs its own token

A token with "Contents: write" can still publish an unsigned GitHub release. An SSH key is not limited by any of this. It can push to every repo of the account, so protect it with a passphrase or a hardware key.

## The signing key

Each key signs for 12 months at most. `release/keys/` holds one public key per period:

| File | Content |
| --- | --- |
| `<start>.pub.pem` | the public key, with its start and expiry date in the first lines |
| `<start>_2.pub.pem` | a key that replaces a leaked one on the same day, then `_3`, up to `_9` |
| `<name>.pub.pem.sig` | the signature of the key before it, over the whole file with its dates |
| `leaked` | the names of leaked keys, one per line |

The name of a key is its file name without `.pub.pem`, for example `2027-01-15` or `2027-01-15_2`.

The newest valid key signs. A release warns when that key is 10 months old, and stops when it is 12 months old. Never delete a public key, because old releases need it.

`release/new-key.sh` makes a key on macOS. The private key goes only to the clipboard. CAUTION: turn off a clipboard manager first. Never make a key in CI.

The `openssl` of macOS cannot make these keys. In each new terminal, run this before the commands below:

```sh
brew install openssl@3.5
export PATH="$(brew --prefix openssl@3.5)/bin:$PATH"
```

### Make the first key

```sh
bash release/new-key.sh </dev/null | pbcopy
```

Paste the private key into a password manager and save it. Then clear the clipboard with `pbcopy </dev/null`. Commit `release/keys/`.

### Store the private key

Do this after the environment `release-signing` exists. Copy the private key from the password manager. The second command must print nothing. It compares the key with the newest public key.

```sh
pbpaste | openssl pkey -pubout | diff - <(tail -n +4 "$(LC_ALL=C ls release/keys/*.pub.pem | tail -n 1)")
pbpaste | gh secret set KEEPWAKE_SIGNING_KEY --env release-signing --repo nixrajput/keepwake
pbcopy </dev/null
```

### Change the signing key

Do this once a year, in month 10 or 11.

1. Copy the old private key from the password manager.
2. Run `pbpaste | bash release/new-key.sh | pbcopy`. It signs the new public key with the old key.
3. Save the new private key in the password manager. Clear the clipboard.
4. Merge `release/keys/` in a pull request.
5. [Store the new private key](#store-the-private-key). Between steps 4 and 5, a release stops at the job `sign`.
6. After the next release worked, delete the old private key from the password manager. Nobody needs it again.

### If the signing key leaked

1. Find the name of the leaked key in `release/keys/`. If it is the newest key, delete the secret: `gh secret delete KEEPWAKE_SIGNING_KEY --env release-signing --repo nixrajput/keepwake`.
2. Revoke every token at <https://github.com/settings/tokens> and <https://github.com/settings/applications>. Check the SSH keys at <https://github.com/settings/keys>, and end other sessions at <https://github.com/settings/sessions>.
3. Check all releases, tags and package versions for one that you did not make.
4. Run `bash release/new-key.sh --leaked <name> </dev/null | pbcopy`. It marks that key as leaked.
   - If it is the newest key, the script also makes a new one, also on the day that the leaked key was made. The leaked key does not sign the new one, because a thief could do the same. Save the new private key.
   - If a newer key exists, the script makes no key, and the clipboard is empty. The newer key continues to sign. If it leaked too, run the command again with its name.
5. Merge `release/keys/`. If you made a new key, [store it](#store-the-private-key).
6. Publish a security advisory. Name the leaked key, the day of the leak, and the SHA-256 of the newest public key file. Publish the same text in a place outside GitHub.
7. Make a new release. A signature of the leaked key proves nothing any more, also for old releases.

## Each release

1. In a pull request, set the new version in `Cargo.toml` (twice) and in `dist.toml`. Run `cargo check` to update `Cargo.lock`.
2. In the same pull request, rename the section `[Unreleased]` in `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD`.
3. After the merge, rehearse: `gh workflow run release.yml`. It builds every file and publishes nothing.
4. Tag the merge commit and push the tag:

   ```sh
   git switch main && git pull
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

5. On the page of the run, approve `tokens`, `sign`, `release`, then `homebrew`, `scoop` and `crates`. If `tokens` fails, replace the token that it names and run the failed job again.
6. Verify one file as [security.md](security.md#verify-a-release) says. Then install with each package manager once.

WARNING: A version on crates.io is permanent. You can yank it, but you cannot replace it.

## The Debian package

The job `package` runs `release/deb.sh` for the two Linux archives. It makes `keepwake_amd64.deb` and `keepwake_arm64.deb` from the programs in them. The names hold no version, so the commands in the README always get the latest release.

- **Oldest systems:** the script reads the needed glibc from the programs. The build runner has glibc 2.35, so the package installs on Ubuntu 22.04, Debian 12 and newer. If you change the runner, correct the README.
- **Libraries:** the script fails if a program needs a library that it does not know. Add the package of that library to `Depends` then. If the tray loads a new library at run time, add its package to `Recommends`. The script cannot find those.
- **Test:** `release/test-deb.sh` runs in CI. It needs Linux.

## winget

winget has no job. Do this by hand after each release, on Windows:

1. Run `winget install Microsoft.WingetCreate`.
2. For the first release, run `wingetcreate new <URL of keepwake-x86_64-pc-windows-msvc.zip>`.
   - Package identifier: `nixrajput.keepwake`.
   - Installer type: `zip`, with the nested type `portable`.
   - Nested files: `keepwake.exe` with the alias `keepwake`, and `keepwake-tray.exe` with the alias `keepwake-tray`.
3. For a later release, run `wingetcreate update nixrajput.keepwake --version X.Y.Z --urls <URL>`.
4. Test the manifest with `winget install --manifest <folder>`.
5. Submit it with `wingetcreate submit <folder>`. This opens a pull request in `microsoft/winget-pkgs`.
