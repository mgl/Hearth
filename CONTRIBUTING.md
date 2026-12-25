# Contributing

Thank you for helping. This page covers the setup, the checks a change must
pass, and how releases are made.

## Setup

- **Rust**: [rustup](https://rustup.rs). The toolchain is pinned in
  `rust-toolchain.toml` and installs itself on the first `cargo` command.
- **Linux**: the Wayland, xkbcommon, ALSA/PipeWire, fontconfig and Vulkan
  development packages. On Ubuntu:

  ```bash
  sudo apt install build-essential cmake nasm pkg-config clang llvm lld libclang-dev \
    libwayland-dev libxkbcommon-dev libvulkan-dev libfontconfig-dev libfreetype-dev \
    libasound2-dev libpipewire-0.3-dev
  ```

- **Windows**: Visual Studio Build Tools with the C++ workload.
- **macOS**: Xcode command line tools.
- **Browser build**: the `wasm32-unknown-unknown` target, `wasm-bindgen-cli`,
  `clang`, `llvm-ar`, and Node.js 26 with pnpm for the TypeScript compiler
  (`pnpm install`; see [docs/web.md](https://mgl.github.io/hearth/reference/web/#building)).
- **Browser tests**: the browser build, then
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
- **Voice, DSP or networking**: run the benchmarks and `perf-report`. See
  [docs/testing.md](https://mgl.github.io/hearth/reference/testing/#performance).
- **New logic**: run `cargo mutants --in-diff <(git diff main)`. No mutant of
  the new code should survive.
- **Anything that reads bytes from the network or from a peer**: run
  `scripts/fuzz.sh`, and add a target for a new parser.
- **Browser**: run `scripts/build-web.sh --dev && scripts/web-e2e.sh`.
- **Documentation**: run `pnpm install && pnpm build` in `docs/` (see
  [Build from source](https://mgl.github.io/hearth/guides/build/#this-documentation)).
- **Deployment**: run `helm lint deploy/helm/hearth` and
  `scripts/image-smoke.sh`.

[docs/testing.md](https://mgl.github.io/hearth/reference/testing/) describes every suite.

## Guidelines

- **English only**: code, comments, UI text, docs, commit messages.
- **Nothing blocks the UI thread or an audio callback.** The client core is
  an actor; the UI only sends commands and renders events. The sound card
  callbacks neither lock nor allocate.
- **The relay is untrusted.** It must never see plaintext, keys, or more
  metadata than it needs to route. Metrics carry aggregate counts only.
- **Every limit is explicit.** Sizes, queue depths and connection counts are
  bounded, and an error says which limit was hit.
- **`unsafe` stays rare**: the libopus FFI, the wasm C library shims, and a
  few lock-free buffer paths. Each block says why it is sound.
- **Dependencies** must pass `cargo deny check`: allowed licenses, no
  advisories, crates.io sources only.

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
- Update [CHANGELOG.md](CHANGELOG.md) under **Unreleased** for any change a
  user or an operator would notice.

## Releases

1. Set the new version in `Cargo.toml` (`workspace.package.version`) and in
   `deploy/helm/hearth/Chart.yaml` (both `version` and `appVersion`).
2. Run `cargo check` to update `Cargo.lock`.
3. In `CHANGELOG.md`, move **Unreleased** to a section for the new version
   with today's date.
4. Commit, then tag and push:

   ```bash
   git tag -s v0.2.0 -m v0.2.0
   git push origin main v0.2.0
   ```

The [release workflow](.github/workflows/release.yml) first checks that the
tag matches both versions. It runs the full CI, then publishes:

- the desktop packages for Linux, Windows and macOS;
- the relay binaries and the browser client archive;
- the multi-architecture `hearth-relay` and `hearth-web` images on GHCR;
- the Helm chart as an OCI artifact;
- a GitHub release with the changelog section, `SHA256SUMS` and its signature.

A tag with a suffix such as `v0.2.0-rc.1` is published as a pre-release and
does not move the `latest` image tag.

### The update key

The desktop app updates itself only with files listed in a `SHA256SUMS` that
the project signed. Create the key once, on a machine you trust:

```bash
openssl genpkey -algorithm ed25519 -out hearth-update.pem
openssl pkey -in hearth-update.pem -pubout | sed '1d;$d'
```

In the repository's settings, under *Secrets and variables*, *Actions*, save
the file as the secret `HEARTH_UPDATE_PRIVATE_KEY`, and what the second
command prints as the variable `HEARTH_UPDATE_KEY`. Keep a copy of the file
offline: without it, the apps already installed accept no update. Builds
without the variable never look for updates.
