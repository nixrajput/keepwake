# Security Policy

## Supported versions

Only the latest release receives security fixes. Before the first release, fixes land on `main`.

| Version        | Supported |
| -------------- | --------- |
| Latest release | Yes       |
| Older releases | No        |

## Reporting a vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

### Option 1 - GitHub private advisory (preferred)

Use GitHub's private vulnerability reporting:

[https://github.com/nixrajput/keepwake/security/advisories/new](https://github.com/nixrajput/keepwake/security/advisories/new)

### Option 2 - Email

Send a description of the vulnerability to **<nkr.nikhil.nkr@gmail.com>**. Include:

- A clear description of the issue and its potential impact.
- Steps to reproduce or a proof-of-concept.
- The version (`keepwake --version`) or commit, and the operating system.
- Any suggested remediation if you have one.

## Response expectations

| Milestone          | Target                           |
| ------------------ | -------------------------------- |
| Acknowledgement    | Within 72 hours                  |
| Initial assessment | Within 7 days                    |
| Fix or mitigation  | Within 30 days for high-severity |

You will be credited in the release notes unless you prefer to remain anonymous. Thank you for helping keep this project secure.

## In scope

- Another user reads, controls or ends your session.
- The part that runs with administrator rights does anything except set and restore the lid setting.
- A power setting stays changed after a session ends.
- Input from the command line, the settings file or the local connection causes code to run.

[docs/security.md](docs/security.md) says what runs with administrator rights, which risk is accepted, and how to verify a release.
