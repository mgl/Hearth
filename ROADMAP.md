# Roadmap

What comes next, roughly in this order. What is already there is in the
[changelog](CHANGELOG.md).

1. **Installers and updates**: a Windows installer, Linux packages, and an
   in-app updater that installs signed releases.
2. **Detailed performance analysis**: input latency, frame rate, memory, CPU
   and system calls of the desktop app and the browser client, idle, in a
   chat and in a call, tracked in CI; and micro-benchmarks of the hot paths
   (encryption, framing, the jitter buffer), compared with `main` on every
   pull request.
3. **Hardware video**: encoding and decoding by the graphics card in the
   desktop app, where the platform has it, and the sound of a shared screen.
4. **Several relays**, for capacity and availability: messages, prekeys,
   offline queues and voice rooms routed or shared across them, and a Helm
   chart that scales out.
5. **Formal verification of the code.** The protocols are modelled and
   proved in ProVerif ([formal/](formal/README.md)). What remains is the
   code: [Aeneas](https://github.com/AeneasVerif/aeneas), which translates
   safe Rust into Lean, is a candidate to prove that the parsers, the replay
   window, the file chunking and the client's state machine behave as
   specified. Also left: the unlinkability of upload tokens, and a check
   that a message is taken once, which the ProVerif models leave out.

Smaller:

- Calls where no participant can pass for another: today each participant
  holds the media keys of the others, and a malicious one could make frames
  that the others take as another's, while it is in the call
  ([formal/README.md](formal/README.md#what-the-models-found)). Signed
  frames, or a key per pair of participants, would close it. After video,
  which changes the same code.

- Post-quantum signatures, sealing and ratchet: the contents of messages are
  already protected.
