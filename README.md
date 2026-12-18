# Hearth

Messagerie et vocal façon Discord, en Rust, **chiffrés de bout en bout partout** et **utilisables sans compte**.

| Sombre | Clair |
|---|---|
| ![Thème sombre](docs/screenshot-dark.png) | ![Thème clair, profil](docs/screenshot-light.png) |

- Messages texte 1:1 et salons de groupe (plusieurs salons textuels par groupe)
- Appels vocaux 1:1 (sonnerie, acceptation, refus) et salon vocal de groupe persistant
- Aucune inscription : l'identité est une paire de clés Ed25519 générée sur l'appareil, partagée sous forme d'un identifiant base58
- Interface GPUI 0.3 + gpui-component 1.0 (rendu GPU via wgpu, Vulkan, Metal ou DX12), thème clair ou sombre qui suit le système, audio Opus 48 kHz

Plateformes visées : **Windows 11**, **macOS 27** (Apple Silicon) et **Linux récent sous Wayland** (pas de X11), plus une **version navigateur** (WebAssembly) avec la même interface et le même cœur client.

## Architecture

```
crates/
  proto/   protocole filaire : trames postcard préfixées, format des datagrammes média
  crypto/  X3DH, Double Ratchet, Sender Keys, chiffrement média, numéros de sécurité
           (aws-lc-rs en natif, RustCrypto/dalek dans le navigateur)
  server/  relais QUIC + WebTransport, non fiable par conception : files hors ligne, prekeys, SFU audio
  client/  cœur client : acteur, réseau résilient, persistance chiffrée, appels, audio temps réel
  app/     interface GPUI : application de bureau et version navigateur
web/       page d'accueil de la version navigateur
```

| Couche | Choix | Pourquoi |
|---|---|---|
| Transport | QUIC (quinn) + TLS 1.3, BBR, datagrammes pour le média ; WebTransport (HTTP/3) pour le navigateur, sur le même port | Un seul socket UDP, pas de blocage en tête de file, migration de connexion (Wi-Fi vers 4G), GSO/GRO |
| Crypto | aws-lc-rs | AES-256-GCM accéléré (AES-NI, VAES, ARMv8), SHA-NI, X25519 et Ed25519 formellement vérifiés, clés X25519 persistables (impossible avec ring), ML-KEM disponible pour un futur PQXDH |
| Audio | Opus (libopus 1.6.1 compilée en statique avec DRED et OSCE, VOIP, 48 kb/s VBR, FEC, DTX), cpal | Buffers matériels de 10 ms, anneaux SPSC sans verrou (rtrb) dans les callbacks temps réel |
| UI | GPUI 0.3, gpui-component 1.0, icônes Lucide embarquées | Rendu GPU, liste de messages virtualisée, aucun travail bloquant sur le thread UI, accessibilité (AccessKit) |

### Modèle de sécurité

- **1:1** : X3DH (prekey signée et prekeys à usage unique), puis Double Ratchet (AES-256-GCM, rembourrage à 64 octets). Le déchiffrement est transactionnel : un message forgé ou corrompu ne modifie jamais l'état. Les clés sautées sont plafonnées (anti-DoS), le rejeu est détecté et l'initiation simultanée est gérée.
- **Groupes** : Sender Keys (chaîne de hachage par membre, signatures Ed25519), distribuées par les sessions 1:1. Rotation à chaque départ ou exclusion : un membre retiré ne lit plus rien (vérifié par le test e2e). Un nouvel arrivant ne peut pas lire le passé. Seul l'administrateur modifie le groupe, avec un état versionné pour empêcher les retours en arrière.
- **Appels** : chaque participant possède sa propre clé média par époque, envoyée en E2E aux seuls participants autorisés (le contact, ou les membres du groupe). Un serveur malveillant ne peut donc pas injecter d'auditeur. Les clés tournent à chaque entrée ou sortie. Chaque trame est chiffrée en AES-256-GCM avec un nonce basé sur un compteur et une fenêtre anti-rejeu de 128 paquets.
- **Authentification au relais** : signature Ed25519 sur un exporteur TLS (liaison de canal), donc impossible à rejouer ou à relayer. Certificat serveur épinglé à la première utilisation (TOFU), ou explicitement avec `hôte:port#empreinte`. Le navigateur n'a pas d'exporteur TLS : il signe un nonce frais du relais, lié aux empreintes de certificat qu'il a acceptées (ou au nom d'hôte en Web PKI), si bien qu'un relais malveillant ne peut pas réutiliser la signature auprès d'un autre.
- **Au repos** : état client chiffré en AES-256-GCM, avec une clé dérivée d'une phrase de passe par Argon2id (`HEARTH_PASSPHRASE`) ou, à défaut, d'un fichier de clé local. Écritures atomiques (fsync puis renommage). Un verrou exclusif empêche deux instances de faire diverger les ratchets. Dans le navigateur : IndexedDB (une transaction par sauvegarde) et un verrou Web Locks qui refuse un second onglet sur le même profil.
- **Vérification** : numéro de sécurité de 60 chiffres par contact, à comparer de vive voix.

### Résilience

- **Pertes de paquets audio** : une trame perdue est reconstruite, du meilleur au moins bon, par le FEC du paquet suivant (1 trame), par la redondance neuronale DRED du prochain paquet reçu (rafales jusqu'à 1 s), sinon par le masquage neuronal (PLC). Le délai de lecture (40 à 120 ms) suit le taux de pertes observé et ne change qu'entre deux phrases. La redondance émise suit aussi ce taux. Côté réception, OSCE (LACE/NoLACE) améliore la voix à bas débit et étend la bande passante. Sur une coupure de 200 ms, DRED conserve environ 87 % de l'énergie de la voix, contre 3 % pour le masquage seul (test `dred_beats_concealment_on_long_bursts`).
- Reconnexion automatique (backoff exponentiel avec gigue) et reprise des appels en cours
- Outbox persistée : les messages survivent à un redémarrage hors ligne
- Accusés de réception envoyés **après** l'écriture sur disque : un crash ne perd aucun message et ne désynchronise pas un ratchet
- Serveur : files bornées (10 000 messages ou 64 Mo par destinataire, rétention 30 jours), rate limiting par connexion (trames, octets, datagrammes), limites par IP, déconnexion des lecteurs bloqués, snapshots atomiques toutes les 15 s

## Compiler et lancer

Prérequis : Rust ≥ 1.100 (édition 2024), cmake et clang (pour aws-lc et libopus). Sous Linux, il faut aussi `libwayland-dev`, `libxkbcommon-dev`, `libasound2-dev` et `libvulkan-dev`.

```bash
cargo build --release
```

Serveur relais :

```bash
./target/release/hearth-server --listen 0.0.0.0:7443 --data ./hearth-server-data
```

Il affiche l'empreinte SHA-256 de son certificat, à communiquer aux utilisateurs qui veulent l'épingler.

Client :

```bash
./target/release/hearth mon-serveur.example:7443
```

Variables d'environnement : `HEARTH_SERVER`, `HEARTH_DATA` (dossier du profil), `HEARTH_PASSPHRASE`, `HEARTH_NO_AUDIO`, `HEARTH_THEME` (`light` ou `dark` ; par défaut, suit le système).

Raccourcis (Cmd sur macOS, Ctrl ailleurs) :

| Raccourci | Action |
|---|---|
| Entrée / Maj+Entrée | Envoyer / nouvelle ligne |
| Ctrl+N | Ajouter un contact |
| Ctrl+Maj+N | Nouveau groupe |
| Ctrl+I | Détails de la conversation (numéro de sécurité, membres) |
| Ctrl+, | Profil |
| Ctrl+Q | Quitter |

Pour macOS, `cargo bundle --release -p hearth-app` produit un `.app` qui déclare la permission micro (`crates/app/macos/Info.plist.ext`).

Les cibles CPU sont fixées dans `.cargo/config.toml` : `x86-64-v3` (AVX2, FMA, BMI2, présents sur tout CPU supporté par Windows 11) et `apple-m1`.

## Version navigateur

Le même code (interface GPUI, cœur client, crypto) est compilé en WebAssembly. GPUI dessine dans un canvas via WebGPU, avec un repli automatique sur WebGL2.

![Version navigateur : conversation chiffrée avec un client natif](docs/screenshot-web.png)

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130
scripts/build-web.sh          # build release dans web/pkg (--dev pour un build rapide)
```

Servez ensuite le dossier `web/` en HTTPS (ou sur `localhost`, que les navigateurs considèrent comme sûr), puis ouvrez :

```
https://votre-site/?relay=relais.example:7443&pins=<empreinte>,<empreinte>&profile=perso
```

- `relay` : adresse du relais. C'est le même port UDP que pour les clients de bureau : le relais choisit le certificat selon l'ALPN (`hearth/1` ou `h3`).
- `pins` : empreintes SHA-256 des certificats navigateur, affichées par le relais au démarrage (`browser certificate hashes`). Sans certificat d'une autorité, le relais génère des certificats ECDSA P-256 de 13 jours (limite du Web : 14 jours), renouvelés tous les 6 jours. Il envoie aux navigateurs connectés l'empreinte du certificat courant et du suivant, que le client mémorise : il suffit de revenir au moins une fois tous les 12 jours environ.
- Avec un vrai nom de domaine, on peut donner un certificat d'autorité (Let's Encrypt par exemple) au relais : `--web-cert fullchain.pem --web-key privkey.pem --web-name relais.example`. Le paramètre `pins` devient alors inutile.
- `profile` : nom du profil dans le stockage du navigateur (`default` par défaut). Chaque profil est une identité distincte.

Ce qui change par rapport au bureau :

| | Bureau | Navigateur |
|---|---|---|
| Transport | QUIC brut, certificat Ed25519 épinglé | WebTransport, Web PKI ou empreintes épinglées |
| Crypto | aws-lc-rs | RustCrypto + dalek (sorties identiques au bit près, vérifiées par un test) |
| Stockage | fichiers, verrou de fichier | IndexedDB, Web Locks |
| Exécution | runtime Tokio à 2 threads + threads audio | boucle d'événements de la page |

`web-transport-wasm` n'a pas pu être utilisé : il exige `--cfg=web_sys_unstable_apis`, qui change des signatures de `web-sys` dont dépend la plateforme web de GPUI. Le client se lie donc directement à l'API WebTransport du navigateur (`crates/client/src/net/wt.rs`), sans API instable.

## Tests

```bash
cargo test --workspace
```

Le test `crates/client/tests/e2e.rs` lance un vrai relais et 4 clients en QUIC local. Il couvre les messages 1:1 et de groupe, la livraison hors ligne après redémarrage avec un état persisté, un appel 1:1 avec média E2E, un vocal de groupe à 3, et vérifie qu'un membre exclu ne peut plus déchiffrer.

`scripts/web-e2e.sh` teste la version navigateur de bout en bout. Il lance un relais local, un pair natif (`--example webpeer`, qui répond en écho) et Chromium (via Playwright). Le scénario : création du profil, ajout du contact, envoi d'un message déchiffré côté natif, réception de l'écho, rechargement de la page (persistance) et refus d'un second onglet. Les captures, en HiDPI ×2, sont écrites dans `target/web-e2e/`. Le script force un vrai facteur d'échelle Chromium : l'émulation `deviceScaleFactor` de Playwright fausse `devicePixelContentBoxSize` en headless, et l'interface serait dessinée à moitié de sa taille puis étirée.

L'exemple `cargo run -p hearth-client --example demo -- <serveur> <dossier-profil> <dossier-pairs>` remplit un profil de démonstration (c'est lui qui a servi à la capture ci-dessus).

## Limites connues

- Le relais voit des **métadonnées** : qui écrit à qui, les identifiants de groupe et qui partage une room vocale (sans pouvoir la relier à un groupe). Pas de *sealed sender* ni de chiffrement des en-têtes du ratchet.
- Une identité correspond à un seul appareil (pas de multi-appareils).
- Le rôle d'administrateur d'un groupe n'est pas transférable.
- Le chemin audio réel (micro et haut-parleurs) n'a pas pu être exercé dans l'environnement de développement, qui n'a pas de carte son. Le chemin média chiffré est testé avec des trames synthétiques.
- Seule la compilation Linux a été vérifiée. Les builds Windows et macOS restent à valider sur ces systèmes.
- Le code crypto n'a pas fait l'objet d'un audit indépendant.
- Navigateur : pas encore de vocal (prévu avec WebCodecs pour Opus et un AudioWorklet), pas de saisie de phrase de passe (la clé de l'état est stockée dans la même origine que l'état). Seul Chromium a été testé, sans GPU (donc en WebGL2). Le module wasm reste volumineux.
- Pas de repli TCP/WebSocket pour les réseaux qui bloquent l'UDP.
