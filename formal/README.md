# Formal verification

The protocols of Clos, modelled in [ProVerif](https://bblanche.gitlabpages.inria.fr/proverif/)
and proved against an attacker who holds the network: the relay, and
anyone on the path. ProVerif either proves a property for any number of
sessions, or shows an attack. Part of the Rust code itself is translated to
Lean and [proved there](#the-code).

```bash
scripts/formal.sh                  # every model and variant, compared with results/
scripts/formal.sh ratchet groups   # some models
scripts/formal.sh pqxdh:kem-broken # one variant of one model
CLOS_BLESS=1 scripts/formal.sh   # record the results again
```

CI runs them on pull requests that touch the models or the code that they
stand for (the files that each model names under "Code:"), and every week
([formal.yml](../.github/workflows/formal.yml)).

## Install ProVerif

ProVerif 2.05, the version CI uses:

```bash
opam install proverif                       # or, from the sources:
sudo apt install ocaml
curl -LO https://bblanche.gitlabpages.inria.fr/proverif/proverif2.05.tar.gz
tar xzf proverif2.05.tar.gz && (cd proverif2.05 && ./build -nointeract)
PROVERIF=$PWD/proverif2.05/proverif scripts/formal.sh
```

## What is proved

[proverif/clos.pvl](proverif/clos.pvl) holds the primitives that every
model shares, each tied to its Rust function. Each model names the code it
stands for at its top.

| Model | Code | Proved | Time |
|---|---|---|---|
| [signature](proverif/signature.pv) | `identity.rs`, `curve.rs` | The hybrid signature: Bob takes a message as signed by an ID only if its owner signed it, whatever public key he is shown, whether Ed25519 or ML-DSA-44 is broken, from the start. No two public keys have the same ID, for an attacker who computes on the curve and finds the number behind any point | 1 s |
| [pqxdh](proverif/pqxdh.pv) | `x3dh.rs`, `ratchet.rs`, `session.rs` | First message and answer stay secret, and each side takes a message as the other's only if the other sent it to them: with a quantum computer at work during the session (`quantum`) or breaking every X25519 key later ("record now, decrypt later"), with ML-KEM broken from the start instead, once both identity keys leak (forward secrecy), and while Alice also starts sessions with someone malicious (`peers`). With the identity key of one side leaked from the start, the other still knows whom it talks to | 2 min |
| [ratchet](proverif/ratchet.pv) | `ratchet.rs` | Four messages, two turns of the ratchet: secret, and taken only as sent; secret once the whole state leaks afterwards (forward secrecy); secret again one turn after a leak (post-compromise security) | 10 s |
| [ratchet-pq](proverif/ratchet-pq.pv) | `ratchet.rs` (`Exchange`, `Shared`) | The same against a quantum computer that knows every X25519 key: forward secrecy, and secret again once an ML-KEM exchange started after the leak has gone both ways. With nothing else binding the halves of an exchange, Bob reads a message only if Alice mixed the secret of the key and the ciphertext that he saw (`rewrap`) | 1 s |
| [seal](proverif/seal.pv) | `seal.rs`, `session.rs`, `x3dh.rs` | What a first envelope holds stays secret, with a quantum computer from the start or with ML-KEM broken instead, once the identity keys leak, and though the same prekey answers handshakes; the message in a later envelope stays secret once the key of the session's envelopes leaks | 20 s |
| [seal-privacy](proverif/seal-privacy.pv) | `seal.rs` | Equivalence: the relay, even with a quantum computer, or with ML-KEM broken instead, cannot tell who sent a first envelope, whether a later one is of a session or a group, or whether two belong together | 1 s |
| [groups](proverif/groups.pv) | `sender_key.rs`, `seal.rs` (`SharedSeal`), group changes in the engine | A removed member reads nothing said while they are out, even if they come back, also when the group counts a new era meanwhile; a newcomer nothing before; no member can pass for another, though all of them hold each other's chain keys, and a tag is good for its message only | 1 s |
| [changes](proverif/changes.pv) | `group.rs`, `delta.rs`, `content.rs` (`respects`), `engine/groups.rs`, `engine/crowd.rs` | A member takes a state or a change of a group only from one of its administrators, as that one made it, for that group; once someone lost the role, nothing from them is taken; the second administrator gives no state in which the first is changed, the number of their changes included | 1 s |
| [channels](proverif/channels.pv) | `rights.rs` (`key_of`, `all_read`), `engine/send.rs`, `engine/groups.rs` | What is said in a channel that only some read stays secret from the other members and the relay, and from a reader who loses the role, is removed, or comes back without it, though they have the secret of the group | 1 s |
| [join](proverif/join.pv) | `api/links.rs`, `engine/groups.rs`, `group.rs` | The relay learns neither the secret of a link nor that of the group; an administrator lets in only who had the link; who joins takes the state of an administrator that the link names, and no other. A link is as good as each of those it names: it is replaced when one loses the role | 1 s |
| [past](proverif/past.pv) | `engine/past.rs`, `engine/groups.rs` | The last messages are given only to who is let in, only by an administrator, and only from channels that the newcomer reads; nothing proves who wrote them | 1 s |
| [files](proverif/files.pv) | `file.rs`, `transfer.rs` | A file stays secret, and is put together only as it was sealed, each chunk of each part in its place | 1 s |
| [media](proverif/media.pv) | `media.rs` | A participant who left hears nothing of the next epoch; packets, voice, video or the sound of a screen, are taken only from the participant who sent them, as the kind, in the version and at the place they were sent, even with someone malicious in the call; the light version of a voice or of a sound has a key of its own, so that it is not read when it goes at the place of the full one | 1 s |
| [devices](proverif/devices.pv) | `devices.rs`, `link.rs`, `engine/linking.rs` | A device counts as Alice's only if her root signed it in, and what it signs as said by her only if it speaks for her (nobody can list her device under another ID). The main device adds only the device on which its code was typed and whose six digits Alice compared; the new device joins only the ID whose main device added it, takes the copy of the profile only from it, and the copy stays secret. All of it holds when someone else has the code and runs the relay, with a quantum computer for X25519 or with ML-KEM broken: the digits cover the keys that the two devices make for the exchange, and the attacker can search for digits without being able to fix a number after it has seen the other. IDs are points of the curve, as in the code, and the attacker finds the number behind any of them | 5 s, mutants up to 2 min |
| [lists](proverif/lists.pv) | `devices.rs`, `engine/devices.rs`, `engine/linking.rs` | Once someone holds the list that takes a device off, that device no longer speaks for its person, whatever list it shows, and is written to no more | 1 s |
| [contacts](proverif/contacts.pv) | `safety.rs`, `api/links.rs`, `engine/people.rs` | Two people who compared their safety numbers take messages only from each other's devices and write to no other key, though the relay changed the links that gave them their IDs | 1 s |
| [record](proverif/record.pv) | `devices.rs`, `identity.rs`, `curve.rs`, `server/src/cluster/front.rs` | The relay keeps at the slot of an ID only what the owner of that ID wrote, though everyone has the ID; whoever reads the record of an ID takes a list only if that ID signed it, from a malicious relay too, with Ed25519 or ML-DSA-44 broken; the ID is not found from what the relay sees; what the writer key signs is of no use as a signature of the identity, nor the reverse | 1 s |
| [record-privacy](proverif/record-privacy.pv) | `devices.rs` | Equivalence: a relay that knows the devices of two people cannot tell whose list a record holds, even with a quantum computer, as long as it has neither ID | 1 s |
| [bots](proverif/bots.pv) | `rights.rs`, `engine/bots.rs`, `engine/send.rs` | A bot limited to what is addressed to it reads nothing else, though it is a member, knows the group's secret and may be in league with the relay; nor what is said after it no longer reads everything | 1 s |
| [wishes](proverif/wishes.pv) | `rights.rs`, `engine/wishes.rs` | A role is given for a bot only by an administrator, only if the role is left to bots, and only as the bot asked | 1 s |
| [tokens](proverif/tokens.pv) | `token.rs`, `wallet.rs`, `net/entries.rs`, `server/src/tokens.rs` | Equivalence: a relay that signs the tokens of two people cannot tell whose token pays for an upload, nor whose entry opens an anonymous connection to a private relay, as long as it shows both the same key. With a key for each anonymous connection it can (`per-connection`, not proved: see [below](#what-the-models-found)) | 1 s |
| [tokens-spend](proverif/tokens-spend.pv) | `token.rs`, `server/src/tokens.rs`, `members.rs`, `cluster/secret.rs` | The relay takes a token only if it evaluated, with the key of that purpose, the nonce of that very token: nobody makes one, no evaluation serves two, at most as many are taken as the relay counted for an identity, and what the key of upload tokens made is no entry, nor the reverse | 1 s |
| [entries](proverif/entries.pv) | `server/src/members.rs`, `conn/door.rs`, `net/entries.rs`, `proto` (`short_code`) | The door of a private relay: someone is served, and given entries, only once accepted; the operator accepts only whom they meant, by a code of 80 bits; an anonymous connection enters with one entry that the relay made for a member; after a person, a device or a guest is gone and the key renewed, they are neither served nor let in, and the others still are | 1 s |
| [delivery](proverif/delivery.pv) | `proto` (`Pass`, `WakeAddress`), `engine/guard.rs`, `server/src/store.rs`, `cluster/owner.rs`, `wake.rs` | The relay marks a message as that of someone known to the recipient only if it came with the pass that counts then: someone who was blocked is a stranger again. A device is woken only for such a message, and the push service takes a request only from the relay that the address was made for | 1 s |
| [cluster](proverif/cluster.pv) | `server/src/cluster/link.rs` | Two relays link only when both prove the secret of the cluster over that very connection, also when the key of their certificate leaks (`cert-leaks`) | 1 s |
| [update](proverif/update.pv) | `release.rs`, `client/src/update.rs` | The desktop app installs a file only if the project released that file, for that system and as that version, above its own, whoever serves the list and the files, and though the release key signs other things. Not that it is the last release: a list has no date | 1 s |
| [vault](proverif/vault.pv) | `store/seal.rs`, `store/history.rs`, `store/state.rs`, `backups.rs`, `engine/backup.rs` | What a profile on disk or a backup file holds stays secret without its passphrase, if it is not guessed; the app opens only a state saved under that passphrase, as the version it was saved as, a page of messages only as the page of the state that lists it, and restores as a backup only what was made as one | 1 s |
| [relay-auth](proverif/relay-auth.pv) | `net/native.rs`, `net/web.rs`, `server/src/conn.rs` | The relay lets Alice in only on a connection that she opened to it: a malicious relay cannot pass her signature on, natively (TLS exporter) or in a browser (nonce and certificate) | 1 s |

[proverif/results](proverif/results) holds what ProVerif answers for each
model and variant. `is true` is a proof, `is false` an attack that ProVerif
found and replayed, `cannot be proved` an attack that it found but could not
replay. Each model also asks that its protocol can run to the end (a query
expected to be `false`): a model that blocks somewhere would prove anything.

## Variants and mutants

A model holds its variants in comments that `scripts/formal.sh` switches on:

```
(*+name            lines that the variant adds,
...                up to a line that holds only
*)
some line  (*-name*)   a line that the variant removes
```

- **Scenarios** show what a property needs: `pqxdh:kci` lets Bob's identity
  key leak, `pqxdh:kci-initiator` Alice's, `pqxdh:peers` has Alice start
  sessions with someone whose keys the attacker holds, `pqxdh:prekeys-leak`
  lets the secrets of Bob's signed prekeys leak later, `pqxdh:quantum` gives the attacker a quantum computer from the
  start, `pqxdh:kem-broken` breaks ML-KEM instead of X25519, `ratchet:fs`
  and `ratchet:pcs` leak the state after or during the conversation,
  `ratchet-pq:rewrap` leaves the halves of an ML-KEM exchange bound by the
  secret alone,
  `devices:code-leaks` shows the code to the attacker, who also has a quantum
  computer for X25519, and `devices:code-leaks-kem` breaks ML-KEM instead
  (all properties hold: the digits and the keys they cover do what the code
  did), `lists:stale` has someone who was never given the later list,
  `lists:stranger` someone who learns the devices from the relay alone (both
  still take the device that was taken off), `contacts:link-seen` a link
  that is read and not changed,
  `groups:carol-honest` keeps the removed member honest while she is in,
  `groups:era` has the group count a new era while she is out,
  `channels:removed` removes a reader from the group and `channels:back`
  lets her come back without the role, `join:link-seen` shows the link to
  the attacker (who is then let in, as with any invitation),
  `join:named-malicious` has the link name a malicious administrator (every
  property fails: a link is as good as each of those it names),
  `past:past-off` is a group that gives nothing to who joins,
  `past:ann-malicious` an administrator who gives a message that nobody
  wrote (it is taken: only who gave the messages vouches for them),
  `wishes:bot-malicious` a bot that asks for anything,
  `tokens:two-keys` and `tokens:per-connection` are a relay with a key for
  each person, or for each anonymous connection (it then tells them apart),
  `entries:passed-on` a member who gives an entry to someone else (it lets
  them in: an entry is the bearer's), `cluster:cert-leaks` lets the key of a
  cluster's certificate leak, not its secret,
  `record:quantum` lets a quantum computer write where a list is kept (it
  cannot make a list that anyone takes), `record:related` has both keys
  that come from one secret sign whatever the attacker asks,
  `record-privacy:guessed` gives the relay an ID to check.
- **Mutants**, named `m-…`, each drop one check or one input that the code
  has: the ML-KEM key under the signature of the signed prekey, the ML-KEM
  secret in the session key, the rotation
  of keys when someone leaves, the chunk index of a file, the key of its own for video, the exporter in
  the relay sign-in, each input of the hash that makes an ID, the relay's
  check of who signed a record, the number that hides an ID in the key that
  writes its record, the key and the ciphertext of an ML-KEM exchange in
  what the ratchet mixes (`ratchet-pq:m-secret-alone`), the keys of the two
  devices in the digits and in the key of the copy (`devices:m-digits-no-keys`,
  `m-copy-under-code`), the new key of a channel when a reader leaves the
  group (`channels:m-key-kept`), the rule that a change of an administrator
  is taken from that one alone (`changes:m-told-for-another`), the length of
  the code of a request to join and the new key of entries when a person, a
  device or a guest goes (`entries:m-short-code`, `m-no-renew`), the answer
  of the relay that accepts a link and the connection under both codes
  (`cluster:m-no-answer`, `m-no-exporter`), and so on. The script fails if a mutant breaks no
  property that holds without it (or with the variant that a line
  `(*@ m-name: variant *)` names): every check that the code makes is seen
  by the model, and needed.

## What the models found

- **A replayed first message reopened a session (fixed).** Without a
  one-time prekey, nothing in a first message is used up: the responder
  refused a replay only while the session it created was among the last
  three with that peer (`session.rs`, `origin`). A relay that replayed it
  later made the responder decrypt it again and open the old session
  anew, in which it then wrote, and which the other side may no longer
  have. ProVerif cannot prove that a message is taken once by a party
  whose memory is bounded, which led to the case; the test
  `a_first_message_is_never_taken_twice` (`session.rs`) reproduced it. The
  prekey store now remembers the first messages taken under each signed
  prekey (up to 4,096 each), as long as it keeps that prekey, which is
  [proved on the code](#the-code).
- **A participant of a call could make frames that others took as another
  participant's (fixed).** Media keys are symmetric: each participant gives
  its key to the others, who could then seal frames under it and speak in
  another's name for as long as that key served. Each packet of a call of
  three or more now ends with a proof for each of the others, under a key
  that only the sender and that one share ([media](proverif/media.pv),
  first query, and the mutants `m-no-proof` and `m-shared-proof`).
- **Key compromise impersonation (fixed).** As in X3DH, whoever had Bob's
  identity key could start a session with him in anyone's name. Alice now
  signs the handshake, and Bob knows who starts a session whatever leaked of
  his (`pqxdh:kci`, mutant `m-no-sig`).
- **Sealed envelopes had no forward secrecy for the sender's identity
  (fixed).** They were sealed to Bob's identity key: whoever got it later, or
  broke X25519, learnt who had written to him. The first ones are now sealed
  to his signed prekey, with ML-KEM too, and prekeys are replaced and
  forgotten; the others are sealed under a key of the session.
- **The copy of a profile rested on the link code alone (fixed).** The six
  digits kept out a device that the person had not compared, but the copy
  travelled under keys made from the code. Each device now makes keys for
  the exchange, the digits cover them, and the copy goes under the key they
  give (`devices:code-leaks`, mutants `m-copy-under-code` and
  `m-digits-no-keys`). A new device also shows the digits of a code once:
  after digits that differed, it asks for another code.
- **A reader who left a group kept the keys of its channels (fixed).** The
  group takes a new secret when a member leaves, which every member who
  stays is given, also those who do not read a channel. The writers of a
  channel that only some read now take a new key for it once someone who
  had the key is gone and some member does not read it
  (`channels:removed`, `channels:back`, mutant `m-key-kept`).
- **What an administrator did is taken from that one alone (fixed).** A
  list counts the changes of each administrator, and nothing signs them: a
  member used to take, from any administrator, a state that told of a
  change by one named before. A member now takes a state only if it leaves
  every administrator named before its sender as they are, the count
  included (`changes`, fourth query, mutant `m-told-for-another`;
  `first_hand` in [Admins](aeneas/Clos/Client/Admins.lean); `first_stays`
  and `demotion_prevails` in [Changes](aeneas/Clos/Client/Changes.lean)).
  A state made from a change that a member lacks waits for it, and of two
  states that wait from one sender the later is kept. The price: an
  administrator who leaves gives the role up first, and the last one names
  another before. What stays open: one who is never online again stays on
  the list, and only one named before can take the role from them; if all
  the administrators leave at the same moment, each before hearing of the
  others, the group can be left with one who is gone; and an administrator
  who took the role from all the others can still tell different members
  different states.
- **An invite link outlived the role of those it names (fixed).** Who joins
  takes as the group the first state that comes from an administrator named
  by the link (`join:named-malicious`). The link is now replaced when one
  of them loses the role, and a refusal by one of those named ends the
  request, or is shown if a state was taken already. What stays open: a
  link is not signed, so someone it names who still runs the group, or who
  answers first and alone to an old link, decides what the group is for
  who joins; the order of the answers is the relay's.
- **The ML-KEM secret of a turn was mixed alone (fixed).** The root key of
  the ratchet took the secret without the key and the ciphertext of its
  exchange, which only the signed headers tied to it. The secret is now
  hashed with both before it is mixed (`ratchet-pq:rewrap`, mutant
  `m-secret-alone`).
- **The code of a request to join a private relay had 32 bits (fixed).**
  Someone could make an identity with the code of another, for an operator
  to accept. A code now shows 80 bits of the identity, in sixteen
  characters (`entries`, first property, mutant `m-short-code`).
- **A device taken off, and a guest whose time was over, still entered a
  private relay without saying who they were (fixed).** The key of entries
  was renewed only when a person was removed. It now is for a device and a
  guest too (`entries`, third property, mutant `m-no-renew`), and the
  relays of a cluster count and take the entries of an identity once
  between them.
- **Only one of two relays proved the secret of their cluster (fixed).**
  The relay that accepted a link showed the certificate alone. It now
  answers with a code of its own over the same connection
  (`cluster`, second property, mutant `m-no-answer`).
- **Versions before a release were compared as three numbers (fixed).**
  The model of updates cannot carry an order, and sent us to read the one
  in the code: it now is that of Semantic Versioning, held by a table of
  versions in the tests of `update.rs`.
- The checks that the models show to be needed are all in the code. Some
  are not needed by any property, given the others: the new device looks
  for itself on the list inside the copy of a profile, which the key of
  the copy already proves to come from its main device; a relay that
  connects to another looks at its certificate, and the name of a relay
  goes under its code, while the two codes over the connection prove more
  (`cluster`). When a member leaves, the group takes a new secret and the
  chains that every member reads go on: the secret alone keeps who left
  out (`groups:m-no-rotation`, `groups:m-same-secret`). The chains of a
  channel that only some read are replaced too, since a member who does
  not read it has that secret (`channels:m-key-kept`).

What the models show and the code does not prevent:

- **A relay with a key per person could tell upload tokens apart.** The
  unlinkability of tokens rests on everyone being given the same key
  (`tokens:two-keys`). The app asks for the key over its anonymous
  connection, so the relay does not know whom it answers; but one that
  guesses it can give that person a key of their own, and know their uploads
  later. The tokens are asked for right after the key, signed in, which helps
  it guess. Nothing in the app compares the key with the one that others
  get.
- **A private relay with a key per anonymous connection can tell whose it
  is** (`tokens:per-connection`: ProVerif answers `cannot be proved`, and
  the link is real). The relay tells each anonymous connection the key of
  the entries that it takes, and can tell each another: the entries that
  are asked for next, signed in, are for that key. The app now asks for
  entries eight at a time and ahead of need, at a moment drawn at random,
  takes only entries made with the key it was told, and stops and tells its
  user after two answers that were not. What remains: the first entries,
  and those that follow a new key, are asked for while a connection waits,
  and a relay can give one person a key of their own every time. The app
  cannot see that a key is the same for all. Keys for a period of time that
  every member is shown alike, or a key that never changes with the period
  as a public input (RFC 9497, POPRF), would close it: both change the
  protocol.
- **A backup file of several profiles is not held together.** Each part is
  sealed; the file puts them end to end. Whoever can write it takes a part
  out, or puts an older backup of the same profile in its place, and the
  restore does not notice (`vault`, sixth query, expected false).
- **An older copy of a profile put back is opened as it is.** Nothing in a
  file says which came last (`vault`, fifth query, expected false). The
  sessions in it then seal other messages under keys that served. A backup
  that is restored does not: it sends with no session that it holds.
- **A passphrase is guessed away from the device**, by whoever has a
  profile or a backup file, as fast as Argon2id lets them (`vault`, fourth
  query, expected false). Only its length and rarity stand against it.
- **A signed list of a release has no date.** Whoever serves the lists can
  answer with an older one: an app then sees no update, or installs a
  release between its own and the last. It never goes below its own
  version (`update`, second query, expected false).

## What the models leave out

- **The symbolic model.** Primitives are perfect, keys are not guessed,
  lengths are not modelled (padding hides them in Clos), nor is nonce
  reuse (each nonce is derived, counted or random), nor timing.
- **The curve.** The models of an ID and of a record
  ([clos.pvl](proverif/clos.pvl)) give the attacker the curve of
  Ed25519 as far as ProVerif takes it: every point is a number times the
  base point, and points and numbers are moved, moved back, multiplied and
  divided by any known number; two points are added. Sums and products are
  not the same in another order, there is no zero and no point of small
  order, and bytes that are no point are left out (their ID is a plain
  hash, and nobody signs with them). An attack that needs one of these is
  not seen. `record-privacy` also leaves out the sum of two points of which
  the attacker knows neither number: with it ProVerif does not finish. That
  a hash does not happen to give the one number that a second key under an
  ID needs is not a matter for a symbolic model: see
  [IDs and the key of a record](#ids-and-the-key-of-a-record).
- **State that grows or rolls back.** ProVerif reasons about any number of
  sessions by forgetting their order. The replay window of calls, that a
  message id or a first message is taken once, and which state of a group
  wins, and that a device keeps a list of devices only until a later one
  comes, are proved [on the code](#the-code). That the relay never replaces
  a record by an older one, and that the versions of the lists that a main
  device signs rise whatever its clock, are proved on a model of those rules
  written by hand ([Lists](aeneas/Clos/Crypto/Lists.lean)), not on their
  code. Nothing tells someone that a later list exists: a relay that
  withholds it keeps them on the old one (`lists:stale`). That a token or
  an entry is taken once is left to the tests (`tokens-spend`).
- **PQXDH** is proved with Alice starting sessions, with Bob and with
  someone malicious, and Bob answering anyone. Alice answering sessions at
  the same time is left out. The ratchet is proved for one
  session of four messages, with leaks at one point; skipped and
  out-of-order messages are not modelled. `ratchet-pq` takes the X25519 part
  as public and starts at a turn that begins an ML-KEM exchange: one turn in
  sixteen (`KEM_TURNS`) does.
- **The first messages of a session.** Until the other side answers, what
  was sent can be read by whoever later gets the secrets of the signed
  prekey while the device still has them (three are kept, so three weeks),
  unless the session had a one-time prekey (`pqxdh:prekeys-leak`). The
  relay chooses whether a session has one.
- **Other forms of an X25519 key.** A public key with a part of small order
  added gives the same result; with that equation ProVerif does not finish.
  The code hashes or authenticates every such key as bytes.
- **Key commitment.** AES-GCM does not bind a ciphertext to one key; the
  models take it that it does. Nothing in the code was found to rely on it.
- **Adding a device**: one code, one main device and one new one; the one
  chance in a million that digits match by luck (each try is a code typed
  and digits that the person saw differ; a new device shows the digits of a
  code once); the address and the ticket that the code gives.
- **Contacts**: the name and the relay of an invite link; safety numbers as
  digits (a hash in the model).
- **Groups**: a group with two administrators at most (`changes`); which of
  two states wins and that a replaced one does not come back, which are in
  Lean; that honest administrators who change a group at the same moment
  end with the same state once states that wait are involved, which is not
  proved; the order in which the answers to a request to join arrive
  (`join`); who wrote the messages given to a newcomer (`past`: only who
  gave them vouches for them).
- **Private relays**: tickets, operators named by operators, the minute
  that an anonymous connection has to show a new entry after someone is
  gone, and every limit of rate and number (`entries`); the time between a
  request for entries and the connection that shows one (`tokens`).
- **Passes and waking**: that all contacts are given the same pass, so one
  of them can give it away; what the relay and the push service can do by
  themselves (mark or wake as they like); TLS to the push service
  (`delivery`).
- **Clusters**: what goes over a link. A relay of a cluster, or whoever has
  its secret, is any user to the others (`cluster`).
- **Updates**: the order of versions (tested in `update.rs`), the download
  and the installer, which puts the version before back when the new one
  does not start.
- **Stored files**: a profile without a passphrase, whose key lies beside
  it; the key of daily backups, which the profile keeps; lengths (`vault`).
- **Hybrid signatures** are proved apart (`signature`): the other models have
  one signature that nobody forges.
- **Deniability.** A signed handshake proves to a third party that its
  author started a session with someone, not what was said in it.
- **The code.** The models are written by hand from the code, and nothing
  ties them to it mechanically: a change to a protocol needs a change to its
  model.

## IDs and the key of a record

An ID is `A + t·G`, where `A` is the Ed25519 key and `t` a SHA-512 of `A`
and of `c`, the SHA-256 of all that the ID stands for. The record of a
device list is signed by `W = h·ID`, `h` a SHA-512 of the ID
(`identity.rs`, `devices.rs`). What holds this up is of three kinds.

| | ProVerif | Lean | On paper | Taken for granted |
|---|---|---|---|---|
| An ID names one public key | `signature`, `devices`: no second key, for an attacker who may pick `A' = ID − t'·G` and knows every number | `second_key_iff`: a second key needs the hash of `A'` and `c'` to be one number, fixed by `A'` and the ID | The hash gives that number with probability `q/2^252` | SHA-512 and SHA-256 as random functions |
| Only the owner writes at the slot of an ID | `record`, but with a quantum computer | `writer`, `sign_verifies`: the key that the owner signs with is the one that a reader computes | | Discrete logarithms are hard |
| Nobody forges a list | `record`, `signature`, `devices`: with Ed25519 or ML-DSA-44 broken | | | One of the two holds |
| The writer key and the identity's do not help each other | `record:related`: nothing turns one signature into the other | `moved_signature`, `one_nonce`: what a hash without the key, or a nonce used twice, would give | Both keys are simulated at once from `A` | Nonces of each key are its own |
| The relay does not find the ID | `record:id-secret`, `record-privacy` | | `W` is a random point until the hash is asked for that ID | SHA-512 as a random function |

**One key for an ID.** Take SHA-512 modulo the order `l` of the curve as a
random function `H` (its values are uniform to within `2^-259`). Let an ID
be `n·G`. Someone who asks `H` for `(A', c')`, with `A' = a'·G`, has a
second key only if the answer is `n − a'` ([Curve.lean](aeneas/Clos/Crypto/Curve.lean)):
one value in `l`, about `2^252`, fixed before the answer is known. If `A'`
is outside the subgroup of `G` no answer fits, and bytes that are no point
get a SHA-256 for an ID, which is a given ID with probability `2^-256`. So
after `q` questions someone has a second key under one of `N` given IDs
with probability `N·q/2^252` at most, plus about `N·q/2^255` for another
key with the same `c`. No number that they know or compute comes into it: the
bound counts questions to the hash, and holds for someone who has every
discrete logarithm. A quantum computer asks in superposition: finding one
`x` among those that a random function marks with probability `1/l` takes
it about `2^126` questions (Grover; `q` questions succeed with probability
`8·(2q+1)²/l` at most, by Theorem 1 of Hülsing, Rijneveld and Song, PKC
2016), against `2^128` for a plain SHA-256. Two keys of one's own with one ID are a collision, found after
about `2^126` questions, or `2^84` by a quantum computer with as much
memory, as for any hash of that size; such keys would both be the
attacker's. `A + H(A, c)·G` is the commitment of Taproot (BIP 341), which
Ruffing proves binding against a quantum computer in the same model
(ePrint 2025/1307).

**Two keys from one secret.** The identity signs with `a` and the writer
with `w = h·(a + t)`; `h` and `t` are public. Someone given `A` alone
computes `W = h·(A + t·G)` and makes signatures of both keys without `a`,
as the proof of Schnorr signatures does: choose the answer `s` and the
challenge `k`, set `R = s·G − k·X`, and let the hash of `(R, X, message)`
be `k`. A forgery under either key then gives its discrete logarithm by
the forking lemma (Pointcheval and Stern, J. Cryptology 2000), so `a`:
forging with both keys at hand is as hard as forging with one, for which
Brendel, Cremers, Jackson and Zhao prove Ed25519 as it is written (IEEE
S&P 2021). This needs what the code has: the nonces of each key come from
a secret of its own (`one_nonce` shows what one nonce for two challenges
costs), and the hash of a signature holds the public key, without which a
signature moves to a key shifted by a known number (`moved_signature`;
Morita, Schuldt, Matsuda, Hanaoka and Iwata, ICISC 2015, show that
Schnorr signatures then fail against related keys). Keys made this way
are in use: Tor signs for `h·A`, `h` a hash of `A` (rend-spec-v3,
appendix A; Hopper, Tor Tech Report 2013-12-001, proves that nobody
forges and nobody links), and BIP 32 and Taproot sign with `a + t`.

**What the relay sees.** As long as nobody asked `H` for the ID, `h` is a
number that nobody knows, and `W = h·ID` a point that says nothing of the
ID. Whoever asks for the right ID finds `W`: `q` guesses find an ID that
is one among `M` with probability `q/M`.

None of these three arguments is checked by a tool.

## The code

[Charon and Aeneas](https://github.com/AeneasVerif/aeneas) translate Rust to
[Lean](https://lean-lang.org), where the proofs in [aeneas/](aeneas) are about
the functions that the app runs, not about a copy: a change to one of them
changes its translation, and the proof fails if it no longer holds.

```bash
scripts/aeneas.sh             # translate, then check the proofs
scripts/aeneas.sh translate   # translate only, to work on the proofs
```

CI runs it on pull requests that touch this code or the proofs, and every week
([aeneas.yml](../.github/workflows/aeneas.yml)). `Clos.lean` fails if a
theorem rests on anything but the axioms of Lean: no `sorry` goes through.

| Proofs | Code | Proved |
|---|---|---|
| [Media](aeneas/Clos/Proto/Media.lean) | `proto/src/media.rs` | A media packet is read if and only if it is one that the writer makes, with a kind and a version that go together, and gives back the same kind, version and fields; a version that the code does not know is refused; reading never panics, whatever the bytes |
| [Record](aeneas/Clos/Proto/Record.lean) | `proto/src/record.rs` | However a stream of records is cut on its way, the reader gives the same records, whole and in order; it never panics |
| [Replay](aeneas/Clos/Crypto/Replay.lean) | `crypto/src/replay.rs` | For any sequence of packets, each counter is taken once at most, and `check` and `mark` never panic |
| [Pad](aeneas/Clos/Crypto/Pad.lean) | `prims.rs` (`pad`, `unpad`) | `unpad` gives back what `pad` was given, and refuses what is not padded |
| [File](aeneas/Clos/Crypto/File.lean) | `crypto/src/file.rs` | What one key seals, up to 100 MiB, comes back the same (a larger file is several parts, of 64 MiB and a key each); what opens is exactly what was sealed, each chunk in its place, with none missing or added; no nonce serves twice for a key; no chunk size or offset overflows |
| [Taken](aeneas/Clos/Crypto/Taken.lean) | `crypto/src/taken.rs` | A first message that was taken is refused as long as its signed prekey is there and fewer than 4,096 others were taken under it, whatever happens under other prekeys; only those that were taken are refused, and memory stays bounded |
| [Seen](aeneas/Clos/Client/Seen.lean) | `client/src/seen.rs` | A message id that was taken is refused as long as fewer than 20,000 others came after it, and memory stays bounded |
| [Admins](aeneas/Clos/Client/Admins.lean) | `client/src/admins.rs` | Whatever the order in which members hear of lists of administrators, all end with the same one; a change replaces the list that it was made from, and those who have that list accept it; nobody takes the role from an administrator named before them, nor tells of a change for one (`first_hand`) |
| [Devices](aeneas/Clos/Crypto/Devices.lean) | `crypto/src/devices.rs` (`replace`) | Whatever lists of devices come for an identity and in whatever order, the one that is kept is of that identity, is never older than it was, and no list that came is later; a list that was replaced never comes back |
| [Chain](aeneas/Clos/Crypto/Chain.lean) | `crypto/src/sender_key.rs` (`step`, `aad`) | Whatever messages come for the chain of a sender in a group and in whatever order, with no bound assumed on their numbers, a message that opened never opens again, 500 keys are kept at most, and each message is opened with the key of its number and no other; the number that no message has is refused and changes nothing (`last_refused`); two messages are bound to the same bytes only if they have the same group, sender, chain and number |
| [Skip](aeneas/Clos/Crypto/Skip.lean) | `crypto/src/ratchet.rs` (`skip`) | For any number, `skip` never panics; it refuses a message more than 1,000 ahead and changes nothing then, keeps 2,000 keys at most, those of the messages skipped, and never goes back |
| [Nonce](aeneas/Clos/Crypto/Nonce.lean) | `crypto/src/media.rs` (`nonce`, `not_before`, `count`) | The nonce of a media packet is its epoch, then its counter: two packets share one only if they have both; with Replay, no nonce opens twice under a key. The counters that a sender gives to its packets go up, wherever the packets are said to start, as long as they fit in 64 bits: no nonce seals twice under a key |
| [Counts](aeneas/Clos/Proto/Counts.lean) | `proto/src/lib.rs` (`blob_tokens`, `blob_chunks`, `blob_chunk_len`, `recipients_at_once`, `payload_fits`) | The chunks of a blob are the blob: none empty, none past the end, as many bytes together; a blob that a relay takes costs the tokens of one request at most; a message that may be sent goes to 256 recipients at most at once and never costs a relay more than one request allows |

Four files are not about translated code. Three are models written by hand
of code that Aeneas does not translate, and nothing ties them to it but the
reading of both:

| Model | Of | Proved |
|---|---|---|
| [Changes](aeneas/Clos/Client/Changes.lean) | `client/src/group.rs` (`take`, `receive`), with the rules of `admins.rs` copied on plain numbers | A state that was replaced never comes back; a change is taken by who has the state it was made from; whatever those named after the first administrator tell, the first keeps the role and the count; a demotion prevails in whatever order it is heard; of two states that wait from one sender the later is kept |
| [Rights](aeneas/Clos/Client/Rights.lean) | `client/src/rights.rs` (the roles that bots give), `engine/wishes.rs` | A bot gives and takes only roles left to bots, never one that moderates, and only as an administrator allowed; nobody comes to moderate by it |
| [Lists](aeneas/Clos/Crypto/Lists.lean) | `sign_devices` (`engine/linking.rs`), `put_record` (`server/src/store.rs`), `get_record` (`cluster/front.rs`) | The versions of the lists that a main device signs rise whatever the clock; a relay never replaces a record by an older one, nor by another of the same version, and of two relays the later record is the answer |

The fourth, [Curve](aeneas/Clos/Crypto/Curve.lean),
proves, for any group whose points are multiplied by numbers, the equalities
that `curve.rs`, `identity.rs` and `devices.rs` rely on: the secret number of
a key that is moved or multiplied, that a signature made with it is checked
with that key, and that a second public key under an ID is a fixed point of
the hash ([IDs and the key of a record](#ids-and-the-key-of-a-record)). None
of the four imports a library, and all are checked with the rest.

### What the proofs trust

- Charon, Aeneas and the kernel of Lean. The Rust compiler is not verified.
- The models of what is not translated, written by hand in
  `Queue.lean`, and `TypesExternal.lean` and `FunsExternal.lean` of each
  crate: functions of the standard library that Aeneas does not know (hash
  sets, ordered maps, queues, some iterators), and the cryptographic
  primitives. Of AES-GCM the proofs use only that the tag adds 16 bytes and
  that two plaintexts never give the same ciphertext under one key, nonce and
  associated data. That nobody else can make a ciphertext that opens is
  ProVerif's side. Of SHA-256, of HMAC-SHA-256 and of what a message key
  opens, nothing is assumed. `kept` of `sender_key.rs`, which finds a key
  with `position` and a closure, is not translated: `FunsExternal.lean` says
  what it does. `GroupKeyStore`, which keeps the chain of a message only if
  it opened, is not translated either: `take` in `Chain.lean` says it again.
- `same` of `prims.rs`, which compares two tags: `FunsExternal.lean` says
  that it tells whether the bytes are the same, not that it takes as long
  wherever they differ.
- Counters that do not overflow, where a theorem says so (`room`). The
  numbers of the messages of a group need no such hypothesis: the chain
  refuses the last number. `Clos.lean` prints the
  axioms that the proofs use and the names that the models leave without a
  definition.

### What they found

- **An administrator could tell of a change by one named before them
  (fixed).** A list counts the changes of each administrator, and nothing
  signs them: so a member now takes a state only if it leaves every
  administrator named before its sender as they are, the count included
  (`first_hand` in [Admins](aeneas/Clos/Client/Admins.lean); `first_stays`
  and `demotion_prevails` in [Changes](aeneas/Clos/Client/Changes.lean)).
  A state made from a change that a member lacks waits for it. The price:
  an administrator who leaves gives the role up first, and one who is never
  online again stays on the list
  ([what stays open](#what-the-models-found)).
- **The proof of a chain assumed that its numbers never ran out (fixed).**
  A chain now ends before its last number, and whoever owns it takes
  another: the hypothesis is gone from
  [Chain](aeneas/Clos/Crypto/Chain.lean).

### What is not proved

The rest of the client: the engine is asynchronous, and works on hash maps and
on the network, which Aeneas does not translate. Also left: sessions and the key
agreement (`session.rs`, `x3dh.rs`), which ask `taken.rs` before they open a
first message and tell it after, and drop the oldest signed prekey with what was
taken under it; the decoding of messages by `serde` and `postcard`, and the
relay. Tests and fuzzing cover them.

Also left: the rest of a session of two devices (`decrypt_inner`, which finds
a kept key and turns the ratchet; `skip` alone is proved), what a ratchet
header and a list of devices are signed with (`Header::authenticated`,
`list_message`: Aeneas does not translate them), rights and roles
(`rights.rs`: the roles that bots give are a model
by hand, in Rights; which key a channel takes, and who reads it, are not in
Lean), and the reading of IDs, links and codes.

### Install Aeneas

The release that [lakefile.toml](aeneas/lakefile.toml) names holds `aeneas`,
`charon` and `charon-driver`: put them in the `PATH`, or name them with `AENEAS`
and `CHARON`. Charon also needs its Rust toolchain (`rustup toolchain install
nightly-2026-11-25 --component rustc-dev,llvm-tools,rust-src`), and the proofs
need [elan](https://github.com/leanprover/elan), which installs Lean. Run `lake
exe cache get` in `formal/aeneas` once, to download mathlib instead of
building it.
