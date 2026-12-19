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
  dsp/     traitement du micro sur le bureau : annulation d'écho AEC3, débruitage neuronal
           DeepFilterNet3, contrôle de gain AGC2
  voice/   chaîne vocale commune au bureau et au navigateur : libopus 1.6.1 (DRED, OSCE),
           réglages de l'encodeur, jitter buffer par interlocuteur, récupération des pertes, mixeur
  client/  cœur client : acteur, réseau résilient, persistance chiffrée, appels, E/S audio
  client-web/  module du worker client dans le navigateur (cœur client hors du thread de l'interface)
  app/     interface GPUI : application de bureau et version navigateur
web/       page de la version navigateur, worker client, worker et AudioWorklet de la voix
```

| Couche | Choix | Pourquoi |
|---|---|---|
| Transport | QUIC (quinn) + TLS 1.3, BBR, datagrammes pour le média ; WebTransport (HTTP/3) pour le navigateur, sur le même port ; repli TLS/TCP sur ce même port quand l'UDP est bloqué | Un seul socket UDP, pas de blocage en tête de file, migration de connexion (Wi-Fi vers 4G), GSO/GRO |
| Crypto | aws-lc-rs | AES-256-GCM accéléré (AES-NI, VAES, ARMv8), SHA-NI, X25519 et Ed25519 formellement vérifiés, clés X25519 persistables (impossible avec ring), ML-KEM disponible pour un futur PQXDH |
| Audio | Opus (libopus 1.6.1 compilée en statique avec DRED et OSCE, VOIP, VBR de 12 à 48 kb/s selon le réseau, paquets de 20 à 60 ms, FEC, DTX), cpal, annulation d'écho AEC3 et débruitage neuronal DeepFilterNet3 (voir plus bas) ; dans le navigateur, la même libopus compilée en wasm (SIMD) | Buffers matériels de 10 ms, anneaux SPSC sans verrou (rtrb) dans les callbacks temps réel ; dans le navigateur, codec dans un Web Worker, jamais sur le thread de l'interface |
| UI | GPUI 0.3, gpui-component 1.0, icônes Lucide embarquées | Rendu GPU, liste de messages virtualisée, aucun travail bloquant sur le thread UI, accessibilité (AccessKit) |

### Modèle de sécurité

- **1:1** : X3DH (prekey signée et prekeys à usage unique), puis Double Ratchet (AES-256-GCM, rembourrage à 64 octets). Le déchiffrement est transactionnel : un message forgé ou corrompu ne modifie jamais l'état. Les clés sautées sont plafonnées (anti-DoS), le rejeu est détecté et l'initiation simultanée est gérée.
- **Groupes** : Sender Keys (chaîne de hachage par membre, signatures Ed25519), distribuées par les sessions 1:1. Rotation à chaque départ ou exclusion : un membre retiré ne lit plus rien (vérifié par le test e2e). Un nouvel arrivant ne peut pas lire le passé. Seul l'administrateur modifie le groupe, avec un état versionné pour empêcher les retours en arrière.
- **Appels** : chaque participant possède sa propre clé média par époque, envoyée en E2E aux seuls participants autorisés (le contact, ou les membres du groupe). Un serveur malveillant ne peut donc pas injecter d'auditeur. Les clés tournent à chaque entrée ou sortie. Chaque trame est chiffrée en AES-256-GCM avec un nonce basé sur un compteur et une fenêtre anti-rejeu de 128 paquets.
- **Authentification au relais** : signature Ed25519 sur un exporteur TLS (liaison de canal), donc impossible à rejouer ou à relayer. Certificat serveur épinglé à la première utilisation (TOFU), ou explicitement avec `hôte:port#empreinte`. Le navigateur n'a pas d'exporteur TLS : il signe un nonce frais du relais, lié aux empreintes de certificat qu'il a acceptées (ou au nom d'hôte en Web PKI), si bien qu'un relais malveillant ne peut pas réutiliser la signature auprès d'un autre.
- **Au repos** : état client chiffré en AES-256-GCM, avec une clé dérivée d'une phrase de passe par Argon2id (`HEARTH_PASSPHRASE`) ou, à défaut, d'un fichier de clé local. Écritures atomiques (fsync puis renommage). Un verrou exclusif empêche deux instances de faire diverger les ratchets. Dans le navigateur : IndexedDB (une transaction par sauvegarde) et un verrou Web Locks qui refuse un second onglet sur le même profil.
- **Vérification** : numéro de sécurité de 60 chiffres par contact, à comparer de vive voix.

### Écho et bruit (bureau)

Le micro passe, par tranches de 10 ms à 48 kHz, par trois étages (crate `dsp`) avant l'encodeur Opus :

```
micro -> passe-haut + AEC3 (écho) -> DeepFilterNet3 (bruit) -> AGC2 (niveau, limiteur) -> Opus
               ^
               référence : le mix exact envoyé aux haut-parleurs
```

- **Écho** : AEC3, l'annuleur d'écho de WebRTC, celui de Chromium. Il est utilisé via sonora, un portage en Rust pur validé contre les 2 400 tests de la version C++. Il tourne à 48 kHz en interne (sonora traite à 32 kHz par défaut, ce qui couperait la bande haute). Sa référence est le mix que le thread de mixage envoie à la carte son, transmis par un anneau sans verrou : pas de capture de bouclage, pas de dépendance au traitement du système. AEC3 estime lui-même le délai du trajet acoustique et passe en mode transparent avec un casque.
- **Bruit** : DeepFilterNet3 (Schröter et al., Interspeech 2023, MIT/Apache-2.0), un débruiteur neuronal pleine bande à 48 kHz. Il retire aussi les bruits non stationnaires (clavier, vaisselle, circulation) que les suppresseurs statistiques laissent passer. C'est la variante sans anticipation : 10 ms de délai seulement, contre 30 ms pour le modèle standard. Elle est aussi meilleure sur l'échantillon de référence du projet : SI-SDR de 17,5 dB contre 6,7 dB pour le modèle standard (6,1 dB en entrée). Les réseaux tournent avec tract (noyaux AVX2/FMA ou NEON choisis à l'exécution). Le traitement du signal autour d'eux (STFT, bandes ERB, filtrage profond) est réécrit dans `crates/dsp/src/dfn.rs` à partir de l'implémentation de référence, libDF, qui impose une version ancienne de tract. Sur le même enregistrement, la sortie est identique à celle de libDF à −105 dB près. Les réseaux sont préparés une fois, en tâche de fond au démarrage : décrocher n'attend rien.
- **Niveau** : AGC2 de WebRTC (gain numérique adaptatif guidé par un détecteur de voix RNN, puis limiteur), placé après le débruitage pour ne jamais amplifier le bruit.

Mesures sur un Xeon à 2,1 GHz, un cœur : AEC3 + AGC2 coûtent 0,09 ms par trame de 10 ms, et DeepFilterNet3 1,7 ms. Le tout représente 16 % du temps réel. Tests (`cargo test -p hearth-dsp`, sur signaux synthétiques) :
- une fois AEC3 convergé, l'écho d'une pièce simulée (40 ms, multitrajets) perd 30 dB ;
- en double parole, la voix locale passe intacte (−0,8 dB) ;
- une voix à 3 dB de SNR ressort avec un SDR de 11 dB, et le bruit seul est supprimé.

Le modèle (36 Mo) n'est pas versionné dans ce dépôt. Le build le télécharge une fois depuis le dépôt DeepFilterNet, à un commit épinglé, vérifie son SHA-256 et le met en cache dans `$CARGO_HOME/hearth-models`. Hors ligne, `HEARTH_DFN_MODEL` peut pointer vers une copie locale.

Chaque étage se coupe dans **Réglages › Voix** (Ctrl+, ou l'engrenage) :
- l'annulation d'écho est inutile avec un casque ;
- la réduction de bruit est à couper pour partager de la musique ;
- le gain automatique, pour un micro de studio déjà réglé.

Les réglages s'appliquent à l'appel en cours, entre deux trames, sans le couper. Seul l'étage modifié est reconstruit : l'annuleur d'écho garde sa convergence quand on touche au bruit ou au gain. Ils sont enregistrés avec le profil, chiffrés comme le reste de l'état, dans un bloc d'extension placé après l'état postcard. Les profils créés avant ce bloc se rechargent tels quels, et une version plus ancienne ignore les blocs qu'elle ne connaît pas (test `settings_extensions_are_backward_and_forward_compatible`).

### Choix des appareils

**Réglages › Voix** propose aussi le micro et les haut-parleurs, avec une entrée « Par défaut (système) » qui suit l'appareil par défaut du système (sous PipeWire et dans Chromium, même s'il change pendant l'appel). Les listes se mettent à jour d'elles-mêmes quand on branche ou débranche un appareil, dialogue ouvert. Un appareil choisi mais débranché reste affiché « (absent) », pour ne pas perdre le choix en enregistrant.

Pendant un appel, un appareil choisi qui est débranché est remplacé par l'appareil par défaut, avec une notification. Dès qu'il revient, l'appel le reprend, avec une autre notification.

- **Bureau** : sous Linux, cpal parle directement à PipeWire (avec un repli sur ALSA si le démon ne tourne pas). Les listes ne gardent que les vraies sources et sorties : ni les flux des autres applications, ni les moniteurs de sortie. L'appareil est identifié par son nom de nœud PipeWire (identifiant cpal sous Windows et macOS). Si l'identifiant a changé, l'appareil est retrouvé par son nom, sinon l'appel bascule sur l'appareil par défaut avec une notification. Un changement en cours d'appel rouvre les flux de la carte son (environ 100 ms) ; les clés, la room et les décodeurs des pairs ne bougent pas. Tous les backends ne signalent pas un appareil débranché (et aucun ne signale son retour) : pendant un appel qui utilise un appareil choisi, le fil audio vérifie sa présence toutes les 2 s, en plus des erreurs de flux de cpal. Dialogue ouvert, les listes sont relues toutes les 2 s.
- **Navigateur** : `enumerateDevices` sur la page, car le worker n'a pas accès à `navigator.mediaDevices`. Chromium ne nomme les appareils qu'après l'autorisation du micro : si elle manque, elle est demandée à l'ouverture des réglages. Le micro est rouvert avec `deviceId` exact et branché à chaud sur l'AudioWorklet, comme pour les réglages de traitement. La sortie passe par `AudioContext.setSinkId`, sans toucher au graphe audio. Les branchements arrivent par l'événement `devicechange`. Il rafraîchit les listes sans jamais redemander l'autorisation du micro, et rouvre le micro si sa piste s'est arrêtée.

Le choix est enregistré avec le profil, dans un second bloc d'extension.

### Résilience

- **Pertes de paquets audio** : une trame perdue est reconstruite, du meilleur au moins bon, par le FEC du paquet suivant (1 trame), par la redondance neuronale DRED du prochain paquet reçu (rafales jusqu'à 1 s), sinon par le masquage neuronal (PLC). Le délai de lecture (40 à 120 ms, plus la durée d'un paquet long) suit le taux de pertes observé et ne change qu'entre deux phrases. Si les paquets arrivent en retard plutôt que perdus (gigue, thread bloqué), le tampon masque le trou sans sauter la trame attendue : elle est jouée un peu plus tard au lieu d'être jetée, puis le retard accumulé est rattrapé dans les silences en sautant des trames muettes (test `stall_is_absorbed_not_dropped`). Côté réception, OSCE (LACE/NoLACE) améliore la voix à bas débit et étend la bande passante. Sur une coupure de 200 ms, DRED conserve environ 87 % de l'énergie de la voix, contre 3 % pour le masquage seul (test `dred_beats_concealment_on_long_bursts`).
- **Redondance émise** : libopus 1.6 ne produit de DRED que si le débit et la perte annoncée le permettent. Mesuré : à partir d'environ 15 % de perte annoncée à 48 kb/s, 30 % à 32 kb/s, jamais à 24 kb/s ou moins. À plein débit, l'encodeur annonce donc toujours au moins 15 % : chaque paquet porte environ 100 ms de DRED pour 15 octets (test `full_rate_packets_carry_dred`). Au-delà, la perte annoncée vaut 5 % + 2 × la perte mesurée, plafonnée à 30 %. Sur le bureau, la perte mesurée est la pire entre celle de notre propre chemin (statistiques QUIC) et celle qu'on observe chez les autres. Dans le navigateur, seule la seconde est disponible. Sous 32 kb/s, le FEC et le masquage neuronal prennent le relais.
- **Réseau congestionné** : un lien saturé (buffer d'un réseau mobile, Wi-Fi encombré) ne perd d'abord rien : il met les paquets en file, et plusieurs secondes de retard s'accumulent avant toute perte. Le client mesure toutes les 250 ms le RTT du chemin. Sur le bureau, un contrôleur de congestion enveloppant BBR (`proto::quic`) relève à chaque ACK le RTT conservateur de QUIC (le pire du lissé et du dernier) et son minimum. Dans le navigateur, c'est un ping par seconde sur le flux de contrôle. Quand le RTT dépasse de plus de 100 ms son minimum sur 30 s, le budget d'envoi baisse de 25 % (au plus une fois par seconde, sauf si la file grandit encore). Au-delà de 400 ms, il descend directement au plancher. Après 2 s calmes, il remonte de 5 % par seconde, seulement pendant qu'on parle. L'appel démarre à 24 kb/s et atteint 48 kb/s en 8 s environ si le chemin le permet. Le minimum de RTT est appris aussi hors appel, pour qu'un appel lancé sur un lien déjà encombré voie la file. Pendant les 10 premières secondes d'une connexion, ce minimum ne dépasse pas 200 ms : un RTT gonflé dès la poignée de main ne peut pas masquer une file. Le RTT contient aussi la file de notre lien descendant (les ACK y attendent) : elle est mesurée à part (voir ci-dessous) et retranchée. Ce budget compte tout ce qui part sur le lien : chaque datagramme porte environ 95 octets d'en-têtes (en-tête média et tag, QUIC, UDP/IP), soit 38 kb/s à un paquet toutes les 20 ms. Sous 62 kb/s, les paquets passent donc à 40 ms, puis à 60 ms sous 35 kb/s. Le compteur média compte des trames de 20 ms, et le récepteur place chaque paquet sur la ligne de temps quelle que soit sa durée. Le plancher, 12 kb/s en paquets de 60 ms, tient en 25 kb/s sur le lien. Les files d'envoi sont bornées en temps : environ 100 ms d'audio dans la file QUIC du client, 150 ms par membre sur le relais, 100 ms dans celle du navigateur (`outgoingMaxAge` de WebTransport). Au-delà, le paquet est jeté (et reconstruit par le récepteur) au lieu d'attendre.
- **Lien descendant saturé** : si c'est le lien d'un auditeur qui sature, l'émetteur ne le voit pas sur son propre chemin. Le relais horodate chaque datagramme qu'il fait suivre (4 octets ajoutés hors du chiffrement de bout en bout, mais protégés par QUIC sur le saut relais–auditeur). L'auditeur en déduit le délai à sens unique depuis le relais : son excès sur le minimum est la file de son lien descendant, sans le bruit du lien montant de l'émetteur. Le même contrôle (seuils, baisses, remontée) en tire un budget de réception, avec une différence : à la baisse, le budget tombe directement à 85 % du débit effectivement reçu sur les 500 dernières millisecondes, c'est-à-dire sous la capacité du goulot. L'auditeur envoie ce budget au relais dès qu'il change d'au moins 2 kb/s. Le relais en tire aussitôt, pour chaque émetteur, un plafond : le plus petit budget des autres membres, divisé par le nombre de personnes qui leur parlent. Il le transmet à l'émetteur, qui l'applique dès le paquet suivant. Un budget sans nouvelles depuis 10 s n'est plus compté. Le plafond s'applique à toute la room : un auditeur sur un lien lent fait baisser la qualité pour tous, ce qui est le prix d'un relais qui ne transcode pas (il ne voit que de l'audio chiffré).
- **Qualité de l'appel visible** : chaque seconde, le cœur envoie à l'interface un relevé de l'appel (`Event::CallQuality`) : débit et durée des paquets émis, aller-retour, pertes reçues, part d'audio masqué, file du lien descendant, plafond imposé par le relais. Le panneau d'appel en tire un indicateur à trois niveaux (bonne, moyenne, mauvaise), avec le détail en infobulle. Le relevé est un événement ordinaire : il traverse la frontière du worker dans le navigateur comme sur le bureau.
- **Réseau sans UDP** (pare-feu d'entreprise, certains hôtels) : le client de bureau lance QUIC, puis, s'il n'a pas de réponse après 1,5 s ou s'il échoue, une connexion TLS 1.3 sur TCP vers le même port. La première établie l'emporte. Le même protocole y passe : le flux de contrôle et les datagrammes média partagent le flux TCP sous forme d'enregistrements (`proto::tcp`). Les datagrammes attendent dans une file bornée, et ceux qui n'y tiennent pas sont jetés, comme en QUIC, au lieu de retarder la voix. Le noyau ne garde que 2 Ko non envoyés (`TCP_NOTSENT_LOWAT` sous Linux et macOS, petit tampon d'envoi sous Windows), et Nagle est désactivé. L'authentification est la même, liée à la session TLS, avec le même certificat épinglé. Le RTT, que TCP ne donne pas, vient alors d'un ping par seconde pendant les appels. Un client qui a dû passer en TCP lance ensuite les deux connexions en même temps, et l'interface affiche « TCP » à côté de la latence. En TCP, une perte retarde tout ce qui suit au lieu d'être masquée : la voix reste utilisable sur un lien propre, mais se dégrade plus vite qu'en QUIC sur un lien qui perd.

- Reconnexion automatique (backoff exponentiel avec gigue) et reprise des appels en cours
- Outbox persistée : les messages survivent à un redémarrage hors ligne
- Accusés de réception envoyés **après** l'écriture sur disque : un crash ne perd aucun message et ne désynchronise pas un ratchet
- Serveur : files bornées (10 000 messages ou 64 Mo par destinataire, rétention 30 jours), rate limiting par connexion (trames, octets, datagrammes), limites par IP, déconnexion des lecteurs bloqués, snapshots atomiques toutes les 15 s

## Compiler et lancer

Prérequis : Rust ≥ 1.100 (édition 2024), cmake et clang (pour aws-lc et libopus), curl et un accès à raw.githubusercontent.com au premier build (modèle de débruitage, voir plus haut). Sous Linux, il faut aussi `libwayland-dev`, `libxkbcommon-dev`, `libasound2-dev`, `libpipewire-0.3-dev` et `libvulkan-dev`.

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
| Ctrl+, | Réglages (profil, voix, appareils) |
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

Le build du module vocal compile libopus avec `clang` (cible `wasm32`, présente dans tout clang récent) et `llvm-ar`.

Servez ensuite le dossier `web/` en HTTPS (ou sur `localhost`, que les navigateurs considèrent comme sûr). Le build release écrit à côté de chaque fichier une copie Brotli (`.br`) et gzip (`.gz`), si Node est installé. Le module de l'application passe ainsi de 21 Mo à 4,9 Mo à télécharger, et l'ensemble de 27 à 9 Mo. Pour en profiter, l'hébergement doit servir ces copies avec `Content-Encoding` : `precompressed br gzip` dans Caddy, `brotli_static`/`gzip_static` dans nginx, ou le petit serveur fourni :

```bash
node scripts/serve-web.cjs web 8089      # copies compressées, application/wasm, ETag + no-cache
```

`Cache-Control: no-cache` avec un `ETag` fait revalider chaque fichier : une mise à jour est vue tout de suite, et un fichier inchangé ne coûte qu'une réponse 304 (le navigateur garde alors aussi le code wasm déjà compilé). La page lance dès son analyse les téléchargements nécessaires au premier écran, l'application et le module du worker client, en parallèle et non plus l'un après l'autre. Le module vocal (3,8 Mo compressé) n'est récupéré qu'après l'affichage, en priorité basse, pour être prêt au premier appel. Mesuré dans Chromium avec un débit limité à 20 Mb/s et 40 ms de latence : premier affichage en 3,1 s, contre 9,4 s en servant les fichiers bruts sans préchargement.

Puis ouvrez :

```
https://votre-site/?relay=relais.example:7443&pins=<empreinte>,<empreinte>&profile=perso
```

- `relay` : adresse du relais. C'est le même port UDP que pour les clients de bureau : le relais choisit le certificat selon l'ALPN (`hearth/1` ou `h3`).
- `pins` : empreintes SHA-256 des certificats navigateur, affichées par le relais au démarrage (`browser certificate hashes`). Sans certificat d'une autorité, le relais génère des certificats ECDSA P-256 de 13 jours (limite du Web : 14 jours), renouvelés tous les 6 jours. Il envoie aux navigateurs connectés l'empreinte du certificat courant et du suivant, que le client mémorise : il suffit de revenir au moins une fois tous les 12 jours environ.
- Avec un vrai nom de domaine, on peut donner un certificat d'autorité (Let's Encrypt par exemple) au relais : `--web-cert fullchain.pem --web-key privkey.pem --web-name relais.example`. Le paramètre `pins` devient alors inutile.
- `profile` : nom du profil dans le stockage du navigateur (`default` par défaut). Chaque profil est une identité distincte.
- `audio=0` désactive la voix ; `debug=1` active les journaux de débogage dans la console, y compris en release (statistiques vocales chaque seconde).

### Voix dans le navigateur

Seul Chromium récent est pris en charge. La voix utilise exactement la même chaîne que le bureau : libopus 1.6.1 avec DRED, OSCE et le masquage neuronal, le même jitter buffer et le même mixeur (crate `voice`). `build.rs` compile libopus en WebAssembly avec SIMD à partir des sources que `opusic-sys` fournit au build de bureau. Les deux builds utilisent donc la même version, sans dépôt de sources supplémentaire. WebCodecs n'a pas été retenu : son décodeur Opus ne sait ni exploiter le FEC ou DRED d'un paquet suivant, ni masquer une perte.

```
micro (getUserMedia : annulation d'écho, réduction de bruit, gain auto de Chromium)
  -> AudioWorklet (web/voice-worklet.js)   découpe en trames de 20 ms ; joue le mix
  <-> Web Worker (web/voice-worker.js)     libopus wasm : encodage, jitter buffer, DRED/OSCE, mix
  <-> worker client (web/client-worker.js) chiffrement média E2E et datagrammes WebTransport
```

Chaque flèche est un `MessageChannel` direct : la page ne fait que créer le contexte audio, l'AudioWorklet et les canaux, puis se retire du chemin. Une trame mixée repart pour chaque trame captée, donc la lecture suit l'horloge de la carte son sans dériver. Mesuré en wasm (Node, une voix) : environ 0,9 ms d'encodage et 1,7 ms de décodage avec NoLACE par trame de 20 ms, et 12 ms au pire lors d'une reconstruction DRED. Dans le navigateur, NoLACE est réservé aux appels de 1 à 2 interlocuteurs, LACE jusqu'à 8. Le module vocal (4,7 Mo, surtout les poids des réseaux neuronaux) n'est chargé qu'au premier appel.

Sans micro, ou si l'accès est refusé, l'appel continue en écoute seule et l'interface l'indique. Les réglages de voix pilotent ici le traitement de Chromium (`echoCancellation`, `noiseSuppression`, `autoGainControl`). Chromium le fixe à l'ouverture du micro : un changement en cours d'appel rouvre donc le micro avec les nouvelles contraintes et bascule la source de l'AudioWorklet, sans interrompre l'appel. Chromium n'autorise le son qu'après une interaction avec la page ; le contexte audio reprend au prochain clic ou à la prochaine touche si nécessaire.

Ce qui change par rapport au bureau :

| | Bureau | Navigateur |
|---|---|---|
| Transport | QUIC brut, certificat Ed25519 épinglé | WebTransport, Web PKI ou empreintes épinglées |
| Crypto | aws-lc-rs | RustCrypto + dalek (sorties identiques au bit près, vérifiées par un test) |
| Stockage | fichiers, verrou de fichier | IndexedDB, Web Locks |
| Exécution | runtime Tokio à 2 threads + threads audio | cœur client dans un Web Worker, la page ne fait que dessiner ; Web Worker et AudioWorklet pour la voix |
| Audio | cpal ; AEC3, DeepFilterNet3 et AGC2 dans le client | Web Audio, annulation d'écho et réduction de bruit de Chromium |

`web-transport-wasm` n'a pas pu être utilisé : il exige `--cfg=web_sys_unstable_apis`, qui change des signatures de `web-sys` dont dépend la plateforme web de GPUI. Le client se lie donc directement à l'API WebTransport du navigateur (`crates/client/src/net/wt.rs`), sans API instable.

Le cœur client (réseau, ratchets, stockage, appels) tourne dans un Web Worker (`web/client-worker.js`, module wasm d'environ 1 Mo). La page garde un `ClientHandle` identique à celui du bureau : commandes et événements traversent la frontière en postcard, dans des tampons transférés sans copie. IndexedDB et Web Locks sont atteints depuis le worker. Un blocage du thread de l'interface ne retarde donc plus ni les messages ni la voix : en test, le navigateur émet environ 480 paquets vocaux par 10 s (contre environ 165 quand le cœur partageait le thread de la page) et ne masque plus aucune trame.

## Tests

```bash
cargo test --workspace
```

Le test `crates/client/tests/e2e.rs` lance un vrai relais et 4 clients en QUIC local. Il couvre les messages 1:1 et de groupe, la livraison hors ligne après redémarrage avec un état persisté, un appel 1:1 avec média E2E, un vocal de groupe à 3, et vérifie qu'un membre exclu ne peut plus déchiffrer.

`crates/client/tests/tcp_fallback.rs` place les clients derrière un redirecteur qui ne relaie que TCP : rien ne répond en UDP. Ils doivent passer en TCP en moins de 5 s (environ 1,5 s en pratique), puis échanger un message et passer un appel avec média dans les deux sens. Le test e2e principal vérifie au contraire que QUIC reste utilisé quand l'UDP passe.

`crates/client/tests/weak_network.rs` est un banc de réseau dégradé : un vrai relais et deux clients en appel 1:1. Le lien de l'appelant (ou, pour le dernier scénario, celui de l'appelé) passe par un émulateur en espace utilisateur : débit limité avec une file de 2 s qui jette les paquets en trop, délai, gigue, pertes aléatoires ou en rafales. L'appelant envoie 12 s de voix synthétique encodée avec les réglages choisis par le client. L'appelé mesure la latence de bout en bout et joue le flux dans le vrai jitter buffer. Résultats (`cargo test --release -p hearth-client --test weak_network -- --nocapture` ; `HEARTH_FIXED_RATE=1` pour la colonne de gauche) :

| Scénario | Sans adaptation (48 kb/s, 20 ms) | Avec adaptation |
|---|---|---|
| Lien propre | 15 ms (p95) | 15 ms, monte à 48 kb/s |
| 5 % de pertes, gigue 20 ms | 94 % livrés, 5,4 % masqué | identique (FEC) |
| 15 % de pertes en rafales | 11 % masqué | 10 % masqué, 45 trames rebâties par DRED |
| Montée 64 kb/s | 85 % livrés, latence 1,7 s | 100 % livrés, 82 ms (p50), 212 ms (p95 en régime), 44 kb/s sur le lien |
| Montée 32 kb/s | 43 % livrés, latence 2,1 s | 100 % livrés, 103 ms (p50), 207 ms (p95 en régime), paquets de 40 à 60 ms |
| 1 Mb/s puis 40 kb/s à 4 s | 70 % livrés, 2,1 s en régime | 100 % livrés, 94 ms (p95 en régime) |
| Descente de l'appelé à 32 kb/s | 2,1 s | 100 % livrés, 127 ms (p50), 183 ms (p95 en régime), pic de 0,6 s au démarrage |

`scripts/web-e2e.sh` teste la version navigateur de bout en bout. Il lance un relais local, un pair natif (`--example webpeer`, qui répond en écho) et Chromium (via Playwright). Le scénario : création du profil, ajout du contact, envoi d'un message déchiffré côté natif, réception de l'écho, rechargement de la page (persistance), refus d'un second onglet, puis un appel vocal. Chromium utilise un faux micro (un bip) ; le pair natif décroche, envoie un signal vocal encodé par la même chaîne Opus et décode ce qu'il reçoit. Le test vérifie les deux sens : le navigateur entend le pair (niveau, trames reçues), et le pair entend le micro du navigateur. Pendant l'appel, il coupe la réduction de bruit et choisit le second faux micro et la seconde fausse sortie de Chromium. Il vérifie ensuite que le micro est rouvert sur cet appareil (nom de la piste), que la sortie de l'appel a changé et que tout est conservé après rechargement. Il simule enfin le débranchement de ce micro : Chromium ne sait pas débrancher ses faux appareils, alors `enumerateDevices` le masque et un `devicechange` est émis. L'appel doit passer sur le micro par défaut. Le dialogue ouvert doit montrer « (absent) ». Au rebranchement, la liste ouverte doit se redessiner et l'appel reprendre ce micro.

`cargo run -p hearth-client --example devices -- <serveur> <dossier>` liste les appareils du bureau, rejoint un salon vocal avec le vrai audio, puis passe sur chaque micro et chaque sortie, et enfin sur un appareil absent. Il a été exécuté contre un PipeWire 1.0 avec WirePlumber et des nœuds factices. Les listes étaient correctes et chaque flux ciblait le nœud choisi (`target.object`). Le nœud du micro choisi a été détruit en plein appel : l'appel est passé sur le défaut en moins de 2 s. Le micro attendu a ensuite été créé : l'appel l'a repris aussitôt, avec la notification. Les captures, en HiDPI ×2, sont écrites dans `target/web-e2e/`. Le script force un vrai facteur d'échelle Chromium : l'émulation `deviceScaleFactor` de Playwright fausse `devicePixelContentBoxSize` en headless, et l'interface serait dessinée à moitié de sa taille puis étirée.

L'exemple `cargo run -p hearth-client --example demo -- <serveur> <dossier-profil> <dossier-pairs>` remplit un profil de démonstration (c'est lui qui a servi à la capture ci-dessus).

## Limites connues

- Le relais voit des **métadonnées** : qui écrit à qui, les identifiants de groupe et qui partage une room vocale (sans pouvoir la relier à un groupe). Pas de *sealed sender* ni de chiffrement des en-têtes du ratchet.
- Une identité correspond à un seul appareil (pas de multi-appareils).
- Le rôle d'administrateur d'un groupe n'est pas transférable.
- Le chemin audio du bureau (micro et haut-parleurs via cpal) n'a pas pu être exercé dans l'environnement de développement, qui n'a pas de carte son. Le choix des appareils a été vérifié contre PipeWire avec des nœuds factices, mais sans son réel. Le chemin média chiffré est testé avec des trames synthétiques, et la chaîne Opus avec de vrais signaux. L'annulation d'écho et le débruitage sont testés sur des signaux synthétiques et une pièce simulée, pas encore avec de vrais haut-parleurs. Dans le navigateur, la voix est testée de bout en bout avec le faux micro et la sortie audio factice de Chromium headless.
- Seule la compilation Linux a été vérifiée. Les builds Windows et macOS restent à valider sur ces systèmes.
- Le code crypto n'a pas fait l'objet d'un audit indépendant.
- Navigateur : pas de saisie de phrase de passe (la clé de l'état est stockée dans la même origine que l'état). Seul Chromium a été testé, sans GPU (donc en WebGL2, rendu logiciel). Le module de l'application pèse 21 Mo (4,9 Mo en Brotli), dont 1,6 Mo de polices et 1,5 Mo de décodeurs d'images que GPUI inclut sans option pour les retirer. Le compiler pour la taille (`opt-level = "z"`) le ramènerait à 16,5 Mo (4 Mo en Brotli), mais le fil de l'interface y passerait 34 % de temps CPU en plus. Avec `"s"`, ce serait 15 % de plus pour 18 Mo, et avec `wasm-opt -O3` 5 % de moins mais un premier affichage plus lent. Le build reste donc en `opt-level = 3`, sans `wasm-opt`.
- Le repli TCP n'existe que sur le bureau. Le navigateur n'a pas de repli : un WebSocket exigerait un certificat reconnu par le navigateur (donc un nom de domaine), alors que WebTransport se contente d'empreintes. Le banc de réseau dégradé ne mesure pas la voix sur TCP.
- Le débit s'adapte par paliers (baisse de 25 %, remontée de 5 % par seconde) : sur un lien montant de 64 kb/s, il oscille et n'en utilise qu'environ 44 kb/s, au profit de la latence. Le premier pic de file d'un lien descendant lent (0,6 s sur le banc) dure le temps que l'auditeur le mesure et que le plafond revienne à l'émetteur. Le plafond par room ne distingue pas les auditeurs : un seul lien lent baisse la qualité de tous (pas de transcodage ni de couches, le relais ne voit que du chiffré).
- Dans le navigateur, le RTT vient d'un ping par seconde (WebTransport n'expose pas de statistiques de chemin dans Chromium) : la réaction à une congestion du lien montant y est plus lente que sur le bureau. Le lien descendant est mesuré partout de la même façon (horodatage du relais). Ce chemin n'a pas été mesuré sur le banc, qui n'émule que des clients natifs.
