---
title: Profile and contacts
description: Your identity, invite links, contacts, requests, blocking and safety numbers.
---

## Your profile

The first time Clos starts, it creates your identity on this device and
asks for your name and a relay. You can change your name and add a picture in
the settings (<kbd>Ctrl</kbd>+<kbd>,</kbd>). Both are only sent, encrypted, to
your contacts and to the members of your groups.

The **relay** is the server that carries your encrypted messages and calls:
`host:port`, for example `relay.example.org:7443`. You and your contacts must
use the same one. If a friend sent you an invite link, open it, or paste it:
Clos takes their relay and adds them as a contact. Otherwise
[set one up in five minutes](../../start/relay/). Change it in the settings; the browser version
uses the relay of the page it was opened from.

Your **ID** is how people reach you: a base58 string derived from your public
key. It is not secret.

There is no account, and nobody asks who you are. Your identity is the private
key in your profile folder. If you lose it, only a
[backup](../devices/#back-up-and-move-your-profile) brings it back.

| System | Profile folder |
|---|---|
| Linux | `~/.local/share/clos` |
| macOS | `~/Library/Application Support/clos` |
| Windows | `%LOCALAPPDATA%\clos` |
| Browser | the site's storage (IndexedDB) |

**Several profiles**: to keep separate identities on one computer, for home
and work for example, open the menu on the name of the relay, then **Profiles…**, and create
another. Each profile has its own relays, contacts, settings and passphrase,
and opens in its own window: both can be open at once. Nothing links one to
another, and their names stay on your computer. The others are in `profiles`
inside the folder above; `clos --profile=<folder name>` opens one directly.
Clos starts on the main profile, and so do invite links. Deleting a profile
there removes it from this computer for good.

**Passphrase**: without one, anyone who can read the folder can open your
profile. Set it in **Settings › Security**: Clos then asks for it
at each start, and can [lock](../settings/#lock-clos) while it runs. Nobody can
recover a forgotten passphrase. On the desktop, `CLOS_PASSPHRASE` gives it
without the prompt; Clos takes it out of its environment at start, so that
the programs it opens, a browser for a link, do not get it.

## Invite a friend

Click **Invite a friend**, next to your name at the bottom left, and send
the link to your friend any way you like, or show them the QR code. The link
leads to a page that opens Clos. If your friend does not have it, the page says
how to install it, and also opens the browser version. The invitation is then
filled in:

- on first launch, Clos only asks for their name: they join your relay and have
  you as a contact in one step;
- later, it shows whom the link is about, and adds you once they agree. If they
  use another relay, Clos offers to [add yours](../relays/) beside it.

A link can also be pasted, in the first window or in **Add contact**
(<kbd>Ctrl</kbd>+<kbd>N</kbd>), which takes a bare ID and
[links to groups](../groups/#invite-with-a-link) too.

It looks like `https://mgl.github.io/clos/invite/#add/7Hq3…?relay=relay.example.org:7443&pin=…&name=Alice`
and holds your ID, your relay, the fingerprint of the relay's certificate and your
name. All this comes after the `#`, which browsers do not send: whoever hosts the
page learns neither who invites nor whom. With the fingerprint, your friend's app
accepts your relay only with that certificate, from the first connection.

Without the page, the same link opens the app alone when it starts with
`clos://` in place of `https://…/#`. The packages register these links: the
macOS app on its first launch, the Windows app at each start, and `install.sh` on
Linux (through `xdg-mime`). Either can be given as the app's argument:
`clos 'clos://add/…'`. Each profile runs in one app at a time: a second
launch hands its link to the open app and exits.

## Contacts

**Add a contact**: <kbd>Ctrl</kbd>+<kbd>N</kbd>, paste their link or their ID, and
give them a name. That name is yours alone. Without one, Clos shows the name they
gave themselves, with a **(?)**, once they write: rename them to say that you know
who it is.

When someone who is not in your contacts writes to you, or adds you to a
group, it waits under **Requests**, at the top of the sidebar:

- **Accept** makes them a contact, or joins the group.
- **Refuse** deletes the conversation, or leaves the group. They can ask
  again.
- **Block** also drops whatever they send from then on.

Until you accept, they cannot call you, the pictures they send are not
downloaded, and the name they announce is shown with a **(?)**. At most 100 requests
wait at once: those of new strangers are dropped until you answer some.
[Who can reach you](#who-can-reach-you) lets you refuse them all.

**See who someone is**: click their face or their name, in a message, a group or
a voice room. Their profile has a button to write to them, which adds them to
your contacts, and one to call a contact. A right click offers the same, and to
rename them.

**Block someone**: in their profile, or in the list of a group's members. You receive nothing from them any more: no
messages, calls or invitations, and in the groups you share, neither what
they write nor their voice. They are not told, and still receive what you
write in those groups. **Settings › Privacy** lists them and
unblocks them; adding them as a contact does too. Your app does the blocking:
the relay cannot tell who writes to you, and knows nothing of your list.

To remove a contact, open the conversation's details (<kbd>Ctrl</kbd>+<kbd>I</kbd>)
and choose **Remove contact**.

## Who can reach you

**Settings › Privacy** has three choices, shared by all your
devices:

| Choice | Options |
|---|---|
| **Who can send me a request** | **Everyone** (default), or **Nobody**: only people you add can write to you |
| **Who can add me to a group** | **My contacts** (default), at once; **Ask me each time**: every invitation waits under **Requests**; **Nobody**: you only join with a link |
| **Who can call me** | **My contacts** (default), or **Only those I choose**, in the list below or in the details of a contact |

- With **Nobody** for requests, your invite link is not enough: add your friend
  too. Requests that already wait stay.
- Members of your groups who are not your contacts count as strangers when they
  write to you alone. What they say in the group still reaches you.
- A call that does not ring shows in the conversation as missed. The voice
  channels of groups are not concerned: they never ring.
- The settings count how many people your choices turned away.

What the others see:

- **A stranger you refuse** is not told, since an answer would say that your ID is
  in use. Their app says that you have not answered, and that you may take no
  requests.
- **A contact whose call does not ring** hears it ring, then reads that you may be
  away or not be taking calls.
- **A contact who adds you to a group** you refuse is told to send you a link.

## Verify a contact

Each conversation has a 60-digit **safety number**, shown in the details
(<kbd>Ctrl</kbd>+<kbd>I</kbd>). You and your contact see the same number only
if nobody, the relay included, has put their own keys between you. Compare it
in person, or over a call where you recognize each other's voice.

If it matches, turn on **We compared it, and it matches** below it. A shield then
stands beside their name, on all your devices.
