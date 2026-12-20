---
title: Quick start
description: Run a relay and two apps on one computer, then message and call between them, in five minutes.
---

This walk-through runs everything on one computer: a relay, and two copies of
the app with two separate profiles, Alice and Bob. It takes about five
minutes. To use Hearth with other people, put the relay where they can reach
it: see [Deploy a relay](../deploy/).

## 1. Start a relay

With Docker:

```bash
docker run -d --name hearth-relay -p 7443:7443/udp -p 7443:7443/tcp \
  -v hearth-relay:/data ghcr.io/mgl/hearth-relay:latest
```

Or from a checkout of the repository:

```bash
cargo run --release -p hearth-server -- --listen 127.0.0.1:7443
```

The relay listens on port 7443, UDP for QUIC and TCP for the fallback.

## 2. Start two apps

[Install the desktop app](../install/#desktop-app), then start it twice, each
time with its own profile folder.

On Linux:

```bash
HEARTH_DATA=/tmp/hearth-alice hearth &
HEARTH_DATA=/tmp/hearth-bob hearth &
```

On macOS:

```bash
HEARTH_DATA=/tmp/hearth-alice Hearth.app/Contents/MacOS/hearth &
HEARTH_DATA=/tmp/hearth-bob Hearth.app/Contents/MacOS/hearth &
```

On Windows, in PowerShell:

```powershell
$env:HEARTH_DATA = "$env:TEMP\hearth-alice"; Start-Process .\hearth.exe
$env:HEARTH_DATA = "$env:TEMP\hearth-bob"; Start-Process .\hearth.exe
```

Each window asks for a name and a relay: type `Alice` in one and `Bob` in the
other, and `127.0.0.1:7443` as the relay in both. The name is sent only to
your contacts, encrypted. Both are saved, and can be changed later in the
settings.

## 3. Add a contact

1. In Bob's window, click **Copy my ID**, the button next to Bob's name at the
   bottom left.
2. In Alice's window, press <kbd>Ctrl</kbd>+<kbd>N</kbd> (<kbd>Cmd</kbd>+<kbd>N</kbd>
   on macOS), paste Bob's ID, give him a name that only Alice will see, and
   press <kbd>Enter</kbd>.
3. Alice writes a message and presses <kbd>Enter</kbd>.

Bob sees Alice's message marked **Contact request · reply to accept**. When
Bob replies, they are contacts: each sees the other's name, and they can call
each other.

## 4. Call

In the conversation, click the phone icon at the top right. The other window
shows **Incoming call**: click the phone button (**Answer**). During the call,
the call bar shows a signal icon, good, fair or poor: hover it for the
details. Both sides can mute, deafen or hang up from there.

## 5. Check who you are talking to

Press <kbd>Ctrl</kbd>+<kbd>I</kbd> in the conversation. Both windows show the
same 60-digit **safety number**. With a real contact, compare it in person or
over a channel you trust: if it matches, nobody is in between.

## Next

- [User guide](../user-guide/): groups and channels, voice rooms, files,
  settings.
- [Deploy a relay](../deploy/) for people on other networks.
- [Browser client](../../reference/web/): Hearth in Chromium, with no
  install.
