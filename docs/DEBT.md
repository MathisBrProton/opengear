# Dette connue et état des pilotes (à résorber, ne pas aggraver)

Ce document recense l'état actuel des unifications, champs hérités et limites connues des pilotes.
Pour les règles d'architecture et de sécurité obligatoires, voir [AGENTS.md](../AGENTS.md).

## Unifications en place (ne pas réintroduire d'anciens chemins)

- **Éclairage (`Lighting`)** : tous les pilotes d'éclairage (Corsair, Logitech, ASUS Aura, RAM ENE,
  clavier HP OMEN 4 zones) passent par `device_drivers()` et le trait commun `Lighting`
  (`crates/opengear-core/src/lighting.rs`).
- **HP OMEN & écran intégré** : le PC portable HP OMEN (mode thermique → `PERFORMANCE_PROFILE`,
  puissance GPU, Max Fan, rétroéclairage → `BACKLIGHT`, ventilateurs via `Cooling` dans
  `crates/opengear-core/src/fans.rs`) et l'écran intégré (`LaptopDisplayDevice` :
  `DISPLAY_BRIGHTNESS`, `DISPLAY_REFRESH_RATE`) passent par le modèle commun : commande IPC
  générique `device_fan_set`, ventilateurs rendus au firmware à la fermeture et par le processus de
  surveillance (`cooling_devices` du marqueur `fan_override.json`). Les préréglages et l'économie
  sur batterie n'utilisent que les ids partagés.
- **Traits transverses `opengear-core`** : `Device`, `Lighting`, `Cooling`, `CurveCooling`,
  `PointerDevice`, `Equalizer`, `OnboardMemory` — zéro `as_any`/downcast dans le workspace et zéro
  import marque dans `opengear-app` hors `src/drivers.rs` (sauf pont serveur TCP
  `opengear_openrgb::server` dans `ui/backend.rs`).
- **Ventilateurs carte mère** : les courbes WMI (`CurveCooling`), le contrôle direct SuperIO
  (`Cooling`), et leur surface IPC/UI (`S.device_list[].curves` / `cooling`, `device_curve_*`,
  `device_pump_preset`, `device_fan_set`, `device_fan_refresh`) sont entièrement unifiés sur les
  traits de `opengear-core`. Seul le marqueur `fan_override.json` du watchdog conserve un snapshot
  de restauration SuperIO (`superio_restore`) car la table de registres initiaux en mémoire vit par
  processus.

## Champs hérités et restes à compléter

- **`opengear-core::profile`** conserve quelques champs hérités (`sync_asus_aura`,
  `asus_argb_led_counts`, `silent_loop3_*`, `omen_sync_rgb`) uniquement pour la rétro-compatibilité
  au chargement des anciens fichiers ; la configuration active vit dans `device_lighting` et
  `device_placements`.
- **RAM RGB Corsair natif SMBus (`opengear-corsair`, à implémenter par un contributeur)** :
  support natif SMBus des barrettes Corsair Vengeance Pro / Dominator Platinum (`Kopis` DDR4,
  adresses 7-bit `0x58..=0x5F`) et Vengeance / Dominator Titanium (`Falcata` DDR5) via un
  `RamRgbBackend` enregistré dans `opengear-app/src/drivers.rs`. Prérequis obligatoires :
  1. ajouter l'écriture par bloc SMBus (`I2C_SMBUS_BLOCK_DATA`) dans `opengear-mainboard::smbus::SmbusBus` ;
  2. vérifier les registres et l'empreinte en lecture seule (`probe`) sans jamais toucher aux plages
     SPD/PMIC (`0x18..=0x1F`, `0x30..=0x37`, `0x48..=0x4F`, `0x50..=0x57`) et en conservant le
     verrou inter-applications `lock_smbus()` ;
  3. couvrir la logique par tests unitaires sur bus SMBus simulé et valider sur matériel physique.
  En attendant, la RAM Corsair fonctionne déjà via `AsusWmiRamBackend` et `OpenRgbRamBackend`.
- **Corsair (hors RAM SMBus)** : les nouveaux pilotes (Bragi cooling/iCUE LINK, Platinum/Pro XT/Elite,
  Asetek Pro, HXi/RMi PSU, casques Legacy VOID/HS70) sont validés par tests unitaires simulés mais
  restent à tester sur matériel physique ; restent également hors périmètre les écrans LCD (Elite LCD /
  iCUE LINK LCD / Nexus), les très anciens claviers/souris NXP-2000 pré-Bragi et l'écriture de macros
  dans la flash HWP.
  - Platinum/Pro XT/Elite, Asetek et PSU HXi/RMi sont isolés dans le pilote **expérimental**
    `corsair_cooling` (opt-in). L'encodage du mode « courbe firmware » Platinum n'est pas documenté :
    un ventilateur hors pilotage manuel (et toute restauration) passe à 100 % fixe, à remplacer par la
    vraie courbe une fois validée sur matériel.
  - Le pilotage ventilateurs des hubs Bragi (Commander CORE/DUO, iCUE LINK) reste dans le pilote
    `corsair` non expérimental, car le même appareil porte l'éclairage déjà supporté. À isoler
    (option d'activation au niveau de la capacité `Cooling`) tant qu'il n'est pas validé sur matériel.
- **Studio Voix (APO)** : le détachement restaure les valeurs `FxProperties` écrasées (CLSID,
  modes, `DisableSysFx`, association), mais pas le propriétaire `TrustedInstaller` ni la DACL
  d'origine de la clé (prise de possession par les Administrateurs, comme Equalizer APO).
  L'attache remplace l'EFX du constructeur (beamforming des micros-réseau de portables) et écrit
  l'APO en EFX **et** LFX : risque de double instanciation à vérifier sur matériel. Restent aussi :
  latence RNNoise non déclarée par `GetLatency`, remise à zéro de l'état DSP aux bascules, FTZ/DAZ.
- **RAM ENE** : mode direct par LED RAM ENE (seul le registre uniforme `REG_DIRECT = 0` est utilisé
  sans fiche ENE détaillée) reste à compléter.
- **Pilote Razer (`opengear-razer`, expérimental, non testé sur matériel)** : protocole générique
  90 octets uniquement (177 appareils). Non pris en charge : casques Kraken, contrôleur ARGB, AIO
  Hanbo, modèles « custom », appareils relayés par un récepteur sans fil, maintien d'éclairage des
  Blade 14 (0270, 028C). Aucune écriture en mémoire de l'appareil.
- **Pilotes SteelSeries (`opengear-steelseries`), HyperX (`opengear-hyperx`) et pont complet
  OpenRGB (`opengear-openrgb::OpenRgbDriver`)** : **expérimentaux** (opt-in), écrits en salle
  blanche à partir des fiches de `docs/protocols/`, non encore testés sur matériel réel.
- **Contrôle direct SuperIO (`opengear-mainboard::superio`)** : supporte Nuvoton `NCT679xD` et ITE
  `IT86xx`/`IT87xx` (lecture + PWM manuel vérifié avec retour au BIOS ; ITE non testé sur matériel
  réel).
- **Claviers JIS / ABNT** : utilisent la géométrie ISO dans `physical_layout`.
