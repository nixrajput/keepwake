# Security

This page says what keepwake does with administrator rights, which risks remain, and how to check a download. To report a problem, see [SECURITY.md](../SECURITY.md).

## What keepwake can do

- It has no network code. It does not update itself and sends nothing.
- It reads the command line, one settings file, and requests from programs of the same user.
- Another user cannot read, start or stop your session. The connection checks the user at both ends.
- On Linux, the folder of a session is in `/var/tmp`, where every user can create files. keepwake uses it only if you own it and nobody else can open it. Another user can take its name first, and then you cannot start a session until an administrator deletes that folder.
- It never stores or reads a password.

## What runs with administrator rights

| System | Without `--lid` | With `--lid` |
| --- | --- | --- |
| macOS | nothing | the lid guard, as root |
| Linux | nothing | nothing. logind decides with polkit |
| Windows | nothing | nothing extra. The lid guard has the rights of the user |

The lid guard is a second `keepwake` process. It exists because the setting must also come back when the session is killed.

On macOS, the lid guard:

1. saves the current lid setting in `/private/var/db/keepwake`, a folder that only root can open
2. turns the setting on, and waits until the session ends for any reason
3. restores the saved value and exits. If that fails, it tries again every 5 seconds until it works

It takes no input except the end of the session, and it starts no other program. `sudo` or the password dialog of macOS asks for the password.

On Windows, the lid guard does the same with the lid action of the power plan. It tries again every 2 seconds, until the restore works, a group policy forbids it, or the user signs out. If another program ends the guard, for example because all of them are in one Windows job, the setting stays changed until `keepwake stop` restores it. keepwake refuses `--lid` if it sees such a job, and warns if it cannot rule one out. The saved value is in `%ProgramData%\keepwake`. Every user of the computer can change that file, because any user may have to restore the setting. By default, every user can also change the setting itself. keepwake creates this folder. An installer must not create it, because it would then have the wrong access rules.

## Accepted risk on macOS

**A program that already runs as you can replace the `keepwake` file before you type the password. The replaced file then runs as root.**

keepwake refuses `--lid` when the owner or the permission bits of its file, or of a folder above it, let another user without administrator rights replace it. It does not read access control lists (ACLs), so it misses a right that only an ACL gives. It also cannot protect the file from your own programs. The same risk exists for every program in your home folder that you start with `sudo`. A full fix needs a signed helper that root owns.

To avoid the risk, do not use `--lid`, or keep the program in a folder that only root can change.

## Verify a release

If the folder `release/keys` is not in the repo, nothing is released yet, and there is nothing to check.

The programs are not signed with an Apple or Microsoft certificate. Each release has three other proofs:

| File or record | What it proves |
| --- | --- |
| `SHA512SUMS` | the checksum of every other file of the release |
| `SHA512SUMS.sig` | an ML-DSA-65 signature: the holder of the keepwake release key signed that list |
| GitHub attestation | the release workflow of this repo handled the file, for the tag that you name in the command |

If somebody steals a GitHub token of the owner, a false release can have a valid attestation, and the public key in the repo can change. Only the signature can still show this, if you check it with a copy of the public key from before the theft. So keep a copy of that key. The signature does not help if the stolen token can also approve the signing job, because the key is stored as a secret on GitHub.

ML-DSA-65 is a signature standard (FIPS 204) that is designed to resist quantum computers. It only signs. keepwake encrypts nothing with it.

The installer scripts also compare a SHA-256 checksum. The PowerShell script always does it. The shell script skips it with a message if the system has no `sha256sum` command. That checksum comes from the same place as the script, so it finds a damaged download, not a false one.

By default, `cargo binstall` checks no signature and no checksum of the release archives.

If you install a downloaded `.deb` file, `apt-get` checks no signature. Check the file first, as below. If you use the apt repository, apt checks [another signature](#with-apt).

### With the signature

You need OpenSSL 3.5 or newer. **The `openssl` of macOS cannot do this.** It is LibreSSL and does not know ML-DSA. On macOS, run `brew install openssl@3.5` and use `$(brew --prefix openssl@3.5)/bin/openssl`.

1. Download the file that you want, `SHA512SUMS` and `SHA512SUMS.sig` from the release page.
2. Get the public key from the repo, not from the release page. The release notes name its file in `release/keys/`. Below, it is `KEY.pub.pem`. If the file `release/keys/leaked` names the key, do not trust the release.
3. If you saved a copy of this key earlier, compare the two files. The command must print nothing. If it prints a difference, do not trust the release.

   ```sh
   cmp KEY.pub.pem SAVED.pub.pem
   ```

   If your copy is of an older key, [follow the signatures from it to this key](#when-the-key-changes). Without a saved copy, you can only see that the release and the repo belong together. You cannot see if somebody changed both. Save the key now for the next release.
4. Check the signature. It must print "Signature Verified Successfully".

   ```sh
   openssl pkeyutl -verify -rawin -pubin -inkey KEY.pub.pem \
     -in SHA512SUMS -sigfile SHA512SUMS.sig
   ```

5. Check that the list is for the version that you want. It names `keepwake-vX.Y.Z.cdx.json`.
6. Check the file. Set `file` to its name. The command must print the name and "OK". It fails if the file or its line is missing.

   ```sh
   file=keepwake-aarch64-apple-darwin.tar.xz
   grep "  $file\$" SHA512SUMS | shasum -a 512 --check -
   ```

   On Linux, use `sha512sum` in place of `shasum -a 512`.

   On Windows, compare the result of `Get-FileHash -Algorithm SHA512 <file>` with the line in `SHA512SUMS`.

### When the key changes

The key changes at least once a year. The old key signs the new one. If you trust the old key, check the new one with it:

```sh
openssl pkeyutl -verify -rawin -pubin -inkey OLD.pub.pem -in NEW.pub.pem -sigfile NEW.pub.pem.sig
```

The new file has no signature only for the first key and after a leak. After a leak, compare it with the security advisory. Old releases stay verifiable with the key that their notes name.

### With apt

The apt repository has its own OpenPGP key, because apt cannot check ML-DSA. apt checks this signature before it uses the index, and the index has the SHA-256 checksum of each package. The key is only for this repository: `signed-by` in the install commands stops apt from accepting it for another one.

| Case | What the signature does |
| --- | --- |
| Somebody changes a package or the index on the site or on the way | apt refuses it. |
| Somebody serves an older index again | Nothing. The index has no end date, so a computer can miss an update. It gets only packages that keepwake released. |
| Somebody steals only the token of the apt repository, which all tools of nixrajput share | The thief can delete the index or serve an older one, so updates stop. The thief cannot install a false package: apt refuses an index of another key, and the install commands take the key from the keepwake repo, which this token cannot change. The next release stops if the index or a package has no good signature. It does not notice an older complete state of the repository, because its signature is good. |
| Somebody can change the keepwake repo when you fetch the key | Nothing. The key comes from there, over HTTPS. |
| Somebody can approve the release jobs, or steals the private key and can change the site | Nothing. The key is stored as a secret on GitHub. |

A package runs its installation as root. The keepwake package has no installation scripts, and `release/test-deb.sh` checks this.

### With GitHub

This needs the [GitHub CLI](https://cli.github.com) 2.68.0 or newer and trusts GitHub instead of the release key. Replace `vX.Y.Z` with the version that you want. Without the last two options, a file from another workflow or an older version also passes.

```sh
gh attestation verify <file> --repo nixrajput/keepwake \
  --signer-workflow nixrajput/keepwake/.github/workflows/release.yml \
  --source-ref refs/tags/vX.Y.Z
```

## Dependencies

Each release has a list of all dependencies of both programs: `keepwake-vX.Y.Z.cdx.json` and `keepwake-tray-vX.Y.Z.cdx.json`, in the CycloneDX format. CI checks the dependencies for known vulnerabilities with `cargo deny`.

Each archive holds the licence texts of the libraries and fonts in its programs: `THIRD-PARTY-LICENSES.txt`, and `RUST-LIBRARY-LICENSES.html` for the Rust standard library. The Debian package has them in `/usr/share/doc/keepwake`.
