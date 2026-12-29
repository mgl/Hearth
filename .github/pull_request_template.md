<!--
Title: Conventional Commits, e.g. `feat(files): share images in chat`.
It becomes the commit subject on main when the pull request is squash-merged.
-->

## What and why

<!-- What changes, and why. Link the issue: "Closes #123". -->

## How it was tested

- [ ] `cargo test --workspace`
- [ ] <!-- end-to-end, browser, manual steps, benchmarks… -->

## Checklist

- [ ] `CHANGELOG.md` updated under **Unreleased**, or a line `Changelog: none, <why>` here (required for `feat`, `fix`, `perf` and `!`)
- [ ] Docs updated (if behavior, options or the protocol changed)
- [ ] Breaking change marked with `!` (wire format, stored state, relay options)
