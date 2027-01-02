# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

The first release. Clos has:

- **Conversations** between two people, and groups with text channels, several
  administrators, invite links and pictures.
- **Invite links** that open in any messenger, also as a QR code: they lead to a
  page that opens the app or the browser version, with the invitation filled in.
  On first launch it leaves only a name to type. Without one, Clos takes the
  address of a relay, or shows how to set one up.
- **Roles and moderation** in groups: roles with a color, channels that only some
  read or write in, moderators who delete messages, remove and ban members. Who
  joins gets the last 200 messages and the pinned ones, if the group wants it.
- **Large groups**: up to 1,000 members, 100 channels, 50 voice rooms and 50
  roles. A message costs each member the same whatever their number.
- **What takes time shows how far it is**, and never holds the window: the
  invitations of a large group and the first message there, member by member,
  photos being prepared, files, the copy of a profile to another device, backups
  and passphrases.
- **Messages** that can be edited, deleted, pinned, searched, reacted to,
  replied to, quoted, selected and copied, marked as unread, or set to disappear.
  Read receipts, off by default. The pictures, files and pinned messages of each
  conversation and channel, in one place. Mentions, requests from
  strangers, and every emoji, found by name or typed as `:name:`. Bold, italic,
  struck out, code, quoted lines, and passages hidden until they are clicked.
  Messages can be forwarded, a link shows the title and picture of its page,
  what is being written is kept, and a search can be narrowed by person, date and
  content. An optional sign that someone is typing.
- **Profiles**: click a face or a name to see who it is, write to them or call
  them. A right click offers what can be done with a person, a message or a
  picture. Once you compared your safety numbers, mark a contact as verified.
- **Groups run by their admins**: name others, or remove someone after a
  confirmation, from the menu beside each member. An admin who leaves gives
  the role up first, and the invite link changes when an admin loses the role.
- **Statuses**: a few words beside your name, and who is online among your
  contacts and in your groups. Showing when you are online is off by default.
- **Privacy choices**: who can send you a request, add you to a group or call
  you, and a lock that asks for the passphrase again when you are away.
- **Private relays**: whoever runs a relay can choose who uses it. People ask to
  join from their app, and an operator accepts, refuses or removes them, in the
  app or with a command. The relay reads nothing else from those it has not let
  in, and a device that its owner removes is out like a person. A request
  shows a code of sixteen characters to compare, which nobody else can have.
- **Several relays** in one app, side by side: a bar at the left goes from one
  to another, or a menu when you hide it, and messages and calls arrive from all
  of them. Each relay knows you under another identity, and can announce its name.
- **Several profiles** on one computer, home and work say: each has its own
  relays, contacts, settings and passphrase, and opens in its own window, so
  that two can be open at once. Nothing links one to another.
- **Files** up to 5 GB, or the limit of the relay, that go on after a cut or a
  restart. Images to look at up close, GIFs that play, and voice messages.
  Videos and sounds play in the conversation, once clicked, on the graphics card
  when it can.
  Something can be said with a photo before it leaves.
  Photos lose the place where they were taken and what else they hide, and large
  ones are made smaller, unless you send the original.
- **Calls** between two, and several voice rooms in each group, with camera,
  screen sharing with its sound, push-to-talk, echo cancellation and neural noise
  suppression. A trial of the microphone plays what the others would hear, and
  the microphone and the speakers each have a volume. In the apps, a video can
  have its own window. A shared screen is sharp, for text, or smooth, for a film
  or a game, and the apps for Windows and macOS show a small picture of each
  one to choose from.
  Video takes the best codec that everyone in the call reads (AV1, HEVC or
  H.264), on the graphics card when it can. They hold on slow and lossy
  networks, without UDP, and through an HTTP proxy, that of the system or
  another. Everyone gets the sound and the video that their own connection can
  take: a poor one does not lower what the others get. A video shown small
  comes in no more detail than can be seen, which leaves more of a connection
  to those shown large. In a call of more than 8, the relay forwards the voices
  of those who talk only, three at once, and who is not heard for that is told.
  Everyone who can hear a call is shown in it. Someone who enters an empty
  voice room is told to the others, without a sound.
- **Discreet connections**: to the network, the app talks to its relay as a
  browser does to a web site. Nothing in clear names Clos.
- **Little traffic**: an app that waits sends and receives about 1 kB a minute,
  a message names its recipients to the relay once for a connection, and a start
  sends the list of your devices only when it is due. A test holds each action to
  a number of bytes.
- **Bots and webhooks**: a bot is a member that a program of yours runs, in any
  language, on your own machine. The app gives it only its commands, its mentions
  and the answers to it, unless an administrator lets it read everything, which
  the group is told. Bots have commands with options, buttons, menus, forms and
  cards, answer one person alone, welcome newcomers, give the roles left to them
  and moderate. Kits in Python, TypeScript, Go and Rust, and one command,
  `clos-bot new`, for a bot that works, with instructions for the AI that you
  have write it. Bots written for Discord with discord.py or discord.js run
  without a change, as far as Clos has what they use, and nothing goes to
  Discord.
- **Identities** without an account, on up to eight devices, with backups and
  an optional passphrase. A backup can be made each day by itself, in a folder
  you choose or online: in OneDrive, iCloud Drive, Google Drive or Dropbox when
  they are on the computer, or in any S3 storage, which only gets the sealed
  file. Clos reminds you when you have none or an old one. Each
  version opens the profiles and backups of those before it. A device is added
  with a code and six digits to compare on both: the copy of the profile is
  for the two devices that show the same digits, and nobody else. A code whose
  digits differed serves no more: the new device asks for another.
- **End-to-end encryption** of all of it: PQXDH, the Double Ratchet, sender
  keys and sealed envelopes. Encryption and signatures also hold against quantum
  computers: in a conversation, each new ML-KEM secret is tied to the exchange
  that made it. The relay is not told who sends a message, who
  uploads a file, or who is in a call. The protocols are proved in ProVerif, and
  parts of the code in Lean.
- **Relays that are easy to look after**: a relay tells its operator, on a phone
  or in a messenger, when something is full, slow or failing, and what to do about
  it. `clos-server status` shows how it does, `maintenance` announces a stop to
  everyone in their app, and `backup` copies the keys that make the relay. The
  app says when its relay is slow, full or stopped for maintenance. Files leave
  room on the disk for messages.
- **Protection against abuse**: limits for each network on the relay, which
  also holds modified apps to what Clos's apps do, a mailbox that strangers
  cannot fill, and an app that neither a flood nor a message made to crash it
  stops. Whoever sends or misses a message that a limit stopped is told. Clos
  warns before it opens a link that passes for another site, or saves a file that
  can run a program.
- **Antivirus check of files**, off by default: on Windows, the antivirus of the
  computer looks at each file received before it is saved, and the file shows
  it. One with a virus is saved only after a warning. Everywhere, a button
  opens the page of a program on VirusTotal by its fingerprint.
- **Notifications** for all messages, only those that mention you, or none: in
  general for contacts and for groups, and for one conversation. `@everyone`
  names a whole group, and each member decides whether it counts. Browsers and
  the Android app notify when Clos is closed too, if you turn it on: the relay
  wakes them through their push service, which learns nothing of the messages.
- **Its window closed**, Clos goes on: calls are not cut, messages and calls
  still notify, and an icon near the clock, or in the menu bar of macOS, brings
  the window back as it was. On Windows, a small window shows who calls for as
  long as it rings. Clos then uses less memory and next to no processor time.
  A setting makes closing quit instead, and another starts Clos that way when
  you log in.
- **Settings** for what people like differently: size of texts, clock, what
  Enter does, pictures, folder of saved files, how many messages are kept,
  volume of notifications, quality of videos, and when those of a call stop
  because you are away. Every keyboard shortcut is listed there, and Ctrl+/
  opens the list. You choose the keys of most of them, or leave one without
  any; Clos says so when keys already do something else.
- **Without a mouse or a screen**: everything is reached with the keyboard, and
  the apps for Windows, macOS and Linux tell a screen reader the name and the
  role of what they show. The page in a browser does not yet.
- **Apps** for Windows, macOS and Linux, and for browsers, on a page
  that works with any relay that has a certificate for browsers. Older browsers
  are told what to use instead. All in English,
  Chinese, French, German, Japanese, Korean, Polish, Portuguese, Russian and
  Spanish. A light and a dark theme, sounds for calls and messages, a title
  bar in the app's colors, and one pane at a time in a narrow window.
  However many contacts there are, the groups and their channels stay in sight
  below the last ones you wrote to.
  The page also fits a phone: its keyboard, its long press and its back button.
  It can be installed like an app, and opens without a network. It also runs in
  Firefox, in Safari 26.4, and on the home screen of an iPhone.
  An Android prototype, in the same languages and to build from source, reads
  and writes messages, with their formatting, makes voice calls, and notifies of
  messages and calls.
- **Installation in one step**: one click on Windows, a disk image or one
  command on macOS, one command or a package on Linux.
- **An uninstaller that looks after your profile**: from the settings, from
  Windows, or `clos --uninstall`. It says what backup you have and makes one
  before it goes on, removes the program, its shortcuts, the start at login,
  its updates and its logs, and keeps your profile unless you ask twice to
  delete it. Your backups are never touched.
- **Updates that install themselves**: signed, downloaded in the background,
  and put in place at the next start. A version that fails to start twice
  gives its place back to the one before. A version before a release, such as
  `1.2.0-rc.1`, takes that release and those after it, never an older one.
- **A log file** in the desktop app, to find out what went wrong. It holds
  nothing of what you write, to whom, or your keys, and is sent to nobody.
- **A relay** configured by one file, that runs alone or with others as one
  service, with metrics, alerts, a dashboard, container images and a Helm chart.
  Its log alone says how it does, and warns before a limit is reached.
  It keeps files on its disk or in an S3 bucket, for as long as you choose, and
  messages too.
