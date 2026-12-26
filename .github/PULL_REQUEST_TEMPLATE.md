## Summary

<!-- What does this PR do? One paragraph is enough. -->

## Type of change

- [ ] Bug fix
- [ ] New feature
- [ ] Refactor / code cleanup
- [ ] Documentation
- [ ] CI / tooling
- [ ] Dependency update

## Related issues

Closes #<!-- issue number -->

## How to test

<!-- Steps for a reviewer to verify the change. Name the systems you ran it on, and the ones you did not. -->

1.
2.

## Verification checklist

- [ ] `cargo fmt --check` - clean
- [ ] `cargo clippy --all-targets --locked -- -D warnings` - 0 warnings
- [ ] `cargo test --locked` - all tests pass
- [ ] Version raised in `Cargo.toml` (twice) and `dist.toml`, and `Cargo.lock` updated (required to merge, except when only documents change, or before the first release)
- [ ] `CHANGELOG.md` has a line for each change that a user can see
- [ ] Docs updated where applicable (README, `docs/`, completions)
- [ ] No performance claim without a measurement and its raw data
- [ ] No unrelated changes included in this PR
