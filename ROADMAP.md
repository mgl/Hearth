# Roadmap

What comes next. What is already there is in the [changelog](CHANGELOG.md).

- **First release**: signed desktop packages, container images and the Helm
  chart. The release process is ready; the signing key is not.
- **Android app**: notifications and calls. The prototype reads and writes
  messages while it is open.
- **Relays for many users**: how relays share their state and storage, tested
  under heavy load.
- **Hardware video**: encoding and decoding on the graphics card in the desktop
  app, and the sound of a shared screen.
- **Independent audit** of the cryptography.
- **Verification of the code.** The protocols are
  [proved in ProVerif](formal/README.md). What remains is the code: with
  [Aeneas](https://github.com/AeneasVerif/aeneas), which translates safe Rust
  into Lean, prove that the parsers, the replay window, the file chunking and
  the client's state machine behave as specified. Also the unlinkability of
  upload tokens, and that a message is taken once.
- **Post-quantum signatures, sealing and ratchet.** The contents of messages
  are already protected.
