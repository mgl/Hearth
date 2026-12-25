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
  [proved in ProVerif](formal/README.md), and the media and record parsers, the
  replay window, the files and the rules of a group's administrators
  [in Lean](formal/README.md#the-code), from the Rust code. What remains: that a
  first message is taken once, and more of the client's state machine.
- **Changes of a group signed by who makes them**, so that no administrator
  can claim one by another ([why](formal/README.md#what-they-found)).
- **Post-quantum signatures, sealing and ratchet.** The contents of messages
  are already protected.
