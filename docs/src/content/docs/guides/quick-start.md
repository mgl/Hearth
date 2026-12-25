---
title: Quick start
description: Run a relay and two apps on one computer, then message and call between them, in five minutes.
---

This walk-through runs everything on one computer: a relay, and two copies of
the app with two separate profiles, Alice and Bob. It takes about five
minutes, once built. To use Hearth with other people, put the relay where they can reach
it: see [Deploy a relay](../deploy/).

:::tip[In a hurry?]
`git clone https://github.com/mgl/hearth && hearth/scripts/demo.sh` does it all
on Linux and macOS, with friends who write and talk by themselves.
:::

## 1. Start a relay

From a checkout of the repository ([what you need](../build/#requirements)):

```bash
git clone https://github.com/mgl/hearth && cd hearth
cargo build --release
./target/release/hearth-server --listen 127.0.0.1:7443
```

The relay listens on port 7443, UDP for QUIC and TCP for the fallback.

## 2. Start two apps

Start it twice, each time with its own profile folder.

On Linux and macOS:

```bash
HEARTH_DATA=/tmp/hearth-alice ./target/release/hearth &
HEARTH_DATA=/tmp/hearth-bob ./target/release/hearth &
```

On Windows, in PowerShell:

```powershell
$env:HEARTH_DATA = "$env:TEMP\hearth-alice"; Start-Process .\target\release\hearth.exe
$env:HEARTH_DATA = "$env:TEMP\hearth-bob"; Start-Process .\target\release\hearth.exe
```

Each window asks for a name and a relay. In Bob's window, type `Bob` and
`127.0.0.1:7443` as the relay, and press <kbd>Enter</kbd>. The name is sent
only to your contacts, encrypted. Both are saved, and can be changed later in
the settings.

## 3. Invite a friend

1. In Bob's window, click **Copy my invite link**, the button next to Bob's
   name at the bottom left.
2. In Alice's window, type `Alice` as the name and paste Bob's link in the
   relay field, then press <kbd>Enter</kbd>. Alice joins Bob's relay, with its
   certificate fingerprint, and has Bob as a contact.
3. Alice writes a message and presses <kbd>Enter</kbd>.

Later, an invite link (or a bare ID) goes in **Add contact**:
<kbd>Ctrl</kbd>+<kbd>N</kbd> (<kbd>Cmd</kbd>+<kbd>N</kbd> on macOS).

Bob finds Alice's message under **Requests** and clicks **Accept**. They are
now contacts: each sees the other's name, and they can call each other.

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
