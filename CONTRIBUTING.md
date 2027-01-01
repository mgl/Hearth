# Contributing

Thank you for helping. This page covers the setup, the checks a change must
pass, and how releases are made.

## Setup

- **Rust and libraries**: see
  [Requirements](https://mgl.github.io/Hearth/contribute/build/#requirements), and
  [Browser client](https://mgl.github.io/Hearth/contribute/build/#browser-client)
  for the browser build.
- **Browser tests**: Node.js 26 and pnpm. Run `pnpm install`, then
  `pnpm exec playwright install --with-deps chromium`.
- **Git hooks**: [prek](https://prek.j178.dev) (`uv tool install prek`,
  `brew install prek` or `cargo binstall prek`), then `prek install` once in
  your clone. The hooks in [.pre-commit-config.yaml](.pre-commit-config.yaml) fix whitespace and line
  endings, check TOML, YAML and JSON, run rustfmt, and reject a commit
  message that does not follow Conventional Commits.
  `prek run --all-files` runs the file checks on the whole tree.

## Workflow

Every change reaches `main` through a pull request; nothing is pushed to
`main` directly.

```mermaid
flowchart LR
    I[Issue] --> B["Branch<br/>feat/…, fix/…, docs/…"]
    B --> C["Commits<br/>Conventional Commits"]
    C --> P[Pull request]
    P --> CI{"CI green?<br/>ci.yml + prek.yml"}
    CI -- no --> C
    CI -- yes --> R[Review] --> M["Squash merge<br/>title = commit subject"]
```

1. Start from an issue, or open one for anything bigger than a small fix.
2. Branch from `main`, named after the change type: `feat/files-in-chat`,
   `fix/upload-resume`, `docs/starlight`.
3. Open a pull request early (a draft is fine). Its title becomes the commit
   subject on `main` when it is squash-merged, so it follows the same format.
4. CI must pass on Linux, Windows and macOS before merging.

## Before you open a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --locked --target wasm32-unknown-unknown -p hearth-app -p hearth-client-web -p hearth-voice --lib -- -D warnings
cargo test --workspace -- --skip voice_over_weak_networks
```

Also run what matches your change:

- **Protocol or cryptography**: the golden files must not change unless the
  change is intended. If it is, record them again with `HEARTH_BLESS=1` and
  explain the diff in the pull request. A change to the wire format needs a
  new `PROTOCOL_VERSION`.
- **What a profile holds**: a test fails when its format changes. Profiles and
  backups of earlier versions must still open: raise the version and write how
  to read the last one, as `client/src/store/formats.rs` explains. Never change
  or remove a recorded `client/tests/golden/profile-*` file.
- **Voice, DSP or networking**: run the benchmarks and `perf-report`. See
  [Benchmarks](https://mgl.github.io/Hearth/contribute/benchmarks/).
- **New logic**: run `cargo mutants --in-diff <(git diff main)`. No mutant of
  the new code should survive.
- **Anything that reads bytes from the network or from a peer**: run
  `scripts/fuzz.sh`, and add a target for a new parser.
- **Browser**: run `scripts/build-web.sh --dev && scripts/web-e2e.sh`.
- **Documentation**: run `pnpm install && pnpm build` in `docs/` (see
  [This documentation](https://mgl.github.io/Hearth/contribute/build/#this-documentation)).
- **Deployment**: run `helm lint deploy/helm/hearth` and
  `scripts/image-smoke.sh`.

[Testing](https://mgl.github.io/Hearth/contribute/testing/) describes every suite.

## Guidelines

- **English only**: code, comments, docs, commit messages.
- **The interface is translated.** The code holds the English text, in
  `t!("Hello %{name}", name = name)`, or `counted("1 file", "%{count} files", n)`
  for a number; the client core says `text!("…")`, which the interface
  translates. Add the other languages in `crates/app/locales/`: a test fails
  when one is missing. The texts of the Android app are in
  `android/app/src/main/res/values*/strings.xml`, and lint checks them.
- **Nothing blocks the UI thread or an audio callback.** The client core is
  an actor; the UI only sends commands and renders events. The sound card
  callbacks neither lock nor allocate.
- **The relay is untrusted.** It must never see plaintext, keys, or more
  metadata than it needs to route. Metrics carry aggregate counts only.
- **Every limit is explicit.** Sizes, queue depths and connection counts are
  bounded, and an error says which limit was hit.
- **`unsafe` only where Rust calls C or the system.** The compiler refuses it
  everywhere else: a crate forbids it with `[lints] workspace = true`, and
  `proto`, `voice`, `video` and `client` deny it except in the modules marked
  `#![expect(unsafe_code, reason = "…")]`. A `// SAFETY:` comment says why
  each block is sound.
- **Dependencies** must pass `cargo deny check`: allowed licenses, no
  advisories (unmaintained crates included), crates.io sources only. Prefer
  crates that are maintained and widely used; if one is young or little used,
  pin it and say in the pull request why nothing better exists.

## Commits and pull requests

- Write one logical change per commit, with a body that says why.
- Commit messages follow
  [Conventional Commits 1.0.0](https://www.conventionalcommits.org/en/v1.0.0/):
  `<type>(<optional scope>)!: <subject>`, with the subject in the imperative
  and in lower case, e.g. `feat(relay): add the blob store` or
  `fix(voice): drop late packets`. The types are `feat`, `fix`, `perf`,
  `refactor`, `docs`, `test`, `build`, `ci`, `style`, `chore` and `revert`;
  a `!` or a `BREAKING CHANGE:` footer marks a breaking change. The scope is
  the crate or area (`relay`, `voice`, `web`, `helm`…).
- The `prek` workflow checks every commit of a pull request and its title,
  which becomes the commit subject when the pull request is squash merged.
- Keep pull requests focused, and describe how you tested them.
- Update the [changelog](#changelog) for any change a user or an operator
  would notice.

## Changelog

[CHANGELOG.md](CHANGELOG.md) follows
[Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/). It is written
for the people who use Hearth or run a relay, not copied from the commits.

- Add your entry under **Unreleased**, in one of `Added`, `Changed`,
  `Deprecated`, `Removed`, `Fixed` or `Security`. A kind without entries is
  left out.
- Start the entry of a breaking change with `- **Breaking:**`, and say what to
  do about it. Everything under `Removed` counts as breaking.
- Until the first release, there is nothing to change or to break: Unreleased
  only describes what Hearth has, under `Added`.
- A `feat`, `fix` or `perf` pull request, or one marked `!`, must change
  Unreleased. If nobody would notice it, write why on a line of the
  description instead: `Changelog: none, only the tests change`.

## Versions

Hearth follows [SemVer 2.0.0](https://semver.org/spec/v2.0.0.html). The app,
the relay, the images and the Helm chart share one version. It covers what
people and other programs rely on:

- the protocol between the apps and the relay, and between the apps;
- the data they keep: profiles, backups, the relay's folder and bucket;
- the options of the relay, the values of the Helm chart, and the names of the
  metrics.

The Rust crates are not published: their functions are not covered.

| What changed since the last version | From 1.0.0 | Before 1.0.0 |
| --- | --- | --- |
| Something breaks | 1.4.2 → 2.0.0 | 0.4.2 → 0.5.0 |
| Something is added or deprecated | 1.4.2 → 1.5.0 | 0.4.2 → 0.4.3 |
| Only fixes | 1.4.2 → 1.4.3 | 0.4.2 → 0.4.3 |

`PROTOCOL_VERSION` is a separate number, that the apps and the relay compare
when they connect: they refuse each other when it differs. Changing it is
therefore always breaking. Several protocol changes can go into one release,
which moves the version once.

`scripts/changelog.py` checks all of this, in the git hooks, on each pull
request and before a release.

## Releases

1. Set the new version in `Cargo.toml` (`workspace.package.version`) and in
   `deploy/helm/hearth/Chart.yaml` (both `version` and `appVersion`), and in
   `sdk/python/pyproject.toml` and `sdk/typescript/package.json`.
2. Run `cargo check` to update `Cargo.lock`.
3. In `CHANGELOG.md`, move what is under **Unreleased** to a new section,
   `## [0.2.0] - 2027-01-31`, and update the links at the end of the file:

   ```markdown
   [Unreleased]: https://github.com/mgl/hearth/compare/v0.2.0...HEAD
   [0.2.0]: https://github.com/mgl/hearth/compare/v0.1.0...v0.2.0
   [0.1.0]: https://github.com/mgl/hearth/releases/tag/v0.1.0
   ```

   `scripts/changelog.py release 0.2.0` says if the number is not the one that
   the changes ask for. A version withdrawn later keeps its section, with
   `[YANKED]` after the date.
4. Open a pull request with these changes, and merge it.
5. Try the release without publishing anything: *Actions*, *Release*, *Run
   workflow*. The files it would publish are in the run's `dry-run` artifact.
6. Tag `main` and push the tag:

   ```bash
   git tag -s v0.2.0 -m v0.2.0
   git push origin v0.2.0
   ```

The [release workflow](.github/workflows/release.yml) first checks that the
tag matches all these versions, that the changelog has a section for it, that the
number follows from the changes and that the update key is there. It runs the
full CI, then publishes, all of it compiled without the build caches of earlier
runs:

- the desktop packages for Linux, Windows and macOS;
- the relay binaries and the browser client archive;
- the multi-architecture `hearth-relay` and `hearth-web` images on GHCR;
- the Helm chart as an OCI artifact;
- a GitHub release with the changelog section, `SHA256SUMS` and its signature;
- the [kits for bots](#the-kits-for-bots), once they are turned on.

A tag with a suffix such as `v0.2.0-rc.1` is published as a pre-release and
does not move the `latest` image tag.

GitHub sometimes has no macOS machine to give, and the run then fails:
*Re-run failed jobs* resumes it.

After the first release only, make the three packages public (`hearth-relay`,
`hearth-web` and `charts/hearth`), which GitHub creates private: in the
[list of packages](https://github.com/mgl?tab=packages), open each one, then
*Package settings*, *Change visibility*. Then remove the *No release yet*
notes from the README and the documentation.

### The kits for bots

The kits are packages on PyPI (`hearth-bot`), npm (`hearth-bot`) and crates.io
(`hearth-bot-sdk`), and a Go module. They are **not published yet**: a name taken
there is hard to give back, so the final name of the project comes first. Each
name is in one place, `sdk/python/pyproject.toml`, `sdk/typescript/package.json`
or `sdk/rust/Cargo.toml`, but that of the crate is also in the release workflow
and in `scripts/`. What programs import (`hearth_bot`, `hearth_bot_sdk`,
`hearthbot`, and the path of the Go module) is in the code and the documentation:
change it at the same time.

`scripts/package-kits.sh dist` makes the packages and tries them. It needs the
programs of `scripts/kits.sh`. A dry run of the release has them in its artifact
`kits`.

To turn them on, once:

1. In the settings of the repository, create the environment `packages`, for the
   tags `v*` alone.
2. **PyPI**: in *Your projects*, *Publishing*, add a pending publisher: project
   `hearth-bot`, owner `mgl`, repository `Hearth`, workflow `release.yml`,
   environment `packages`. It does not reserve the name.
3. **npm** only trusts a workflow for a package that exists. Set the versions to
   `0.1.0-rc.1` in your copy, without committing it, as a version cannot be
   published twice. Make the packages, publish this one by hand, then trust the
   workflow:

   ```bash
   npm login
   npm publish ./dist/npm/*.tgz --access public --tag next
   npm trust github hearth-bot --file release.yml --repo mgl/Hearth --env packages --allow-publish
   ```

4. **crates.io** too. Publish this version by hand with a token that you then revoke, and add
   the workflow in *Settings*, *Trusted Publishing* of the crate, with the same
   values:

   ```bash
   cargo login
   cargo publish --allow-dirty -p hearth-bot-sdk
   ```

5. **Go** needs nothing: the workflow adds the tag `sdk/go/v0.2.0`.
6. Set the variable `PUBLISH_KITS` of the repository to `true`. The next release
   publishes them all.

### The update key

The desktop app updates itself only with files listed in a `SHA256SUMS` that
the project signed. Create the key once, on a machine you trust, with the
[GitHub CLI](https://cli.github.com) signed in and Rust installed:

```bash
scripts/update-key.sh
```

It writes the private key to `~/hearth-update.key` and saves it on GitHub as
the secret `HEARTH_UPDATE_PRIVATE_KEY` of the environment `release`, which only
the workflows of `v*` tags can read. The public key becomes the variable
`HEARTH_UPDATE_KEY`. Keep a copy of the file offline: without it, the apps
already installed accept no update. Builds without the variable never look for
updates, and the release workflow refuses to publish them.

To try an update without publishing one, build two versions with a key of your
own and the address of a local server:

```bash
HEARTH_UPDATE_KEY=<public key> HEARTH_UPDATE_URL=http://127.0.0.1:8099/releases \
  cargo build --release -p hearth-app
```

The server gives `latest/download/SHA256SUMS`, its `.sig`
(`scripts/release-key.sh`), and the package in `download/v<version>/`.
