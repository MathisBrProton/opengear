# Protocole Corsair Bragi v2 (propriétés et fichiers de refroidissement)

> **Note salle blanche** : fiche factuelle, sans code repris d'un autre projet ni d'un binaire
> propriétaire. Elle décrit le comportement attendu sur le fil et l'usage qu'en fait
> `opengear-corsair`. Tout fait non confirmé sur matériel réel est marqué **(incertain)**.

## Provenance

- **Identifiants de propriétés (`PropertyId`)** : noms et valeurs de l'énumération `PropertyId` du
  protocole Bragi v2 telle qu'exposée par le logiciel iCUE 5 du constructeur (analyse
  d'interopérabilité consignée au commit `c3f80c8`, « fix Bragi v2 PropertyIds »). Seuls le nom
  symbolique, la valeur numérique et la plage de valeurs sont retenus ; aucun code n'est repris.
- **Codes de fréquence d'interrogation** : correspondance publique décrite par le projet ckb-next
  (valeurs uniquement).
- **Statut matériel** : aucune de ces valeurs n'a été validée en atelier dans le dépôt (pas de
  journal de test matériel). Un `PropertyId` faux se traduit au mieux par un refus
  (`0x05 Not Supported`), au pire par l'écriture d'une autre propriété : chaque réglage concerné
  est **(incertain)** jusqu'à vérification sur l'appareil.

## Cadrage d'une commande

Rapports HID de sortie de 65 octets (ou 1025 selon `HIDP_CAPS`), interface `VID 0x1B1C`,
Usage Page `0xFF42`, Usage `0x0001`. Sous Windows, l'octet 0 est l'ID de rapport `0x00`.

| Octet | Contenu |
|---|---|
| 0 | ID de rapport `0x00` |
| 1 | magic `0x08 \| sous-appareil` (`0` = filaire / hôte, `1..=7` = sous-appareil Slipstream) |
| 2 | commande |
| 3.. | arguments, complétés par des zéros |

Réponse (ID de rapport retiré par Windows) : `[magic, commande, code d'erreur, données...]`. La
réponse ne contient **ni numéro de séquence ni numéro de tampon** : seule la commande permet de
l'associer à la requête. Windows remet chaque rapport d'entrée à **tous** les descripteurs ouverts
sur l'interface ; deux objets ouverts sur le même appareil (éclairage et refroidissement d'un hub)
doivent donc sérialiser leurs couples requête/réponse (verrou par chemin HID dans `transport.rs`).

Codes d'erreur : `0x00` OK, `0x01` valeur invalide, `0x03` échec / tampon déjà ouvert,
`0x05` non pris en charge, `0x06` ressource non prise en charge.

### Lecture / écriture d'une propriété

- Lecture : `[0x00, magic, 0x02, id_lo, id_hi]` ; réponse : valeur `u32` LE aux octets 3..7.
- Écriture : `[0x00, magic, 0x01, id_lo, id_hi, v0, v1, v2, v3]` (valeur `u32` LE).

Les identifiants sont sur 16 bits (LE). Ceux ≤ `0xFF` ont l'octet haut à `0x00`.

## Propriétés utilisées par OpenGear

| ID | Nom | Valeur sur le fil | Réglage OpenGear |
|---|---|---|---|
| `0x0001` | Fréquence d'interrogation | `1`=125 Hz … `4`=1000 Hz, `5`=2000, `6`=4000, `7`=8000 | `polling_rate` |
| `0x0002` | Luminosité matérielle | `0..=1000` | `hw_brightness` |
| `0x0003` | Mode | `1` matériel, `2` logiciel | (interne) |
| `0x0006` | Hauteur de levée (LOD) | `1`..`7` (de « la plus basse » à « calibrée ») | `corsair.lift_height` |
| `0x0007` | Correction d'angle activée | `0` / `1` | `angle_snapping` |
| `0x0009` / `0x000A` | Anti-rebond à l'appui : actif / délai | `0`/`1` ; ms | `corsair.debounce*` |
| `0x000B` | Économie d'énergie | `0` / `1` | `corsair.power_saving` |
| `0x000D` / `0x000E` | Mise en veille auto : active / délai | `0`/`1` ; ms | `corsair.auto_sleep*` |
| `0x000F` | Niveau de batterie | `0..=1000` (dixièmes de %) | lecture |
| `0x0010` | État batterie | `0` aucun, `1` en charge, `2` décharge | lecture |
| `0x0011` / `0x0012` | VID / PID réels | | lecture |
| `0x0013` / `0x0014` | Version application / bootloader | 3 octets | lecture |
| `0x0018..=0x0022` | Paliers DPI, palier actif, DPI courant (X/Y en `0x21`/`0x22`) | | `PointerDevice` |
| `0x0036` | Sous-appareils connectés | masque, bits `1..=7` | lecture |
| `0x0038` / `0x0039` | Anti-rebond au relâchement : délai / actif | | `corsair.release_debounce*` |
| `0x003D` / `0x003E` | Mémoire totale / libre | octets | lecture |
| `0x0041` | Disposition physique | `1` ANSI, `2` ISO, `3` ABNT, `4` JIS | lecture |
| `0x0044` | Luminosité grossière | `0..=3` | `hw_brightness` (repli) |
| `0x0045` | Verrou Windows | `0` / `1` | `win_lock` |
| `0x0046` / `0x0047` | Retour micro : coupé / niveau | `0`/`1` ; `0..=1000` | `sidetone` |
| `0x0049` | Couleur du voyant de profil | RGB | `corsair.indicator.profile` |
| `0x004A` | Raccourcis bloqués par le verrou | masque : Win `1`, Alt+Tab `2`, Alt+F4 `4`, Maj+Tab `8` | `corsair.winlock.*` |
| `0x0055` / `0x0057` / `0x0058` | Gamme / version de pompe / taille du radiateur (AIO) | | lecture |
| `0x005C`, `0x005D`, `0x005E` | Couleurs des voyants luminosité, verrou actif, verrou inactif | RGB | `corsair.indicator.*` |
| `0x006E` | Profil matériel actif | index | `corsair.hw_profile` |
| `0x0076` / `0x0077` | Interrupteur tournoi / couleur | | lecture / `corsair.indicator.esports` |
| `0x008E` / `0x008F` | Micro : coupé / niveau | `0`/`1` ; `0..=1000` | `corsair.mic_mute` / `corsair.mic_level` |
| `0x0096` | Fréquence d'interrogation max | même codage que `0x0001` | lecture |
| `0x00B0` | Algorithme anti-rebond des boutons | `0` latence minimale, `1` anti-rebond | `corsair.debounce_algo` |
| `0x00C8` | Préréglage d'égaliseur actif | index `0..=4` | `corsair.eq_preset` |
| `0x00C9` | Mode d'alimentation du capteur | index | `corsair.sensor_power_mode` |
| `0x00CA` | Identifiant d'appareil Corsair (iCUE LINK) | `u32` | lecture |
| `0x00D1` | Réduction de bruit active | `0` off, `1` on, `2` transparence | `corsair.anc_mode` |
| `0x00D6` | Déclenchement rapide | `0` / `1` | `corsair.rapid_trigger` |
| `0x00D7` | Économie d'énergie selon le mouvement | `0` / `1` | `corsair.motion_power_saving` |
| `0x00DF` / `0x00E0` | Fréquence sans fil / fréquences prises en charge | codage `0x0001` ; masque | `corsair.wireless_pollrate` |
| `0x00E1` | Mode jeu | `0` / `1` | `corsair.game_mode` |
| `0x00E9` | Mode « Dynamic Lighting » Windows | `0` / `1` | `corsair.ms_dynamic_lighting` |
| `0x00FB` | FlashTap (SOCD matériel) actif | `0` / `1` (toute autre valeur = propriété d'un autre usage, écriture refusée) | `hw_socd` |
| `0x00FC` | Priorité FlashTap | `0` neutre, `1` dernière, `2` première | `corsair.flashtap_mode` |
| `0x0113` | Motion Sync | `0` / `1` | `corsair.motion_sync` |
| `0x0114` | Ripple control | `0` / `1` | `corsair.ripple_control` |
| `0x0118` | Luminosité de l'écran intégré | `0..=1000` | `corsair.screen_brightness` |
| `0x0119` | Verrou de la rangée F | `0` / `1` | `corsair.frow_lock` |

### Valeurs corrigées au commit `c3f80c8`

Les anciennes valeurs étaient décalées d'un bloc entier dans la plage haute (+4 entre `0xC4` et
`0xF5`, +6 pour les identifiants 16 bits), ce qui suggère une énumération lue sur une version
différente **(incertain)** :

| Propriété | Avant | Après |
|---|---|---|
| Hauteur de levée | `0x07` | `0x06` (`0x07` = correction d'angle) |
| Préréglage d'égaliseur | `0xC4` | `0xC8` |
| Réduction de bruit | `0xCD` | `0xD1` |
| Déclenchement rapide | `0xD2` | `0xD6` |
| Mode jeu | `0xDD` | `0xE1` |
| FlashTap | `0xF5` | `0xFB` |
| Motion Sync | `0x010D` | `0x0113` |
| Ripple control | `0x010E` | `0x0114` |

Le test `model::tests::settings_send_the_documented_bragi_property_frames` construit la trame
complète de chaque réglage et la compare aux identifiants **littéraux** de ce tableau (pas aux
constantes de `proto.rs`).

## Fichiers de refroidissement des hubs (Commander CORE / CORE XT / DUO, iCUE LINK)

Accès par tampon : `OpenFile 0x0D [tampon, id_lo, id_hi]`, `DescribeBuffer 0x09` (taille `u32` LE
aux octets 5..9 de la réponse), `ReadBuffer 0x08`, `WriteBufferBegin 0x06 [tampon, longueur u32,
données]`, `WriteBuffer 0x07`, `UnbindBuffers 0x05 [0x01, tampon]`. Après écriture des consignes,
`ApplySubsystemSettings 0x15`. Maintien : `Ping 0x12` toutes les 25 s.

Le pilote d'éclairage garde le **tampon 0** ouvert sur la ressource d'éclairage ; le
refroidissement utilise le **tampon 1** (`HANDLE_COOLING_FILES`) pour ne jamais le fermer
**(incertain : nombre de tampons pris en charge par les hubs)**.

Toutes les tables ont la forme `[en-tête (2 octets), nombre d'entrées, entrées...]`.

| Fichier | Contenu | Entrée |
|---|---|---|
| `0x16` | Types de connexion | 1 octet : `0x00`/`0x01` vide, `0x07` ventilateur, `0x08` pompe, autre = inconnu |
| `0x17` | Vitesses mesurées | `u16` LE (tr/min) |
| `0x18` | Consignes PWM | `u16` LE en % en fin d'entrée **(incertain : présence d'un octet d'index)** |
| `0x21` | Sondes de température | `[connectée (0 = oui), dixièmes de °C i16 LE]` |
| `0x30` | Mode de chaque canal | 1 octet en fin d'entrée : `0x00` % fixe, `0x01` courbe matérielle |

Règles d'écriture d'OpenGear (pilote expérimental `corsair_cooling` uniquement) :

1. Lire `0x18` et `0x30` ; refuser toute écriture si une lecture échoue ou si la taille ne
   correspond pas à `3 + n × longueur d'entrée` avec une longueur d'entrée cohérente.
2. Ne modifier que l'octet (ou les deux octets) de valeur des canaux visés ; l'en-tête, les octets
   d'index et les autres entrées sont réécrits **tels que lus** (l'ancienne implémentation
   réécrivait des en-têtes fixes `17 00` / `18 00` qui ne correspondaient pas aux fichiers lus).
3. Écrire `0x18` avant `0x30`, relire chaque table et comparer les valeurs ; en cas d'écart,
   remettre tous les canaux en courbe matérielle et signaler l'erreur.
4. Planchers : 45 % pour une pompe et pour tout canal qui pourrait en être une (type inconnu,
   emplacement 0 d'un Commander CORE livré avec un AIO, absence de table de types) ; 30 % pour un
   type reconnu comme ventilateur.

À vérifier sur matériel : en-têtes réels des fichiers, présence d'un octet d'index dans les entrées
de `0x18`/`0x30`, liste complète des types de connexion (ventilateurs iCUE LINK QX/RX/LX, pompes
H150i/H170i LINK, blocs XC7), prise en charge du tampon 1, et effet du passage de l'éclairage en
mode matériel sur les consignes de ventilation.
