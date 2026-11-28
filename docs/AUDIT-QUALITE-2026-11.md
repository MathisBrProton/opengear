# Audit qualité du dépôt OpenGear (novembre 2026)

Document de reprise : il contient tout ce qu'il faut pour reprendre le travail sans avoir l'historique de la conversation.

Ce résumé est en français et condensé. Les quatre rapports d'origine, complets et sans réécriture (en anglais), sont dans `docs/AUDIT-QUALITE-2026-11-annexe.md`. En cas de doute sur un constat, c'est l'annexe qui fait foi.

## 1. Contexte et méthode

- **Périmètre** : tout le workspace `crates/` (opengear-core, platform, mainboard, input, app, et un crate par marque : corsair, logitech, asus, hp, razer, steelseries, hyperx, nzxt, openrgb…).
- **Règles de référence** : `AGENTS.md` (architecture des crates, sécurité matérielle, vérification) et `docs/ARCHITECTURE.md`. Dette connue : `docs/DEBT.md`.
- **Méthode** : quatre agents d'exploration en lecture seule, chacun sur un angle :
  1. réutilisation (code qui réimplémente un helper existant) ;
  2. simplification (complexité inutile, code mort, découpage) ;
  3. efficacité (travail gaspillé sur le thread backend, I/O répétées) ;
  4. altitude (correctif posé au mauvais niveau : cas particuliers, pansements).
- **Limites** : les constats ont été vérifiés par lecture du code uniquement. Rien n'a été compilé pour ces constats, rien n'a été mesuré sur matériel. Les coûts en millisecondes sont des estimations.
- **Aucune modification** n'a été faite dans le cadre de cet audit.

## 2. État d'avancement

| Élément | État |
|---|---|
| Correctifs sécurité matérielle (SuperIO restore, lectures ITE/Fintek, plancher pompe, watchdog, ENE Micron, ENE remap) | Fait, commité et poussé sur `fix/hardware-safety-restore`. Pas encore de PR ouverte. Tests workspace verts au moment du commit. Non testé sur matériel. |
| Points 7 à 10 de la première revue (relecture après écriture SuperIO, Max Fan OMEN, plafonnement u8 dans `commands.rs`, `#[allow]` sans justification) | **Non fait** |
| Audit qualité (ce document) | Fait, aucun correctif appliqué |
| Vérification des constats avec tests ou mesures | Non fait |

Fichiers non suivis à ne pas committer sans demande : `docs/ARCHITECTURE.md` (non suivi) et modifications locales de `CLAUDE.md`.

## 3. Bugs repérés pendant l'audit (à vérifier en priorité)

Ces trois points sont des comportements faux, pas seulement de la dette. Ils n'ont pas été reproduits.

- **B1 : identifiants d'appareils au mauvais format, doublons au branchement à chaud.** Six pilotes produisent des ids `corsair_…` ou `nzxt_…` au lieu de `<driver>:…` (contrat documenté dans `crates/opengear-core/src/driver.rs:49`) :
  - `crates/opengear-corsair/src/commander.rs:174`, `asetek.rs:166`, `platinum.rs:238`, `psu.rs:156`, `legacy_headset.rs:167` ;
  - `crates/opengear-nzxt/src/device.rs:94`.
  L'app retrouve le pilote d'un appareil en lisant ce préfixe : `crates/opengear-app/src/ui/devices.rs:51-67` et `crates/opengear-app/src/ui/backend.rs:1744-1762`. Le watchdog a un contournement local : `crates/opengear-app/src/fan_watchdog.rs:67-74`. Conséquence probable : doublons et caches non purgés au branchement à chaud. **Non testé.**
- **B2 : `restore_fan_auto` ne vérifie pas que le canal existe sur la puce**, contrairement à `restore_saved_states` (`crates/opengear-mainboard/src/superio.rs`, branche `NuvotonBank` et `Ite`). Risque de dérive entre les deux chemins de restauration.
- **B3 : panique possible sur entrée non ASCII.** `parse_hex_rgb` (`crates/opengear-hyperx/src/ops.rs:328-342`) découpe la chaîne par index d'octet sans la garde de `Rgb::from_hex` (`crates/opengear-core/src/color.rs:36-50`). Même risque dans `parse_hex4` (`crates/opengear-logitech/src/model.rs:1308`).

## 4. Priorités (synthèse)

Classement par rapport gain / effort.

### P1 : le thread backend se bloque (efficacité)

| # | Constat | Où | Coût estimé | Correctif proposé |
|---|---|---|---|---|
| E1 | `full_state_json` lance `schtasks.exe` à chaque reconstruction de l'état (58 commandes) | `crates/opengear-app/src/ui/state.rs:362` → `crates/opengear-app/src/tray_icon.rs:1038-1049` | 50 à 150 ms par appel | Mettre l'état d'autostart en cache : lecture au démarrage, mise à jour dans `set_autostart_enabled` |
| E2 | Re-sondage Logitech sans fil toutes les 5 s, et à chaque `get_state`, de façon synchrone. Une énumération HID complète plus une par candidat, et ~14 threads par cycle | `crates/opengear-app/src/ui/backend.rs:1169-1185` (et `commands.rs:797`), `devices.rs:125-152`, `crates/opengear-logitech/src/hidpp.rs:302, 390, 421-438, 592` | jusqu'à ~0,8 s de blocage | Sonder dans un thread séparé et renvoyer un `BackendMsg` ; ne lancer un thread que pour les pilotes qui redéfinissent `discover_dormant_wireless` (`crates/opengear-core/src/driver.rs:464`) ; énumération partagée ; backoff sur les récepteurs muets ; `HidApi::new_without_enumerate()` |
| E3 | RGB live Corsair : attente d'accusé et pauses à chaque paquet, appelé sur le thread backend pour chaque appareil | `crates/opengear-corsair/src/transport.rs:404-421, 426-461`, `crates/opengear-app/src/ui/backend.rs:1599-1703` | 10 à 25 ms par image clavier ; 30 à 75 % du thread à 30 i/s | Supprimer le sleep par paquet ; ne vérifier l'ACK qu'une image sur N ; un thread d'envoi par appareil qui ne garde que la dernière image |
| E4 | RAM RGB : session PawnIO rechargée (lecture disque, ouverture pilote, IOCTL) et empreinte ENE complète relue à chaque image | `crates/opengear-mainboard/src/ram.rs:818`, `smbus.rs:107`, `ene.rs:530`, `ene.rs:241` | 50 à 300 ms par image | Mettre la session en cache par contrôleur (comme `cpu_temp.rs:15`) ; mémoriser « vérifié » et ne revérifier qu'après erreur, reprise ou branchement. **Passe obligatoire par le skill `hardware-safety-review`** |
| E5 | SuperIO : la puce est re-détectée (lecture de `LpcIO.bin`, sondage des ports 0x2E/0x4E, WMI `Win32_BaseBoard`) à chaque écriture et à chaque canal | `crates/opengear-mainboard/src/superio.rs:944, 960, 891-903, 1522, 1820, 1924, 2216+` | 7 chargements et plus de 175 ms pour 7 canaux | Réutiliser la session `SNAPSHOT_SESSION` (`superio.rs:1079`) sous le même verrou ISA ; écrire tous les canaux dans une seule session. **`hardware-safety-review`** |
| E6 | Le profil actif est cloné en entier trois fois par réveil de boucle (toutes les 12 ms) ; plus de 8 autres sites | `backend.rs:1437, 1491, 1523, 1597, 1604` ; `backend.rs:350, 461, 485, 1880, 1942` ; `state.rs:243` ; `commands.rs:1871` ; accesseur absent : `crates/opengear-core/src/profile.rs:456` | des milliers d'allocations par seconde | Ajouter `fn active_profile(&self) -> &KeyboardProfile` ; scinder les emprunts ; calculer les trois indicateurs en un passage, seulement si la config change (compteur de génération) |

### P1 bis : efficacité, constats complémentaires

| # | Constat | Où | Coût estimé | Correctif proposé |
|---|---|---|---|---|
| E7 | `Lighting::zones()` reconstruit à chaque image pour chaque appareil ; Corsair alloue un `Vec<KeyDef>` et fait une recherche linéaire par touche | `backend.rs:1630`, `crates/opengear-corsair/src/model.rs:905-925` | ~14 000 comparaisons et ~250 allocations par clavier et par image à 30 i/s | Mettre en cache le `Vec<Zone>` par appareil, invalidé sur `resize_zone`, changement de disposition ou reconnexion ; garder `frame_len` en cache |
| E8 | Énumérations HID répétées : `CorsairDriver::discover` lance 6 sous-découvertes, chacune avec `HidApi::new()` ; `open_candidate` le refait par sous-appareil ; `reconnect_all` scanne deux fois ; `check_hotplug` puis `reconnect_vendors` scannent deux fois | `corsair/model.rs:120-141`, `asetek.rs:135`, `commander.rs:143`, `platinum.rs:207`, `psu.rs:125`, `legacy_headset.rs:132`, `transport.rs:169, 199` ; `backend.rs:1781-1782`, `1707`, `1764` | 20 à 100 ms par `HidApi::new` sur le chemin critique du démarrage et du branchement | Une seule énumération par passe, transmise aux sous-découvertes ; `new_without_enumerate()` + `open_path` ; signature dérivée de `scanned_devices` avec `signature_from_detected` |
| E9 | `TelemetryCollector::new()` s'exécute en série avant la découverte parallèle (connexion WMI, 5 requêtes, init NVML/ADL2) | `backend.rs:224` (avant le `thread::scope` ligne 226), `telemetry.rs:477-547`, `telemetry.rs:378-386` | 100 à 500 ms ajoutées avant le premier appareil affiché | Construire dans un thread du `scope` (les deux lecteurs sont déjà `unsafe impl Send`, `telemetry.rs:122, 252`) ; réutiliser `static_info.motherboard` au lieu de la requête `Win32_BaseBoard` de SuperIO |
| E10 | `telemetry_json` recrée l'énumérateur WASAPI à chaque seconde (init COM, deux `CoCreateInstance`, quatre `Activate`) | `crates/opengear-app/src/ui/state.rs:191` → `crates/opengear-app/src/audio_ext.rs:199-229` | 1 à 5 ms de backend par seconde, plus du churn COM | Garder en cache l'énumérateur, les endpoints et les interfaces volume/meter (comme `RENDER_METER_CACHE`), ou utiliser `IAudioEndpointVolumeCallback` et `IMMNotificationClient` |
| E11 | Audio : la surveillance micro interroge en boucle (sleep 2 ms, ~500 réveils/s) ; le DSP calcule `lin_to_db` / `db_to_lin` (log10 / powf) 4 à 6 fois par trame à 48 kHz ; la fenêtre de Hann est recalculée à chaque FFT ; un Vec de 2 Ko est alloué par trame | `crates/opengear-platform/src/mic_monitor.rs:221`, `voice_dsp.rs:591, 599, 611, 621, 658, 677`, `audio_ext.rs:73, 497` | ~250 000 appels transcendants par seconde (0,5 à 1 % d'un cœur, dans audiodg) | Événementiel WASAPI (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK` + `WaitForSingleObject`) ; seuils pré-convertis en linéaire ; table `const` pour Hann ; buffer réutilisé |
| E12 | Capteurs lus en double toutes les 3 s : SuperIO par le thread capteurs (`ui/mod.rs:320` → `sensors.rs:46`) et par `refresh` via `poll_cooling` (`superio.rs:2212`, `backend.rs:577`). Pas de cache des échecs : WMI LibreHardwareMonitor / OpenHardwareMonitor reconnectés toutes les 3 s si rien n'est installé (`sensors.rs:78-90`) ; `AMDFamily17.bin` et `IntelMSR.bin` rechargés à chaque tick (`cpu_temp.rs:79-90`) ; NVML/ADL2 initialisés séparément par `telemetry.rs` et `gpu_cooling.rs` | voir les références de la colonne « Constat » | Lectures SuperIO doublées sous le mutex ISA ; WMI interrogé en boucle pour rien | Un seul propriétaire du snapshot ; mémoriser les échecs (nouvelle tentative toutes les quelques minutes) ; un seul lecteur GPU partagé |
| E13 | `Device::info()` renvoie une valeur possédée (3 à 4 `String`, parfois un `format!` à chaque appel) ; `device_mut` fait une recherche linéaire ; `poll_cooling` tourne chaque seconde même fenêtre fermée, avec `overridden_cooling_ids` qui alloue | `superio.rs:2183`, `devices.rs:171`, `backend.rs:571-597` | ~4 appels par appareil et par réveil RGB (voir E1 de S6 / A6) | Ajouter `fn id(&self) -> &str` à `Device` ; ignorer `poll_cooling` si aucun appareil n'a de keep-alive ou d'override et que l'UI est fermée |

Petits points non classés :
- `keyboard_view` est reconstruit toutes les 2 s pendant l'effet de frappe réactive (`backend.rs:1415-1429`, `ToUnicodeEx` par touche). Le recalcul pourrait être déclenché par un changement de disposition clavier (HKL).
- Le repli de découverte matérielle toutes les 30 s (`backend.rs:1149`) double la gestion `WM_DEVICECHANGE` déjà débouncée (`system_events.rs:189-200`).
- Le suivi de l'application au premier plan toutes les 750 ms pourrait utiliser `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`.

### P2 : architecture, correctif au mauvais niveau (altitude)

| # | Constat | Où | Correctif proposé | Coût |
|---|---|---|---|---|
| A1 | L'app devine le pilote depuis le préfixe d'id (voir B1) | `devices.rs:51`, `backend.rs:1744`, `fan_watchdog.rs:67` | Enregistrer le pilote qui a produit chaque appareil à `discover()` ; éventuellement un type `DeviceId { driver, local }` dans core. Garder les ids actuels évite de migrer les profils | S–M |
| A2 | Planchers ventilateur/pompe redéfinis dans 8 crates | `corsair/asetek.rs:23`, `bragi_cooling.rs:23`, `commander.rs:22`, `platinum.rs:20`, `psu.rs:23` ; `hp/omen.rs:46` ; `nzxt/proto.rs:56` ; `mainboard/superio.rs:279, 288` ; `platform/gpu_cooling.rs:14` | Ajouter un rôle (`pump`, `fan`, `psu`…) dans `FanInfo` (`core/src/fans.rs:14`) ; constantes de plancher dans core ; `clamp_target` (`fans.rs:66`) partout. HP clampe à la main dans `omen.rs:1180-1183` | S–M, **hardware-safety-review** |
| A3 | Marqueur de crash avec une liste de restauration par backend (`wmi_restore`, `superio_restore`) | `fan_watchdog.rs:15, 20-34, 185` | Chaque `Cooling` renvoie un jeton de restauration sérialisable ; marqueur = `Vec<(driver, device_id, token)>` | M |
| A4 | Champs historiques dans core, migrés par préfixe d'id à chaque découverte | `backend.rs:2176-2222` (`corsair:`, `asus_aura:`, `hp_omen:`) ; `core/src/profile.rs:140-151, 255-258` ; `core/src/cooling.rs:463` (`silent_loop3_preset`, `commands.rs:1497`) | Migration unique au chargement de la config, puis suppression des champs ; renommer les presets pompe en noms génériques ; `seed_and_resize_device_lighting` (`backend.rs:2210-2222`) clone chaque nombre de zones pour contourner l'emprunt (à supprimer avec `active_profile(&self)`) | S |
| A5 | Scanner HID dans core : table de marques codée en dur, `hidapi`, et l'app parse le texte de statut | `core/src/scanner.rs:5-52, 56`, `core/Cargo.toml`, `core/src/device.rs:5-35`, `app/src/ui/state.rs:265-276` (`driver_status.starts_with("Supporté")`) | `Driver::claims(vid, pid, usage_page) -> bool` ; scanner déplacé dans platform ; supprimer la comparaison de texte | S–M |
| A6 | Sept couches d'I/O HID en parallèle, ~13 énumérations USB par branchement, chaînes `"mock://"` et `#[cfg(not(test))]` en production | traits `AuraIo`, `HidIo` (corsair, logitech), `HxIo`, `NzxtHidIo`, `RazerIo`, `SsIo` ; `corsair/transport.rs:291, 336, 387`, `corsair/device.rs:737`, `logitech/headset.rs:196` ; `mainboard/ene.rs:184, 204, 239` | Un seul trait `HidIo` dans platform (avec `reopen()` et `sleep()`) ; une énumération partagée passée à `discover` ; retry de reconnexion dans un seul endroit | M–L, crate par crate |
| A7 | L'app lit le préfixe d'effet `"shutdown:"` de l'ASUS | `app/src/ui/commands.rs:1148, 1168` ; `asus/src/aura.rs:746, 806` | Champ `persist_as_last: bool` sur `HardwareEffect` (`core/src/lighting.rs:115`) | S |
| A8 | Ids et ids de réglages codés en dur dans l'UI | `ui/js/views/performance.js:184-188, 381` ; `ui/js/modals.js:139` (confirmation seulement pour `superio:mainboard`) ; `ui/js/views/profiles.js:12` (`corsair.hw_profile`) ; `ui/js/views/input.js:439`, `main.rs:788` (`logitech.onboard_mode`) ; `ui/js/state.js:260-265` ; `ui/js/views/system.js:126` | Métadonnées côté backend : `Setting.role`, `requires_confirmation`, `superseded_by`, image fournie par l'appareil | M |
| A9 | Sous-commandes CLI par marque (contraire à « pas de chemin par marque ») | `app/src/main.rs:409-853` (`cmd_hp_probe`, `cmd_corsair`, `cmd_asus`, `cmd_logitech`, `cmd_cooling` figé sur `asus_wmi_cooling`) ; `drivers.rs:44` | CLI générique `device list \| info \| set \| lighting \| eq` sur les traits existants ; retire ~400 lignes | M |
| A10 | Diagnostics et liens d'assistance supposent ASUS | `commands.rs:571-590` (id `asus_wmi`), `commands.rs:618-631` (alerte `asus_aura:` sur tout ordinateur), `state.rs:298` (`rog.asus.com`), `state.rs:303-308` | `Driver::diagnostics()` ou `DeviceInfo.support_url` ; fabricant de carte mère depuis la télémétrie | S |
| A11 | Retries SMBus empilés au lieu d'une erreur structurée | `mainboard/ene.rs:176-254` ; `mainboard/ram.rs:765-776` ; verrou `lock_smbus()` pris à la main en 6 endroits (`ram.rs:734, 806, 840`, `smbus.rs:240`, `asus/ram_wmi.rs:92, 122, 143`) ; routage par chaîne `ram.rs:916`, `ene.rs:31` | `Result<u8, SmbusError::{Busy, Nack, Timeout}>` ; retry sur `Busy` dans le bus ; guard de verrou obligatoire pour obtenir un bus ; index de backend au lieu de la chaîne. **hardware-safety-review** | M |
| A12 | Étalonnage vocal contourne `Device` | `app/src/ui/commands.rs:1809-1868` (`voice_calibrate_step`) ; `ui/js/views/voice.js` (~25 ids de réglages) | Étalonnage comme action de `VoiceMicDevice` ; métadonnées d'unité sur `Control` | S backend, M UI |
| A13 | Code GPU dans platform | `platform/src/gpu_cooling.rs` (2 174 lignes : NVML, ADL2, ADLX) ; `platform/src/telemetry.rs:244-260` (second chargeur NVML) | Crate `opengear-gpu` enregistré dans `drivers.rs` et `VENDOR_MARKERS` ; un seul chargeur NVML partagé | S–M |
| A14 | L'app appelle WASAPI/COM directement | `app/src/audio_ext.rs:124-185, 358` | Déplacer dans platform ; ajouter `CoCreateInstance` et `IMMDevice` à `APP_FORBIDDEN` | S |
| A15 | Type d'appareil et capacités déduits du nom du produit | `corsair/device.rs:470-498` ; `razer/model.rs:137, 316, 522, 861` ; `hyperx/tables.rs:192, 337-355` | Mettre les drapeaux dans les tables générées | S par crate |

Pansements jugés acceptables : `fan_watchdog.rs:138` et `:325` (renommage, 500 ms), `tray_icon.rs:1464` (taskkill, couvert par le marqueur), `superio.rs:1493` (handshake EC réel), `logitech/hidpp.rs:569` (retry sur erreur 0x08 structurée).

### P3 : code dupliqué (réutilisation)

| # | Constat | Où | Correctif |
|---|---|---|---|
| R1 | Trait HID `write` / `read_timeout` copié 4 fois, avec 8 types enveloppeurs | corsair `transport.rs:13, 18` + `asetek.rs:103`, `commander.rs:102`, `legacy_headset.rs:99`, `platinum.rs:173`, `psu.rs:98` ; logitech `hidpp.rs:170, 175` ; nzxt `device.rs:16, 25` ; asus `aura.rs:182` ; hyperx `proto.rs:10` et steelseries `proto.rs:7` (même trait, deux noms) | Module `opengear_core::hid` avec un trait `HidIo` implémenté pour `HidDevice` (~150 lignes) |
| R2 | Boucle « énumérer, dédupliquer, ouvrir » copiée 6 fois | `corsair/asetek.rs:134-157`, `commander.rs:142-165`, `legacy_headset.rs:131-158`, `platinum.rs:206-229`, `psu.rs:124-147` ; `nzxt/device.rs:62-85` | `scanner::open_matching(vid, filter)` (~120 lignes). Ils divergent déjà : filtre de page d'usage dans legacy_headset ; razer, steelseries, hyperx ouvrent autrement |
| R3 | Conversion pourcentage ↔ brut écrite ~20 fois avec des arrondis différents | superio `609, 1251, 1302, 1369, 1440, 1548, 1562, 1599, 1605, 1752` ; hyperx `ops.rs:1344` (arrondi) vs `proto_ngenuity.rs:257, 548, 913, 932` (troncature) ; corsair `platinum.rs:328, 339` ; logitech `keyboard.rs:160, 380` ; steelseries `model.rs:612` ; razer `model.rs:543, 551` | `pct_to_raw(pct, max)` et `raw_to_pct(raw, max)` dans core. Constaté : 50 % donne 127 ou 128 selon la copie |
| R4 | Lecture des valeurs de réglage répétée ~80 fois | `as_f64().context("nombre attendu")` (35) et `as_bool().context("booléen attendu")` (45), dans 9 fichiers. Corsair a déjà `number`, `flag`, `parsed` (`corsair/model.rs:215-229`) | Méthodes sur `Value` (`core/src/driver.rs:168`). Corriger aussi le repli silencieux à 100 (`hyperx/model.rs:192`, `steelseries/model.rs:186`) |
| R5 | Hachage d'id d'appareil en trois copies, résultats différents | `corsair/device.rs:520-526` (FNV-1a, xor puis multiplication) ; `hyperx/model.rs:143-145` et `steelseries/model.rs:141-143` (FNV-1, multiplication puis xor) ; casse hex incohérente (`logitech/model.rs:172`, `razer/model.rs:518`). Id reparsés dans `app/src/ui/state.rs:30` et `logitech/hidpp.rs:797` | `device_id(driver, vid, pid, uniq)` et `path_slug` dans core. **Changer le hachage change les ids enregistrés : migration nécessaire** |
| R6 | Requête/réponse Corsair copiée 3 fois, plus une variante | `asetek.rs:200-220`, `platinum.rs:285-308`, `psu.rs:~185-204` ; variante `commander.rs:219-240` | Une fonction dans `transport.rs` (~60 lignes). Règles de retrait de l'octet de report id différentes (`n == 65` vs `n > 16`) |
| R7 | HyperX réécrit les helpers hex et perd la garde | `hyperx/ops.rs:328-342` | Utiliser `Rgb::to_hex` / `Rgb::from_hex` (`core/src/color.rs:36-50`) ; voir B3 |
| R8 | `Rgb::scale` réécrit deux fois | `corsair/bragi_cooling.rs:246-250` (identique) ; `hyperx/model.rs:382-392` (troncature `/100`, core arrondit) | `Rgb::scale` (`core/src/color.rs:52`) |
| R9 | Convention d'id `fan_{i}` et boilerplate `Cooling` recopiés | format/parse : `asetek.rs:312/350`, `platinum.rs:412/443`, `commander.rs:371/520`, `bragi_cooling.rs:302`, `nzxt/device.rs:171`, `platform/gpu_cooling.rs:382/406`, `hp/omen.rs:1159` ; `asetek.rs:300-360` et `platinum.rs:400-455` quasi identiques | Déplacer `parse_fan_index` (`mainboard/superio.rs:2163`) dans `core::fans` |
| R10 | Attributs de sécurité « DACL nulle » construits 3 fois | `platform/voice_apo.rs:340-352`, `app/tray_icon.rs:837-850` (et `CreateMutexW` refait pour le verrou d'instance) | Exposer la fonction existante de `platform/named_mutex.rs:39-64` |
| R11 | `to_wide` défini 7 fois, et `encode_wide().chain(Some(0))` inliné ~20 fois | `named_mutex.rs:26`, `pawnio.rs:85`, `audio_fx.rs:69`, `voice_apo.rs:124`, `app/system_events.rs:155`, `tray_icon.rs:369, 1267` ; inline : `elevation.rs:48-49, 84-86`, `pawnio.rs:460-467`, `corsair/transport.rs:76` | Une fonction publique dans platform |
| R12 | Requêtes WMI d'identité système répétées | `hp/omen.rs:325-349`, `mainboard/superio.rs:892-903` ; déjà fait dans `platform/telemetry.rs:483-512` | `platform::system_identity()` en cache, ou `WmiConn::query_first_str(wql, field)` (raccourcit ~14 chaînes) |
| R13 | Setters HP OMEN répétés (7 fonctions, même squelette) | `hp/omen.rs:695-810`, `855-875` | Un helper `omen_exec(method, cmd, type, payload, action)` (~80 lignes) |
| R14 | Sélection d'interface/usage HID écrite 3 à 4 fois | `razer/model.rs:607`, `steelseries/model.rs:61-75`, `hyperx/tables.rs:1718` (scoring, à garder à part), `corsair/legacy_headset.rs:146` | `HidSelector::matches(&DeviceInfo)` dans core (priorité basse) |
| R15 | PawnIO refait une élévation UAC | `platform/pawnio.rs:460-480` vs `platform/elevation.rs:73` | Option « sans attendre » sur `run_elevated_command` (priorité basse) |

Faux positifs vérifiés : les CRC (`crc16_asetek`, `crc8_platinum`, `crc16_ccitt` logitech, XOR razer) sont des algorithmes différents ; `clamp_target` et `polling_rate_options` sont cohérents ; `Zone::linear` et `Zone::single` aussi.

### P4 : simplification et découpage

| # | Constat | Où | Correctif |
|---|---|---|---|
| S1 | Deux chemins de restauration SuperIO identiques (~110 lignes) | `superio.rs` `restore_fan_auto` (~1808-1912) et `restore_saved_states` (~1914-2055) | Une fonction `restore_channel(&sess, chip, &SuperIoSavedState) -> Result<()>` appelée depuis les deux (corrige aussi B2) |
| S2 | `set_fan_pwm` fait 290 lignes, schéma répété par famille | `superio.rs:1515-1806` | Petit type par famille (`read_state`, `apply`, `readback_ok`) ; une fonction générique pour vérification et retour arrière ; `pct_to_raw`/`raw_to_pct` ; `ite_ctrl_regs(spec)` ; `relock()` (`ISA_MUTEX` pris 7 fois). Économie ~150 lignes |
| S3 | `handle_cmd_inner` : un seul `match` de ~1 260 lignes, ~92 branches | `app/src/ui/commands.rs:788-2050` | Découper par domaine (`cmd_input_*`, `cmd_lighting_*`, `cmd_cooling_*`, `cmd_profile_*`) ; fusionner les 8 branches de raccourcis (`commands.rs:1533-1650`) en 2 ; helper `commit_and_state()` (queue commune, 32 occurrences). **Incohérence à corriger** : les deux branches « set layer » lancent le moteur d'entrée et sautent `sync_tray_state` ; la branche « set touche simple » ne le lance pas |
| S4 | `BackendEngine::new` et `new_headless` dupliquent un struct de 45 champs | `backend.rs:297-344` et `376-423` | `new` appelle `new_headless` puis surcharge ~10 champs. `new` (350-359) réimplémente une version plus faible de `profile_needs_input_engine()` (`backend.rs:1848`) : l'appeler |
| S5 | `run_loop` fait 365 lignes ; l'envoi JS de hotplug est copié 12 fois | `backend.rs:911-1276` ; chaîne `"window.__ogHotplug && window.__ogHotplug({st});"` aux lignes 832, 847, 996, 1067, 1154, 1181, 1299, 1309, 1319, 1329, 1406, 2043 | Helper `emit_state(&mut self, proxy)` ; sortir les blocs en méthodes ; regrouper les 11 `last_*: Instant` dans une struct `Timers` |
| S6 | Hook d'entrée : le bloc « supprimer l'appui, avaler le relâchement » est copié ~11 fois ; clone et recherche linéaire à chaque événement | `input/engine.rs:1284-1370` (clavier), `1522-1650` (souris) ; `engine.rs:1183` (`resolve_vk(...).cloned()`) ; `keys.rs:344` (`to_ascii_uppercase` + scan de 136 entrées) ; `engine.rs:853` (répétition de macro jusqu'à 125 Hz) | `swallow_key(vk, is_down)` et `swallow_mouse(slot, is_down)` ; noms résolus dans `update_rules` ; règles en `Arc<KeyAction>` ou enum compilées ; thread de répétition persistant alimenté par canal (au lieu d'un thread par pression, `engine.rs:961-962`) |
| S7 | Undo : config clonée et sérialisée deux fois en JSON à chaque commande | `commands.rs:324-333` ; liste de `Vec` tronquée par `remove(0)` ; `ui["can_undo"]` écrit deux fois (334-340) | `#[derive(PartialEq)]` sur `AppConfig` et comparer ; `VecDeque` ; compteur de génération |
| S8 | `tray_icon.rs` (1 730 lignes) mélange tray et installeur | `app/src/tray_icon.rs` : 817-1650 (instance unique, tâche planifiée, démarrage auto, raccourcis, install, désinstall) | Déplacer dans `install.rs` (déplacement pur, 5 appels dans `main.rs`) |
| S9 | Fichier GPU de 2 174 lignes | `platform/src/gpu_cooling.rs` | Découper par fabricant (voir A13) |
| S10 | Trait privé qui recopie `Cooling` et wrapper qui ne fait que transférer | `GpuCoolingBackend` (`platform/gpu_cooling.rs:135-146`) recopie `Cooling` ; `GpuCoolingDevice` (1875-1923) ne fait que transférer 5 méthodes ; 15 getters d'une ligne | `trait GpuCoolingBackend: Cooling + Send`, ou chaque backend implémente `Device + Cooling` |
| S11 | Trois parcours de découverte identiques (filtre `experimental` + opt-in, série si `len <= 1`, sinon `thread::scope`) | `app/src/ui/devices.rs:45-96` (`rediscover_for_vendors`, qui évalue le filtre deux fois), `100-121` (`discover_all`), `125-165` (`discover_dormant_wireless`) | `fn active(drivers, enabled)` et `fn par_map` (~50 lignes) |

### P5 : code mort (gains faciles)

- `superio.rs:488-499` `identify_nuvoton` et `superio.rs:565-569` `identify_ite` : enveloppes de tuples, utilisées seulement par les tests. Faire asserter les tests sur `identify_nuvoton_bank` / `identify_ite_spec`, puis supprimer.
- `crates/opengear-platform/src/wmi.rs:54` `WmiVal::as_i64` : `#[allow(dead_code)]` sans justification (interdit par AGENTS.md §4), sans appelant.
- `crates/opengear-app/src/system_events.rs:21` `SysEvent::id` : utilisée seulement par les tests.
- Ré-exports SuperIO inutilisés hors crate (`crates/opengear-mainboard/src/lib.rs:21-27`) : `set_superio_fan_pwm`, `safe_superio_duty` (tests seulement), `restore_all_superio_fans_auto`, `restore_superio_fan_auto`, `set_superio_fan_pwm_with_floor`. Passer en `pub(crate)` et supprimer `set_superio_fan_pwm` (`superio.rs`, enveloppe qui ajoute le plancher par défaut).
- `crates/opengear-hp/src/omen.rs:1323-1334` `trait HpqBiosInt` : une seule implémentation (`WmiConn`). Une fonction libre `exec_hpq_bios_int(&WmiConn, …)` suffit.
- Plusieurs `#[allow(...)]` sans justification écrite : `wmi.rs:54`, `crates/opengear-app/src/local_assets.rs:405`, `crates/opengear-corsair/src/device.rs:619`, `crates/opengear-corsair/src/hwp.rs:508`, `crates/opengear-input/src/engine.rs:1734`.

Non signalés volontairement : les tables générées (`razer/tables.rs`, `hyperx/tables.rs`, `steelseries/tables.rs`, générées par `tools/protocol-lab/`) et les traits `HidIo`/`HxIo`/`SsIo` de simulation (mocks), car la règle d'architecture interdit de les partager entre crates marque.

## 5. Ordre de travail suggéré

1. **Vérifier B1, B2, B3** par test unitaire ou lecture ciblée, puis corriger. B1 nécessite de migrer ou de garder les ids enregistrés.
2. **Gains rapides** (une demi-journée chacun) : E1, E6 (`active_profile`), R7/B3, A7, A10, P5.
3. **Impact fort, effort moyen** : E2, E3, A1 (qui corrige aussi B1), R1 et R2.
4. **Avec `hardware-safety-review`** : E4, E5, A2, A11, S1, S2. À faire ensemble : tous touchent SuperIO, SMBus ou les planchers. Chaque écriture matérielle garde sa lecture préalable et son test unitaire, et le chemin `probe` reste en lecture seule.
5. **Découpages** (S3, S5, S8, A9) : un seul changement par PR, sans logique modifiée.

## 6. Points à ne pas perdre

- Les correctifs de sécurité déjà poussés sur `fix/hardware-safety-restore` ne couvrent pas les points 7 à 10 de la première revue (relecture après écriture SuperIO, Max Fan OMEN, plafonnement u8 dans `commands.rs:1967`, `#[allow]`). Ils restent à faire.
- Rien n'a été testé sur matériel réel : tout ce qui touche SuperIO, SMBus, RAM ou flash doit être signalé comme non vérifié tant que ce n'est pas le cas (AGENTS.md §4).
- Le changement d'algorithme de hachage (R5) et le changement d'id (A1) modifient les identifiants enregistrés dans les profils : il faut une migration.

## 7. Reprendre avec un autre agent

Lire ce fichier, puis `AGENTS.md` et `docs/ARCHITECTURE.md`. Exemple de demande : « Reprends le point E1 de `docs/AUDIT-QUALITE-2026-11.md` : cache de l'autostart. Vérifie le constat dans le code, puis corrige et ajoute un test. Lance `cargo test -p opengear-app --locked` puis `cargo clippy -p opengear-app --all-targets --locked -- -D warnings`. »

Consignes pour l'agent : ne pas committer sans demande, ne pas toucher à `CLAUDE.md` ni à `docs/ARCHITECTURE.md` (modifications locales de l'utilisateur), ne jamais affirmer qu'un correctif matériel est vérifié sans matériel réel.
