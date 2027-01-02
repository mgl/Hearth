---
title: Several relays
description: Run several relays as one service, for more people or so that it goes on when a machine stops.
---

Run several, preferably three, for more people than one machine can take, or so
that the service goes on when a machine stops. Clients connect to any of them,
and reach everyone.

Each queue, device list and file is on two of the relays, and
what a relay held is copied again when it stops: after a few seconds for
messages, after `cluster.copy_files_after` for files. Two relays that stop at
the same moment can take messages and files with them.

Put them on a fast network: a call between relays sends each voice and each
video, up to 4 Mb/s, once to every relay with people in it.

Give all of them the same list and the same secret, and each its own place in
the list:

```toml title="relay.toml"
[cluster]
nodes = ["10.0.0.1:7443", "10.0.0.2:7443", "10.0.0.3:7443"]
node = "10.0.0.1:7443" # this one
secret = "/etc/hearth/cluster-secret"
```

```bash
openssl rand -hex 32 > /etc/hearth/cluster-secret # once, then copy it
```

- **Between them**, the relays talk over UDP on the port of `listen`,
  encrypted. Keep them close to each other, in one data center or region:
  messages cross that network several times. Their clocks must agree, as NTP
  keeps them.
- **Clients** need one address for all. Give a name one DNS record per
  relay: the desktop app tries the next address when one does not answer. Or
  put a load balancer in front that forwards UDP and TCP and keeps each
  connection on one relay; clients' own addresses must reach the relays, for the
  limit per address.
- **The certificate** comes from the secret: every relay has the same, and
  it is not that of the relay you had before. The data folder no longer holds
  it, so back up the secret.
- **To add or remove a relay**, change the list on all of them and restart
  them one after the other, 20 seconds apart. Each brings what it holds to
  where it now belongs. The data folder of one you remove may hold messages
  and files: restart the others first, and stop it last.
- **A private relay**: set `private` on all of them. They share their members and
  requests, and a command on one counts for all.
- `connections.max`, `messages.storage`, the limits per address and
  `files.storage` are for each relay. `files.daily_upload` is for all of them together.

On Kubernetes, `--set relay.replicas=3` does all of this.

A relay that stops cuts its clients off for a moment: they connect to another
within seconds when it shuts down or its machine refuses connections, and in up
to 40 seconds when the machine disappears from the network. Calls resume by
themselves.
