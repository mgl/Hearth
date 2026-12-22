# Roadmap

What comes next, roughly in this order. What is already there is in the
[changelog](CHANGELOG.md).

1. **Less metadata for the relay**. Messages are already sent, and files
   downloaded, over an anonymous connection. Next: anonymous uploads and
   anonymous voice rooms. See
   [known limits](https://mgl.github.io/hearth/reference/security/#known-limits).
2. **Installers and updates**: a Windows installer, Linux packages, and an
   in-app updater that installs signed releases.
3. **What people expect of a chat and call app**. First, strangers: message
   requests to accept or refuse, blocked IDs, and who may call or add you to
   a group. Then notifications and a ringtone, replies, reactions, edits and
   deletions, search, muted and pinned conversations, missed calls, push to
   talk, a volume for each person, and a profile you can back up and move.
4. **Detailed performance analysis**: input latency, frame rate, memory, CPU
   and system calls of the desktop app and the browser client, idle, in a
   chat and in a call, tracked in CI; and micro-benchmarks of the hot paths
   (encryption, framing, the jitter buffer), compared with `main` on every
   pull request.
5. **Video calls and screen sharing**, 1:1 and in groups, end-to-end
   encrypted, with hardware encoding and decoding where the platform has it.
6. **Several relays**, for capacity and availability: messages, prekeys,
   offline queues and voice rooms routed or shared across them, and a Helm
   chart that scales out.
7. **Several devices per identity**.
8. **Formal verification** of the design and of the code. For the protocols,
   a model in ProVerif or Tamarin: secrecy and authentication of PQXDH and
   the Double Ratchet, integrity of files and sender keys. For the code,
   [Aeneas](https://github.com/AeneasVerif/aeneas), which translates safe
   Rust into Lean, is a candidate to prove that the parsers, the replay
   window, the file chunking and the client's state machine behave as
   specified.

Smaller:

- Networks behind proxies set by a script (PAC) or that ask for a Windows
  sign-in (NTLM). See
  [very bad networks](https://mgl.github.io/hearth/reference/bad-networks/).
- Post-quantum signatures, sealing and ratchet: the contents of messages are
  already protected.
