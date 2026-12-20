# Security policy

Hearth is end-to-end encrypted chat and voice. Vulnerability reports are very
welcome.

## Reporting a vulnerability

Report privately through
[GitHub security advisories](https://github.com/mgl/hearth/security/advisories/new).
Do not open a public issue, pull request or discussion.

Include what you can:

- the affected component (client core, cryptography, relay, browser build,
  deployment) and version or commit;
- the impact, such as reading content, impersonating an identity, learning
  metadata, or denying service;
- steps or code to reproduce it.

You will get an answer within 7 days. We will agree on a disclosure date with
you, normally within 90 days of the report, and credit you in the advisory
unless you prefer otherwise.

## Scope

In scope:

- anything that lets the relay, the network or another user read messages or
  call audio, forge or replay them, or impersonate an identity;
- the relay learning more than the metadata listed in
  [known limits](https://mgl.github.io/hearth/reference/security/#known-limits);
- leaks of keys or plaintext at rest, in logs or in telemetry;
- crashes or resource exhaustion of the relay from a remote client;
- weaknesses in the container images, the Helm chart or the release process.

The [known limits](https://mgl.github.io/hearth/reference/security/#known-limits) themselves are not
vulnerabilities, but a way to exploit them beyond what the page describes is.

## Supported versions

Only the latest release receives security fixes.

## Design

[docs/security.md](https://mgl.github.io/hearth/reference/security/) describes the protocol, the threat model
and the known limits. The code has not been audited by a third party yet.
