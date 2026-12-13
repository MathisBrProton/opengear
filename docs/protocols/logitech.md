# Protocole Logitech G (HID++ 2.0, récepteurs Lightspeed & Centurion)

> **Note salle blanche** : Fiche technique factuelle (sans reprise de code ni de binaire propriétaire tiers). Tout paramètre non vérifié sur matériel réel est signalé explicitement (**incertain**). L'origine de chaque fait (spec publique Logitech, analyse de binaire G HUB, projets tiers) est détaillée dans la section [Provenance de logitech_ghub.md](logitech_ghub.md#provenance). Specs publiques Logitech utilisées : dossier « HID++ 2.0 » publié par Logitech (https://drive.google.com/drive/folders/0BxbRzx7vEV7eWmgwazJ3NUFfQ28) et son miroir partiel https://lekensteyn.nl/files/logitech/.

---

## 1. Transport USB HID et cadrage

- **VID USB** : `0x046D` (`Logitech`)
- **Interfaces HID++ 2.0** :
  - Usage Page `0xFF00` : rapports courts (`0x10`, 7 octets) et longs (`0x11`, 20 octets), avec usage `0x0001` (court uniquement, 3 octets max de paramètres) ou `0x0002` (long).
  - Usage Page `0xFF43` / usage `0x0202` : interface HID++ étendue sur plusieurs claviers (ex. G513 `046D:C33C`) et périphériques Lightspeed.
- **Format de trame HID++ 2.0** :
  - Octet 0 : ID de rapport (`0x10` court = 7 octets, `0x11` long = 20 octets)
  - Octet 1 : `device_index` (`0xFF` en filaire USB ou casque direct, `0x01..=0x06` derrière un récepteur USB sans fil)
  - Octet 2 : `feature_index` (résolu via Root `0x0000` / FeatureSet `0x0001`)
  - Octet 3 : `(function_id << 4) | software_id` (`function_id` sur les 4 bits de poids fort)
  - Octets 4+ : paramètres de requête ou charge utile de réponse (remplissage à `0x00`)
  - Réponse d'erreur HID++ 2.0 : octet 2 = `0xFF`, octet 3 = `feature_index`, octet 4 = `(fn << 4) | sw_id`, octet 5 = code d'erreur (`0x01..0x09`, `0x08 = Busy`).

### Récepteurs USB identifiés (Lightspeed / Unifying / ChargePad)

| PID | Rôle typique |
|---|---|
| `0xC539` | Récepteur souris/clavier Lightspeed 1re gén. |
| `0xC53A` | Tapis de charge sans fil POWERPLAY + récepteur intégré |
| `0xC53D` | Récepteur clavier G613 / clavier Lightspeed |
| `0xC53F` | Récepteur G305 / Lightspeed |
| `0xC541`, `0xC545`, `0xC547` | Récepteurs Lightspeed / 2K–8K multi-périphériques |

### Transport Centurion (nouvelle génération audio sans fil, ex. G735)

- Certaines gammes audio récentes utilisent un transport dédié (`CenturionTransport` / `CenturionPacketLayer`) au-dessus du bus HID, avec racine `0x0000`, table de features `0x0001`, et routage sous-périphérique `0x0003`.
- **Important** : le cadrage exact des rapports `CenturionPacketLayer` n'a pas encore été capturé sur un casque Centurion réel (**incertain**). La prise en charge sur matériel réel nécessitera une capture HID dédiée ; les identifiants de features Centurion (`0x0108`, `0x0600`..`0x0636`) ci-dessous décrivent les payloads applicatifs correspondants.

---

## 2. Features système, type d'appareil & batterie

### Type d'appareil (`0x0005` DeviceType / Name)

- `DeviceType` HID++ 2.0 : `0 = Keyboard`, `3 = Mouse`, `8 = Headset`.
- Certains claviers récents (ex. G513 `046D:C33C`) exposent un endpoint audio/HID secondaire ou une table de features spécifique : il est impératif de vérifier `DeviceType == 0` et l'absence de features DPI/Audio avant de classer un appareil.

### Batterie unifiée (`0x1004` Unified Battery)

| Fonction | Sens | Format octets | Détail |
|---|---|---|---|
| `fn 0` (`0x00`) | Réponse | `[flags_niveaux, flags, nb_niveaux]` | Capacités batterie |
| `fn 1` (`0x10`) | Réponse | `[soc_pct, level_0_3, status, ext_power, ...]` | `soc_pct` (0..100), `status`: `0 = Discharging`, `1 = Charging`, `2 = AlmostFull`, `3 = Full`, `4 = SlowCharging`, `5..=7 = Error` |
| `fn 2` (`0x20`) | Requête | `[]` | Demande l'affichage/notification batterie sur l'appareil |

### Tension batterie (`0x1001` Battery Voltage)

| Fonction | Sens | Format octets |
|---|---|---|
| `fn 0` (`0x00`) | Réponse | `[mv_hi, mv_lo, flags]` (`bit 7` = en charge) |

### Modèles d'autonomie (`powermodel` / `battery_hours`)

Les courbes de décharge et bilans de puissance (`Wh` / `mAh` vs courant MCU + capteur + polling radio) permettent d'estimer les heures restantes à partir du SoC (%) et du polling rate actif. Exemples vérifiés sur modèles matériels :
- `PRO X SUPERLIGHT` (`046D:4093`) : `874 mWh`, capteur HERO `1.5456 mW`, MCU STM32 `2.3064 mW`, radio selon intervalle (`8ms: 2.2036 mW`, `4ms: 3.0738 mW`, `2ms: 4.8142 mW`, `1ms: 8.2951 mW`) (~70 h max à 1000 Hz).
- Autres souris/casques/claviers sans fil : estimation proportionnelle au pourcentage mesuré via les autonomies nominales constructeur (`G502 LIGHTSPEED ~60h`, `G903 HERO ~140h`, `G703 HERO ~35h`, `G305 ~250h`, `G915 ~30h`, `G915 TKL ~40h`, `G533 ~15h`, `G535 ~33h`, `G733 ~29h`, `G735 ~56h`, `PRO X WIRELESS ~20h`, `G933 / G935 ~12h`).

### Paramètres globaux & veille (`0x8103` Global Device Settings)

| Fonction | Requête | Réponse | Tags connus (BE16) |
|---|---|---|---|
| `fn 2` (`0x20`) | `[tag_hi, tag_lo]` | Données du tag | `0x0001` : délai d'économie d'énergie (`PowerSavingTimeout`), `0x0002` : délai d'extinction (`PowerOffTimeout`), `0x0003` : effet lumineux personnalisé, `0x0011` : luminosité écran |
| `fn 5` (`0x50`) | `[tag_hi, tag_lo, val...]` | Écho | Encodage en minutes (`0 = Jamais`, valeurs UI standard : `1, 2, 5, 10, 15, 30, 60`) |

---

## 3. Fonctionnalités Souris

| Feature ID | Nom | Fonctions principales (4 bits forts) | Format & valeurs |
|---|---|---|---|
| `0x2110` | SmartShift | `fn 0` lire, `fn 1` écrire | `[wheel_mode (1=FreeSpin, 2=Ratchet), auto_disengage (1..=100, 0xFF=off)]` |
| `0x2111` | SmartShift Tunable Torque | `fn 0` caps, `fn 1` lire, `fn 2` écrire | Caps: `[flags (bit0=tunable), def_disengage, def_torque, max_force]`. Get/Set: `[wheel_mode, auto_disengage, torque]` |
| `0x2121` | HiRes Wheel | `fn 0` getWheelCapability, `fn 1` getWheelMode, `fn 2` setWheelMode, `fn 3` getRatchetSwitchState | Caps : octet 0 multiplicateur, octet 1 `bit 2 = hasInvert`, `bit 3 = hasSwitch`, `bit 4 = hasAnalyticsData` (v1). Mode (1 octet) : **`bit 0 = target`** (1 = molette détournée en notifications HID++, elle ne défile plus sous Windows), `bit 1 = résolution haute`, `bit 2 = inversion` (rapports HID natifs seulement), `bit 3 = analytics` (v1). Écriture OpenGear : lecture `fn 1` puis réécriture avec seul le bit résolution ou inversion modifié. Source : spec publique Logitech `x2121_hires_wheel` v0/v1. |
| `0x2130` | Ratchet Wheel (molette standard, basse résolution) | `fn 0` GetWheelMode, `fn 1` SetWheelMode | `[bit 0 = divert]` : 0 = rapports HID, 1 = notifications HID++ (la molette ne défile plus sous Windows). **Ce n'est pas** une bascule cranté / roue libre (celle-ci est `0x2110` SmartShift). OpenGear n'utilise pas cette feature. Source : spec publique `x2130_ratchetwheel`. |
| `0x2201` | Adjustable DPI | `fn 0..fn 3` | Sensor 0, BE16 DPI min/max/actif |
| `0x2202` | Extended Adjustable DPI | `fn 0` count, `fn 1` caps, `fn 2` plages, `fn 4` LOD list, `fn 5` lire, `fn 6` écrire | `flags bit0` = X/Y indépendant, `flags bit1` = LOD (`0=Low, 1=Med, 2=High`). Set `fn 6`: `[idx, x_hi, x_lo, (y_hi, y_lo)?, (lod)?]` |
| `0x2205` | Pointer Motion Scaling | `fn 0` lire, `fn 1` écrire | BE16 virgule fixe 8.8 (`0x0100` = ×1, plage recommandée `0x0010..=0x1000`). Source : spec publique `x2205_pointermotionscaling`. |
| `0x2230` | Angle Snapping | `fn 0` lire, `fn 1` écrire | `[0/1]` (**incertain** : pas de spec publique trouvée) |
| `0x2240` | Surface Tuning | `fn 0` lire état (9 octets), `fn 1` appliquer | Calibration surface capteur (**incertain** sur détail des modes surface avancés) |
| `0x8060` | Report Rate | `fn 0` caps (ms bitmask), `fn 1` lire, `fn 2` écrire | Intervalle en ms (`8=125 Hz, 4=250 Hz, 2=500 Hz, 1=1000 Hz`) |
| `0x8061` | Extended Report Rate | `fn 0` caps, `fn 1` list BE16, `fn 2` lire, `fn 3` écrire | Index `0..6` → `125, 250, 500, 1000, 2000, 4000, 8000 Hz` |
| `0x8100` | Onboard Profiles | `fn 0..fn C` | Mémoire embarquée flash/ROM (profils DPI/boutons/RGB, CRC-16 CCITT). Bytecode des macros : [logitech_onboard_macros.md](logitech_onboard_macros.md) (**incertain**). |

---

## 4. Fonctionnalités Clavier & Contrôles

| Feature ID | Nom | Fonctions principales | Format & valeurs |
|---|---|---|---|
| `0x40A2` | Fn Inversion | `fn 0` lire, `fn 1` écrire | Get: `[inverted != 0, gshift != 0]`. Set: `[enabled (0/1)]` |
| `0x40A3` | Multi-Host Fn Inversion | `fn 0` lire `[host_idx]`, `fn 1` écrire `[host_idx, inverted]` | Get: `[host, inverted, default, caps]` (`host_idx = 0` par défaut) |
| `0x4521` | Disable Keys (Game Mode) | `fn 0` caps, `fn 1` lire `[0]`, `fn 2` écrire `[mask]` | Masque 5 bits : `bit0 = Win Gauche (0x01)`, `bit1 = Win Droite (0x02)`, `bit2 = Menu/Contexte (0x04)`, `bit3 = CapsLock (0x08)`, `bit4 = Tab (0x10)`. Mode Jeu standard = `0x07` (Win G/D + Menu) ou `0x03` (Win G/D). |
| `0x4522` | Disable Keys By Usage | `fn 0` max count, `fn 1` désactiver `[usages...]`, `fn 2` réactiver, `fn 3` reset | Usages HID (ex. `0xE3` Win Gauche, `0xE7` Win Droite, `0x65` Menu). |
| `0x4523` | Disable Controls | `fn 0..fn 4` | Désactivation étendue par identifiants de contrôles |
| `0x8010` | G-Key | `fn 0` count, `fn 1` layout BE16, `fn 2` software control `[divert]` | Touches programmables G1..G9 |
| `0x1982` | Backlight | `fn 0` getBacklightConfig, `fn 1` setBacklightConfig (**persistant, NVM**), `fn 2` getBacklightInfo, `fn 3` setBacklightEffect (RAM) | Voir § 4.1. Source : spec publique Logitech `x1982_backlight` v2 et v3. |
| `0x1983` | Keyboard Backlight | `fn 0` lire, `fn 1` écrire `[enabled, 0, level 0..7]` | **incertain** : aucune spec publique ; disposition reprise des notes G HUB (voir [logitech_ghub.md](logitech_ghub.md#provenance)). |
| `0x1990` | Illumination Light | Get/Set illumination & luminosité | Éclairage fonctionnel / webcam |

### 4.1 Backlight `0x1982` (spec publique v2/v3)

- **getBacklightConfig** (`fn 0`) : octet 0 `bit 0 = bcklEn` ; octet 1 options (`bit 0` wow, `bit 1` crown, `bit 2` pwrSave, `bits 3..4` bcklMode en v3 : `1` automatique, `2` manuel temporaire, `3` manuel permanent) ; octet 2 options supportées (`bit 0` wow_s, `bit 1` crown_s, `bit 2` pwrSave_s, `bit 3` autoMode_s, `bit 4` tempManualMode_s, `bit 5` permManualMode_s) ; octets 3..4 liste d'effets. v3 ajoute octet 5 niveau courant (`0..=7`) et trois durées 16 bits **petit-boutistes** (octets 6..11, unité 5 s, plage `0x0001..=0x05A0`).
- **setBacklightConfig** (`fn 1`, écrit en NVM) : `[configuration, options, effet (v2+, 0xFF = inchangé), niveau (v3), durées (v3)]`. Le logiciel ne peut pas choisir le mode manuel temporaire (`2`) ; durée hors plage → `INVALID_ARGUMENT`.
- OpenGear relit toujours la configuration avant d'écrire, ne change que `bcklEn` (et, en v3 avec mode manuel permanent supporté, le mode `3` + le niveau), recopie le reste et refuse d'écrire si la lecture est incomplète ou invalide.

---

## 5. Éclairage RGB & Touche-par-Touche (`0x8040`, `0x8070`, `0x8071`, `0x8080`, `0x8081`)

- **`0x8040` Brightness Control** : `fn 0` caps (`max_be16`), `fn 1` lire `val_be16`, `fn 2` écrire `[hi, lo]`, `fn 3` lire activation (`byte0 & 1`), `fn 4` activer/couper.
- **`0x8070` Color LED Effects** : `fn 0` nombre zones, `fn 1` info zone `[z]`, `fn 3` set effect `[zone, effect_id, R, G, B, sp_hi, sp_lo, ...]` (`0x00=Off, 0x01=Static, 0x03=Cycle, 0x0A=Breathing`).
- **`0x8071` RGB Effects** : `fn 0` discovery (`[0xFF, 0xFF, 0]` / `[zone, 0xFF, 0]`), `fn 1` set effect (`[cluster, effect_id, R, G, B, ...]`, `0x04=Wave`).
- **`0x8080` Per-Key Lighting (v0, ex. G910/G810)** :
  - `fn 0` info générale (comptes BE16), `fn 1` info groupe `[grp_hi, grp_lo]`
  - `fn 2` / `fn 3` écrire couleurs par touches (`[group_hi, group_lo, count_hi, count_lo, (idx, R, G, B)...]`)
  - `fn 4` SetAllKeysToColor (`[group_hi, group_lo, R, G, B, 0, ...]`)
  - `fn 5` Flush (`[persist]`) pour afficher le buffer LED.
- **`0x8081` Per-Key Lighting (v1, ex. G513/G815/G915)** :
  - `fn 0` init `[0, 0]`
  - `fn 1` SetIndividualRgbZones : jusqu'à 4 tuples `(key_id, R, G, B)` par rapport long de 16 octets (padding `0xFF`)
  - `fn 6` SetRangeRgbZones : `[cluster, idx_début, count, params...]`
  - `fn 7` FrameEnd : validation de trame `[b0, b1, b2, frame_hi, frame_lo]` pour synchroniser les LED.

---

## 6. Audio HID++ & Casques (`0x8300`, `0x8305`, `0x8310` & Centurion `0x0108`/`0x06xx`)

| Feature ID | Nom | Fonctions / Format | Notes |
|---|---|---|---|
| `0x8300` | Sidetone | `fn 0` lire `[pct]`, `fn 1` écrire `[pct]` (`0..100`), `fn 2` getMute, `fn 3` setMute | Retour microphone matériel. G PRO X `046D:0AAA` sans `0x8300` : rapport brut, voir [logitech_gpro_sidetone.md](logitech_gpro_sidetone.md) (**incertain**). |
| `0x8305` | Bass Tone / Acoustics | `fn 0` lire `[level]`, `fn 1` écrire `[level]` | Renforcement des basses matériel quand présent |
| `0x8310` | Equalizer | `fn 0` getEqInfo `[bandCount, dbRange, capabilities, dbMin_i8, dbMax_i8]` (min/max à 0 → `±dbRange`), `fn 1` getFrequencies(`index`) → `[index, freq BE16 ×7 max]`, `fn 2` getFrequencyGains(`location` : 0 = EEPROM, 1 = RAM), `fn 3` setFrequencyGains(`persistence` : 0 = RAM, 1 = RAM + EEPROM, 2 = EEPROM seule, gains i8…) — OpenGear envoie `1`, `fn 4/5` réduction de bruit micro | Source : spec publique `x8310_audioeq` v2. Fréquences lues sur l'appareil (ex. 10 bandes `[32 … 16K]`). |
| `0x0108` | Centurion AutoSleep | `fn 0` lire, `fn 1` écrire `[minutes_0, ...]`, `fn 2` état | Minuterie de veille sans fil |
| `0x0600` | Centurion RGB Effects | `fn 0..8` | Effets et contrôle SW/NV |
| `0x0601` | Centurion Mic Mute | `fn 0/3` lire, `fn 1` écrire bit0 | Souris/casque mute micro matériel |
| `0x0604` | Centurion Sidetone | `fn 0` lire, `fn 1` écrire (`[0xFF, level]` v2+, `[level]` v1) | Retour micro Centurion |
| `0x0605` | Centurion ANC | **incertain** (aucune spec publique) : OpenGear lit `fn 0` (`0=Off, 1=ANC, 2=Transparence`) et écrit `fn 1` `[mode]`, puis relit `fn 0` ; sans confirmation, le réglage est signalé non appliqué. `fn 2` n'est jamais utilisé. | Réduction de bruit active / transparence. L'ID n'est utilisé que si l'appareil l'annonce dans sa table de features (racine `0x0000` / `0x0001`) ; sinon le réglage est masqué. Une version antérieure de cette fiche donnait `fn 0` info / `fn 1` lire / `fn 2` écrire : non confirmé. |
| `0x060B` | Centurion Headset Tones | `fn 0..5` | Invite vocale / bips système |
| `0x0611` | Centurion Mic Gain | `fn 0` info, `fn 1` lire, `fn 2` écrire `[gain]` | Gain entrée micro matériel |
| `0x0618` | Centurion Battery Saver | `fn 0` lire, `fn 1` écrire `[enabled]` | Mode éco batterie |
| `0x0636` | Centurion Onboard EQ | `fn 0` info (`num_bands`, puis `[freq_be16, min_i8, max_i8]` par bande), `fn 1` lire `[slot]` → `[slot, gains i8…]`, `fn 2` écrire `[slot, gains i8…]` | **incertain** (aucune spec publique ; un rapport long de 16 octets ne contient que 3 descripteurs de bande, la pagination éventuelle est inconnue). OpenGear lit fréquences et bornes sur l'appareil (bornes = intersection des bornes de bande) ; si la table est incomplète ou invalide, repli sur les constantes historiques : 5 bandes `[80, 240, 750, 2200, 6600]` / 10 bandes `[32 … 16K]`, ±12 dB. |

> Les filtres logiciels Windows (**Blue VO!CE 1/2** et **DTS Headphone:X 2.0**) reposent sur des APO COM attachés au pilote audio Windows et sont documentés séparément dans [logitech-windows-apo.md](../a-faire/logitech-windows-apo.md).
