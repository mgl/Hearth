---
title: Networks and proxies
description: What Hearth does behind a firewall or an HTTP proxy, and how to choose the proxy.
---

If your network blocks UDP, Hearth goes through TCP by itself. If it only lets
traffic out through an HTTP proxy, the desktop app goes through that proxy. The
proxy sees the relay's address, not what you send.

## The proxy of the computer

By default (**Same as this computer**), Hearth uses the proxy set in Windows,
macOS or your Linux desktop, chosen by a script (PAC) or not. The environment
variables `HTTPS_PROXY` and `NO_PROXY` come before it.

On Windows, Hearth signs in to the proxy with your Windows session if asked to,
unless the network announced the proxy by itself (*Automatically detect
settings*): anyone on the network could have.

## Another proxy

1. Choose **Another proxy** in **Settings › Connection**, or **Set a proxy…**
   when Hearth first starts.
2. Type its address and port, for example `proxy.example.com:3128`.
3. If it asks for a password, add your user name (`DOMAIN\name` for a Windows
   account) and the password, which is kept in your encrypted profile.

Hearth then goes only through that proxy, for calls and updates too, and stays
offline if it does not work. A password that the proxy refuses is not sent again
for 15 minutes, so that your account does not get locked.

**No proxy** ignores the one of the computer.
