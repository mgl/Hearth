---
title: A relay in five minutes
description: Set up the small server that your friends share, then invite them.
sidebar:
  label: Set up a relay
---

Friends who talk together share a **relay**: a small server that carries their
messages and calls, and cannot read them. One of you runs it, and the others only
open the link you send them.

You need a machine with Linux that stays on and that the Internet can reach. The
smallest server that a hosting company rents is enough for a group of friends.
[At home](#at-home) works too.

:::note[No release yet]
The image below comes with the first release. Until then, build it on the server
first, which takes about 20 minutes more:

```bash
docker build --target relay -t ghcr.io/mgl/hearth-relay https://github.com/mgl/hearth.git
```
:::

## On a rented server

1. **Open port 7443, for UDP and for TCP**, in the firewall of the company that
   rents you the server, if it has one.

2. **Install Docker** on the server:

   ```bash
   curl -fsSL https://get.docker.com | sudo sh
   ```

3. **Start the relay**. `HEARTH_NAME` is what your friends see at the top of the
   app:

   ```bash
   sudo docker run -d --name hearth-relay --restart unless-stopped \
     -p 7443:7443/udp -p 7443:7443/tcp -v hearth-relay:/data \
     -e HEARTH_NAME="Friday games" ghcr.io/mgl/hearth-relay:latest
   ```

4. **In Hearth**, type your name, choose **I have no link**, and give the address
   of the server with the port: `203.0.113.7:7443`, or
   `relay.example.org:7443` if you have a domain name.

5. **Invite your friends**: click the button beside your name, at the bottom
   left, and send them the link. It brings them to your relay and adds you.

That is all. The relay starts again by itself with the server, and keeps what it
needs in the volume `hearth-relay`: do not delete it, or the apps refuse the relay
until each person accepts it again.

## For friends in a browser

A browser refuses a relay without a certificate that it knows. If some of
your friends do not install the app, you need a domain name that leads to the
server, and port 80 open for the time it takes to get the certificate. On Debian
or Ubuntu, with your own name in place of `relay.example.org`:

```bash
sudo apt install certbot
sudo certbot certonly --standalone -d relay.example.org --deploy-hook \
  'install -D -o 65532 -m 400 -t /etc/hearth "$RENEWED_LINEAGE/fullchain.pem" "$RENEWED_LINEAGE/privkey.pem"'
```

The last part gives the relay a copy that it can read, now and at each renewal.
Then start the relay again with it:

```bash
sudo docker rm -f hearth-relay
sudo docker run -d --name hearth-relay --restart unless-stopped \
  -p 7443:7443/udp -p 7443:7443/tcp -v hearth-relay:/data \
  -v /etc/hearth:/etc/hearth:ro \
  -e HEARTH_BROWSERS_CERTIFICATE=/etc/hearth/fullchain.pem \
  -e HEARTH_BROWSERS_KEY=/etc/hearth/privkey.pem \
  -e HEARTH_BROWSERS_HOSTS=relay.example.org \
  -e HEARTH_NAME="Friday games" ghcr.io/mgl/hearth-relay:latest
```

Use `relay.example.org:7443` in Hearth before you invite anyone: an invite link
holds the address that your own app uses.

## At home

Any computer that stays on will do. In the settings of your Internet box, forward
port 7443, UDP and TCP, to that computer, then give your friends your public
address. Two things can stand in the way:

- **your address changes**: use a dynamic DNS name, which many boxes offer;
- **your provider shares one address between several customers** (CGNAT): nobody
  can then reach you from outside. Ask for an address of your own, or rent a
  server.

## If nobody gets in

`sudo docker logs hearth-relay` says what the relay does.

| What you see | What to check |
|---|---|
| **Offline** in every app | The address and the port, then the firewall: both UDP and TCP on 7443. |
| It works for you at home, for nobody outside | The port is not forwarded, or your provider shares your address. |
| It works in the app, not in a browser | The relay has no [certificate for browsers](#for-friends-in-a-browser). |

## Next

- [Private relay](../../relay/private/): only the people you let in can use it.
- [Deploy a relay](../../relay/deploy/): networks that block UDP, monitoring,
  Kubernetes.
- [Configuration](../../relay/configuration/): size of the files, how long
  messages wait, and every other setting.
