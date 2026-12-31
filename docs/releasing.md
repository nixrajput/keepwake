# Releasing keepwake

A tag `vX.Y.Z` on `main` starts [release.yml](../.github/workflows/release.yml). It tests, builds, signs and publishes.

```text
verify -> test, crates-verify, 5 builds, sbom -> package
       -> [approval 1] tokens, sign -> attest -> release
       -> [approval 2] homebrew, scoop, apt, crates
```

| Job | Secret or right |
| --- | --- |
| `tokens` | `RELEASES_APP_PRIVATE_KEY` and `APT_SIGNING_KEY`, environment `release-packages`, approval 1 |
| `sign` | `KEEPWAKE_SIGNING_KEY`, environment `release-signing`, approval 1 |
| `attest` | OpenID token, to write attestations |
| `release` | may write to this repo, environment `github-release`, no approval |
| `homebrew` | `RELEASES_APP_PRIVATE_KEY`, environment `release-packages`, approval 2 |
| `scoop` | `RELEASES_APP_PRIVATE_KEY`, environment `release-packages`, approval 2 |
| `apt` | `RELEASES_APP_PRIVATE_KEY` and `APT_SIGNING_KEY`, environment `release-packages`, approval 2 |
| `crates` | OpenID token, environment `crates-io`, approval 2. crates.io returns a token that lasts minutes |
| all others | read this repo, no secret |

Each job takes the files of an earlier job by id and digest. There is one build job per target, and the job `package` accepts only the one archive that belongs to it. So a build of one target cannot change the archive of another.

## Who can publish

WARNING: A tag runs the `release.yml` of its own commit. The checks and the approvals in that file find mistakes. A person who can push a tag can push a changed file without them.

| Setting | What it does |
| --- | --- |
| Ruleset for tags `v*` | While this ruleset is active, nobody can change or delete a release tag, not even an administrator. Everybody with write access can create one. |
| Environments with a reviewer | The signing keys, the key of the [release app](#the-release-app) and the crates.io token are given out only after an approval. |
| Immutable releases | Nobody can change the files or the tag of a published release. |
| Trusted publishing only | crates.io accepts new versions only from this workflow and its environment. |

What this means if a token or the key of the release app is stolen:

- **A token of a CI job:** it cannot approve anything. Only the job `release` can write to this repo, and a tag that a job creates starts no workflow. The approvals guard the signing and the package channels.
- **A token of the release app:** it can change the files of one package repo. It lives for one hour at most, and it ends earlier when its job ends.
- **The key of the release app:** the approvals do not help. With the key, a thief can make tokens for all three package repos on any computer. The key does not expire by itself, so it works until you delete it. The personal tokens that it replaced ended after 90 days at most, and each one worked for one repo. No signature protects the formula and the Scoop manifest, so a false version reaches users. apt refuses a false package, as [security.md](security.md#with-apt) says. The key cannot change this repo, a GitHub release or crates.io. [Act at once](#if-the-key-of-the-release-app-is-stolen).
- **A token of the owner:** the approvals do not protect the GitHub release. So the job `release` needs none. The token can create a tag. It can publish a GitHub release with its own files, also with a valid GitHub attestation. The false release has no valid `SHA512SUMS.sig`, if the user checks it with a copy of the public key from before the theft.
- **A token of the owner that can also approve** (a classic token with the `repo` scope, or a fine-grained one with "Deployments: write"): nothing of the release survives. It can approve a changed workflow, and that workflow can use the signing key or send it away. If this happens, treat the signing key, the key of the apt repository and the key of the release app as leaked.

So use a [narrow token for daily work](#a-narrow-token-for-daily-work), and rotate the keys and all tokens. Rotation limits how long a stolen secret works. It does not stop its use before that. Approve only a run that you started. Read the commit of the tag before you approve.

## Set up once

Do the settings of GitHub in the browser. Each `gh` command in this list, also behind a link, needs the [full login](#the-full-login-for-a-short-time). After step 7, [go back to the narrow token](#the-full-login-for-a-short-time).

1. Make the first signing key, as below. Commit the public key.
2. Add a ruleset for tags that match `v*`. It restricts update and deletion, and nobody may bypass it.
3. Turn on "Enable release immutability" in the settings of the repo.
4. Create `nixrajput/homebrew-tap`, `nixrajput/scoop-bucket` and `nixrajput/apt`, public, each with a README. All tools of nixrajput share them. The last one needs the branch `master` and GitHub Pages:

   ```sh
   gh api -X POST repos/nixrajput/apt/pages -f "source[branch]=master" -f "source[path]=/"
   ```

5. Create the environments `release-signing`, `github-release`, `release-packages` and `crates-io`. For each one:
   - Limit it to tags that match `v*`.
   - Add yourself as a required reviewer, except in `github-release`. It holds no secret.
   - Turn off "Allow administrators to bypass configured protection rules".
6. Store the private key in `release-signing`, as below.
7. [Make the release app](#make-the-release-app) and store its key and its client ID in `release-packages`. Then [make and store the key of the apt repository](#the-key-of-the-apt-repository).
8. Publish both packages to crates.io by hand once, during the first release. Wait until its job `release` has finished, and do this before you approve `crates`. Publish from the tag. Each `&&` stops the block if a command fails, so it cannot publish another commit:

   ```sh
   git fetch --tags &&
   git switch --detach vX.Y.Z &&
   cargo login &&
   cargo publish --locked -p keepwake -p keepwake-tray
   ```

   Then log out, also if a command failed:

   ```sh
   cargo logout
   ```

   The job `crates` then finds both packages and publishes nothing. It does not compare their content. So if you published this version from another commit, make a new release with a higher version.

   `cargo login` needs a token of crates.io, not of GitHub. Delete it after this step at <https://crates.io/settings/tokens>. Then, for each package:
   - Add a trusted publisher: this repo, workflow `release.yml`, environment `crates-io`.
   - Turn on "Require trusted publishing for all new versions".

## Tokens

| Token | Exact permission | Longest life | Where |
| --- | --- | --- | --- |
| `RELEASES_APP_PRIVATE_KEY` | makes tokens of the [release app](#the-release-app) for the three package repos, "Contents: read and write" | no end. Change it once a year | environment `release-packages`, here and in `nixrajput/siphon` |
| token of the release app | only one package repo, "Contents: read and write" | 1 hour, or until its job ends | the jobs `tokens`, `homebrew`, `scoop` and `apt` make their own |
| `GITHUB_TOKEN` | each job in `release.yml` names its own rights | one job | GitHub makes it |
| crates.io | trusted publishing, nothing is stored | 30 minutes | crates.io makes it |

GitHub adds "Metadata: read" to the release app. Give nothing else.

All tools of nixrajput share the tap, the Scoop bucket and the apt repository. So a token of the release app can change the packages of every tool in its repo, not only of keepwake. If one is stolen, check every file in that repo.

The job `homebrew` changes only `Formula/keepwake.rb`, and the job `scoop` only `keepwake.json` in the root of the bucket. Never make a folder `bucket` in that repo: Scoop then reads only that folder, and the other tools vanish. If another tool changes the same repo at the same moment, GitHub refuses the push and the job fails. A job never forces a push. Run the failed job again: it then starts from the new state of the repo. If a newer release is already in the tap or the Scoop bucket, the job of an older release stops and changes nothing.

The job `tokens` runs before anything is published. It makes a token for each of the three package repos and asks GitHub if the token can push. It fails if the key or the client ID is missing, if GitHub gives no token, or if a token cannot push. It pushes nothing, so it does not notice a new ruleset that refuses the push of the app.

### The release app

A private GitHub App of nixrajput writes to the three package repos. `keepwake` and `siphon` use the same app and the same key. So a person who can use the key in one of the two repos can change the packages of both. Do all steps below in the browser. They need no login of `gh`.

#### Make the release app

1. Open <https://github.com/settings/apps/new>. Turn off the webhook. Under "Repository permissions", set "Contents" to "Read and write" and nothing else. Select "Only on this account".
2. Install the app only on `homebrew-tap`, `scoop-bucket` and `apt`.
3. On the page of the app, select "Generate a private key". The browser saves a `.pem` file. Save its content in a password manager.
4. Make the environment `release-packages` with its rules in both repos, before you store the key. If a workflow names an environment that does not exist, GitHub makes it without any rule.
   - `keepwake`: step 5 of [Set up once](#set-up-once) has the rules.
   - `siphon`: [its CONTRIBUTING.md](https://github.com/nixrajput/siphon/blob/main/CONTRIBUTING.md#the-release-app) has the rules.
5. Open the environment at <https://github.com/nixrajput/keepwake/settings/environments> and check that its rules are there. Then do the same at <https://github.com/nixrajput/siphon/settings/environments>. In each one, add:
   - the environment secret `RELEASES_APP_PRIVATE_KEY`: the whole content of the `.pem` file, with the lines BEGIN and END
   - the environment variable `RELEASES_APP_CLIENT_ID`: the "Client ID" from the page of the app. It is not a secret.
6. Delete the `.pem` file.

#### Change the key of the release app

Do this once a year. No job warns you, so put the date in your calendar.

1. Open the app at <https://github.com/settings/apps> and select "Generate a private key". Save the content of the file in the password manager.
2. Replace the secret `RELEASES_APP_PRIVATE_KEY` in both environments, as in step 5 of [Make the release app](#make-the-release-app). The client ID stays.
3. Delete the old key on the page of the app. Then delete the `.pem` file. If the new key is stored wrongly, the next release stops before it publishes anything.

#### If the key of the release app is stolen

1. Open <https://github.com/settings/installations>, select "Configure" next to the app and suspend it. The app then has no access to the package repos. A release of `keepwake` or `siphon` stops until step 5.
2. [Change the key](#change-the-key-of-the-release-app) now. GitHub deletes the old key only if a new one exists.
3. Look at every commit in `homebrew-tap`, `scoop-bucket` and `apt` since the theft. Revert each one that no release made. For `apt`, also read [The apt repository](#the-apt-repository).
4. The environment `release-packages` of this repo also holds `APT_SIGNING_KEY`. If the thief could read that environment, [change that key](#the-key-of-the-apt-repository) too.
5. Unsuspend the app on the page of step 1.
6. If a false package was public, publish a security advisory. Name the package, the versions and the days.

### A narrow token for daily work

The normal login of `gh` has the `repo` scope. A thief who has that token can approve a release job, so the thief can sign. Use a fine-grained token every day, and the full login only for the steps that name it.

1. Make a fine-grained token: only `nixrajput/keepwake`, 90 days or less, with "Contents", "Issues" and "Pull requests" as read and write, and "Actions" and "Commit statuses" as read. Save it in a password manager, because you need it again after each use of the full login. Do not give it "Administration", "Deployments", "Environments", "Secrets" or "Workflows".
2. Run `gh auth logout`, then `gh auth login --with-token`, paste the token and press Ctrl+D. `gh` then keeps it in the keychain.
3. Approve releases in the browser. That needs no token.

With the narrow token, `gh` can no longer:

- approve a job, or change secrets, environments, rulesets and settings
- start a workflow or run a job again. Use the browser: "Run workflow" and "Re-run failed jobs"
- push a change of a file in `.github/workflows` over HTTPS
- show all check results of a pull request, because these tokens have no permission for checks
- change any other repo, read another private repo, or create a repo or a gist. Each other owner needs its own token

A token with "Contents: write" can still publish an unsigned GitHub release. An SSH key is not limited by any of this. It can push to every repo of the account, so protect it with a passphrase or a hardware key.

### The full login for a short time

The commands `gh secret` and `gh api -X POST` in this file need it.

1. Make sure that the narrow token is in the password manager. Then log in with the browser:

   ```sh
   gh auth login --web
   ```

   This replaces the narrow token in the keychain, also if you set `GH_CONFIG_DIR` to another folder. The keychain has one entry for each account.
2. Run the commands that need the full login. If one of them reads the clipboard, copy the value now, because the login can change the clipboard.
3. Go back to the narrow token. Paste it after the second command and press Ctrl+D:

   ```sh
   gh auth logout
   gh auth login --with-token
   ```

   With `gh` 2.106.0 or newer, the logout also ends the token of the browser login. If it cannot confirm that, it reports an error and keeps the token, so run it again. With an older version, revoke "GitHub CLI" at <https://github.com/settings/applications>. That ends every browser login of `gh`, on every computer.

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

Do this after the environment `release-signing` exists. Take the [full login](#the-full-login-for-a-short-time) first. Then copy the private key from the password manager. The first command compares the key with the newest public key. If it prints anything, the key is not stored.

```sh
pbpaste | openssl pkey -pubout | diff - <(tail -n +4 "$(LC_ALL=C ls release/keys/*.pub.pem | tail -n 1)") &&
pbpaste | gh secret set KEEPWAKE_SIGNING_KEY --env release-signing --repo nixrajput/keepwake
pbcopy </dev/null
```

Then [go back to the narrow token](#the-full-login-for-a-short-time).

### Change the signing key

Do this once a year, in month 10 or 11.

1. Copy the old private key from the password manager.
2. Run `pbpaste | bash release/new-key.sh | pbcopy`. It signs the new public key with the old key.
3. Save the new private key in the password manager. Clear the clipboard.
4. Merge `release/keys/` in a pull request.
5. [Store the new private key](#store-the-private-key). Between steps 4 and 5, a release stops at the job `sign`.
6. After the next release worked, delete the old private key from the password manager. Nobody needs it again.

### If the signing key leaked

1. Find the name of the leaked key in `release/keys/`. If it is the newest key, take the [full login](#the-full-login-for-a-short-time) and delete the secret: `gh secret delete KEEPWAKE_SIGNING_KEY --env release-signing --repo nixrajput/keepwake`.
2. Revoke every token. This also ends your own logins of `gh`.
   - Classic tokens: <https://github.com/settings/tokens>
   - Fine-grained tokens: <https://github.com/settings/personal-access-tokens>. This is the narrow token.
   - Apps, with the browser login of `gh`: <https://github.com/settings/applications>
   - The release app: [suspend it and change its key](#if-the-key-of-the-release-app-is-stolen)

   Check the SSH keys at <https://github.com/settings/keys>, and end other sessions at <https://github.com/settings/sessions>.
3. Check all releases, tags and package versions for one that you did not make. Then make [a new narrow token](#a-narrow-token-for-daily-work). If `gh auth logout` fails, because its token is gone already, run `gh auth logout --no-revoke`.
4. Run `bash release/new-key.sh --leaked <name> </dev/null | pbcopy`. It marks that key as leaked.
   - If it is the newest key, the script also makes a new one, also on the day that the leaked key was made. The leaked key does not sign the new one, because a thief could do the same. Save the new private key.
   - If a newer key exists, the script makes no key, and the clipboard is empty. The newer key continues to sign. If it leaked too, run the command again with its name.
5. Merge `release/keys/`. If you made a new key, [store it](#store-the-private-key).
6. Publish a security advisory. Name the leaked key, the day of the leak, and the SHA-256 of the newest public key file. Publish the same text in a place outside GitHub.
7. Make a new release. A signature of the leaked key proves nothing any more, also for old releases.

## Each release

1. In a pull request, set the new version in `Cargo.toml` (twice) and in `dist.toml`. Run `cargo check` to update `Cargo.lock`.
2. In the same pull request, rename the section `[Unreleased]` in `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD`.
3. After the merge, rehearse in the browser: open <https://github.com/nixrajput/keepwake/actions/workflows/release.yml> and select "Run workflow" for `main`. It builds every file and publishes nothing.
4. Tag the merge commit and push the tag:

   ```sh
   git switch main &&
   git pull &&
   git tag vX.Y.Z &&
   git push origin vX.Y.Z
   ```

   WARNING: A pushed tag is permanent. If it names the wrong commit, make a release with a higher version.

   If only the push fails, the tag exists on your computer already. Check with `git show vX.Y.Z` that it names the merge commit, then run only the last command again.

5. On the page of the run, approve two times. Approve or reject the release soon: until then, a later release or a rehearsal waits. Each time, select every environment that waits:
   - When all tests and builds are green: `release-packages` and `release-signing`, for `tokens` and `sign`. Check the commit of the tag first: the GitHub release follows without another approval, and nobody can change it. If `tokens` fails, nothing is published. Repair what its error names, as in [The release app](#the-release-app), and run the failed job again.
   - After the GitHub release: `release-packages` and `crates-io`, for `homebrew`, `scoop`, `apt` and `crates`. In the first release, do step 8 of [Set up once](#set-up-once) before you select `crates-io`.
6. After the first release, run the check `version bumped` again on each open pull request. Before the first tag, it accepted an unchanged version.
7. Verify one file as [security.md](security.md#verify-a-release) says. Then install with each package manager once.

WARNING: A version on crates.io is permanent. You can yank it, but you cannot replace it.

## The Debian package

The job `package` runs `release/deb.sh` for the two Linux archives. It makes `keepwake_amd64.deb` and `keepwake_arm64.deb` from the programs in them. The names hold no version, so the commands in [install.md](install.md#debian-and-ubuntu) always get the latest release.

- **Oldest systems:** the script reads the needed glibc from the programs. The build runner has glibc 2.35, so the package installs on Ubuntu 22.04, Debian 12 and newer. If you change the runner, correct [install.md](install.md).
- **Libraries:** the script fails if a program needs a library that it does not know. Add the package of that library to `Depends` then. If the tray loads a new library at run time, add its package to `Recommends`. The script cannot find those.
- **Test:** `release/test-deb.sh` runs in CI. It needs Linux.

## The apt repository

<https://nixrajput.github.io/apt> is the GitHub Pages site of `nixrajput/apt`. The job `apt` runs `release/apt-repo.sh`. It adds the two signed packages of the release, makes a new index, signs it and replaces the content of the repo. `release/test-apt.sh` tests the script in CI.

- **Size of the site:** the 5 newest versions stay, about 45 MB. Older ones are on the release page.
- **Size of the repo:** git keeps every old package, so each release adds about 9 MB (4.4 MB for arm64, and amd64 counted as equal). GitHub recommends 1 GB at most for a Pages repo, which is about 110 releases. `gh api repos/nixrajput/apt --jq .size` prints the size in KB. At 800,000, start the history of the repo again by hand.
- **The job runs twice, or runs for an older release that is already there:** no package changes, so the job leaves the site as it is and makes no commit. If another file is wrong, it makes the site again, as below.
- **The job fails:** the GitHub release exists already, and users of apt keep the version before it. Run the failed job again. If somebody changed the repo at the same moment, GitHub refuses the push, and the second run starts from the new state.
- **Somebody changed the signed text of `InRelease`, a `Packages` file or a package:** the job stops before it publishes. It takes an old package only if an index with a good signature names it. If any other file is changed, missing or too much, for example `Release` or `Release.gpg`, the job makes every file again and names the first such file in a warning. One extra file gives no warning: a file in a folder `by-hash/SHA256` whose name is its own SHA-256. It stays until a release adds a package. The signed index does not name it, so apt does not ask for it. The job also does not notice an older complete state of the repo, or a repo without the folders `dists` and `pool`. It also does not notice if an index file of the version before is missing under its hash. Only a computer with a cached old index asks for that file, for about 10 minutes. A second run does not bring it back. Revert the commit that deleted it. So look at the last commits of the repo before you approve the job.
  1. Unless you changed it yourself, treat the key of the release app as stolen. Do the steps in [If the key of the release app is stolen](#if-the-key-of-the-release-app-is-stolen).
  2. Revert the commits in `nixrajput/apt` that the release workflow did not make. If you cannot tell which ones, [start the repository again](#start-the-apt-repository-again).
  3. Run the failed job again.
- **Caches:** GitHub Pages can serve the old index for about 10 minutes. The index files of the last version stay under their hash, so an old index still works.
- **No `Valid-Until`:** apt could then refuse an old index that somebody serves again. But the index would need a new signature every few days, so a job would have to use the key without your approval. That is the greater risk. [security.md](security.md#with-apt) names what remains.

**Before another tool joins:** the repository holds only keepwake now, and the job replaces the whole content. `release/apt-repo.sh` accepts only packages with the name `keepwake`, and `KEEP_VERSIONS` counts the versions of all packages together. Both must then work for each package. Decide who signs: each tool gets the same private key, or one workflow signs for all of them. If two tools release at the same time, GitHub refuses the second push, and that job must run again.

### Start the apt repository again

Do this only after a change of the key, or if you do not trust the files in the repo. The next run of the job `apt` then makes a repository with its own version only. Until then, `apt-get update` fails for every user. After that run, GitHub Pages can serve the old index for about 10 more minutes. It names files that are gone, so `apt-get update` or `apt-get install` can still fail. Users then wait and run `apt-get update` again. Do not bring old files back for this. The commands use your SSH key, so they work with each login of `gh`.

```sh
git clone git@github.com:nixrajput/apt.git nixrajput-apt &&
cd nixrajput-apt &&
git rm -r --quiet --ignore-unmatch dists pool &&
git commit -m "chore: start the repository again" &&
git push
```

If `git commit` says "nothing to commit", both folders are gone already, and you are done. If only the push fails, stay in the folder `nixrajput-apt`, check the last commit with `git show --stat` and run only `git push` again. If GitHub refuses the push because of a newer commit, look at that commit, delete the folder `nixrajput-apt` and start the block again.

### The key of the apt repository

apt cannot check ML-DSA signatures. So the repository has its own OpenPGP key, which signs nothing else. It is an Ed25519 key, because the apt of Debian 12, Ubuntu 22.04 and every newer version accepts it.

`release/apt-key.asc` is the public key. It ends after 2 years. A release warns 6 months before that, and stops when the key has ended. Only a release gives this warning. So also put the end date in your calendar: when the key ends, `apt-get update` fails on most systems, also without a new release. A shorter life would cost more than it protects: after each change, every user must fetch the new key by hand.

CAUTION: turn off a clipboard manager first. `release/new-apt-key.sh` needs `gpg` (`brew install gnupg`).

1. Run `bash release/new-apt-key.sh | pbcopy`. While the script runs, `gpg` keeps the private key in a temporary folder outside the repo. After that, it is only in the clipboard.
2. Paste it into a password manager and save it.
3. Take the [full login](#the-full-login-for-a-short-time). Then copy the private key from the password manager again, store it and clear the clipboard. The first command must print "The key of the apt repository is valid."

   ```sh
   APT_SIGNING_KEY="$(pbpaste)" bash release/check-apt-key.sh &&
   pbpaste | gh secret set APT_SIGNING_KEY --env release-packages --repo nixrajput/keepwake
   pbcopy </dev/null
   ```

   Then [go back to the narrow token](#the-full-login-for-a-short-time).
4. Commit `release/apt-key.asc` and merge it in a pull request. Until then, a release stops at the job `verify` or `tokens`.

To change the key:

1. Follow the steps above with `bash release/new-apt-key.sh --replace | pbcopy`.
2. In the same pull request, write in `CHANGELOG.md` that users of apt must fetch the new key, with the two commands from [install.md](install.md#debian-and-ubuntu). Until they do, their `apt-get update` fails.
3. Make a release on the day of the merge. New users get the new key from that moment, but the index still has the old signature.
4. Before you approve the job `apt`, [start the apt repository again](#start-the-apt-repository-again). Otherwise the job stops, because the new key did not sign the old index. If it stopped already, do this step and run the job again.

If the key leaked, change it at once. Then do steps 2, 3 and 6 of [If the signing key leaked](#if-the-signing-key-leaked). A computer trusts the leaked key until its user fetches the new one, so the advisory must say so. A thief also needs the site or the connection of the user to use the key.

## homebrew-core

`brew install keepwake`, without the name of the tap, needs a formula in homebrew-core. Read the [current rules](https://docs.brew.sh/Package-Acceptance-Policy) first. On 2026-12-25 they were:

- 225 stars, 90 forks or 90 watchers, because the owner of the repo submits the formula
- a repo that is at least 30 days old
- a stable version with a tag that does not change
- a formula that builds from source. The formula of this tap installs finished programs, so write a new one
- a working `livecheck`

When the formula is accepted, change the command in the README and in [install.md](install.md), and decide what happens to the tap.

## winget

winget has no job. Do this by hand after each release, on Windows:

1. Run `winget install Microsoft.WingetCreate`.
2. For the first release, run `wingetcreate new <URL of keepwake-x86_64-pc-windows-msvc.zip>`.
   - Package identifier: `nixrajput.keepwake`.
   - Installer type: `zip`, with the nested type `portable`.
   - Nested files: `keepwake.exe` with the alias `keepwake`, and `keepwake-tray.exe` with the alias `keepwake-tray`.
3. For a later release, run `wingetcreate update nixrajput.keepwake --version X.Y.Z --urls <URL>`.
4. Test the manifest:
   - Once per computer, run `winget settings --enable LocalManifestFiles` in a terminal with administrator rights. Without it, winget refuses a local manifest.
   - Run `winget install --manifest <folder>`.
   - To turn the setting off again, run `winget settings --disable LocalManifestFiles`.
5. Submit it with `wingetcreate submit <folder>`. This opens a pull request in `microsoft/winget-pkgs`. `wingetcreate` does not use the login of `gh`. It asks for its own login in the browser, and it does not accept a fine-grained token.
6. Delete the login of that program with `wingetcreate token --clear`.
