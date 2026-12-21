# Roadmap

Planned, roughly in this order:

1. **Files and images in chat**: send files and images in direct messages
   and group channels, end-to-end encrypted like everything else (the relay
   stores only encrypted blobs; the keys travel inside the encrypted
   message), with image previews, on desktop and in the browser.
2. **Fewer documented limits**, metadata first: the relay should learn as
   little as possible about who talks to whom. Sealed envelopes (no
   headers, no stored sender) are done; next, sending over anonymous
   connections with delivery tokens, and anonymous blob transfers and room
   joins; then multiple devices per identity and a transferable group
   administrator role. A passphrase asked for at start, on the desktop and
   in the browser, is done. See [known limits](https://mgl.github.io/hearth/reference/security/#known-limits).
3. **Several relays**: run more than one relay for capacity and availability,
   with messages, prekeys, offline queues and voice rooms routed or shared
   across them, and a Helm chart that scales out.
4. **Video calls and screen sharing**: video in 1:1 and group calls and
   screen sharing, end-to-end encrypted, with hardware-accelerated encoding
   and decoding where the platform offers it.
5. **Detailed performance analysis**: measure input latency, frame rate,
   memory use and peaks, CPU use and peaks, and system calls for the desktop
   app and the browser client, in idle, chat and call scenarios, and track
   them in CI next to the existing benchmarks.
6. **Dependency updates**: move every dependency (crates, pnpm packages,
   container base images) and every GitHub Action to its latest release,
   including major versions that need code changes, and keep them current
   with Dependabot.
7. **Post-quantum encryption**: check what is already quantum-safe (the
   relay links negotiate the hybrid X25519MLKEM768 key exchange; the
   symmetric layers use AES-256) and add the rest: PQXDH with ML-KEM-768 for
   new sessions and a hybrid ratchet, on desktop and in the browser.
8. **Installers and updates**: a Windows installer, Linux packages, and an
   in-app updater that installs signed releases.
9. **Formal verification**: prove the key properties of the design and of
   the code. For the protocols, a model in a protocol prover (ProVerif or
   Tamarin): secrecy and authentication of X3DH and the Double Ratchet,
   integrity of files and sender keys. For the code, study
   [Aeneas](https://github.com/AeneasVerif/aeneas), which translates safe
   Rust (through Charon) into a pure Lean model: a candidate to prove in
   Lean that the parsers, the replay window, the file chunking and the
   client's state machine behave as specified (no message lost or
   duplicated).
10. **Coverage and benchmarks**: measure test coverage in CI
    (`cargo llvm-cov`, native and wasm where possible), publish it on every
    pull request and fail on a drop; add micro-benchmarks for the hot paths
    (ratchet, sender keys, media and file encryption, framing, the jitter
    buffer and DSP) and compare each pull request with `main`, so a
    performance regression shows up before it merges, alongside the existing
    end-to-end performance gates.
11. **Documentation rewrite**: a documentation site built with
    [Starlight](https://starlight.astro.build/) (Astro, pnpm), published
    from CI, with every page short, plain and easy to follow: Mermaid
    diagrams for the architecture, the protocols and the message flows, and
    GitHub Markdown features (alerts, tables, collapsible details, task
    lists) in the pages that stay in the repository.
12. **Very bad networks**: keep calls usable on 16 kb/s links and under heavy
    loss (a lifeline mode at 6 to 8 kb/s, connecting on slow links, better
    recovery), reach the relay through HTTP proxies and from browsers without
    UDP, and fall back to voice messages when no real-time call can work. See
    the [study](https://mgl.github.io/hearth/reference/bad-networks/).
