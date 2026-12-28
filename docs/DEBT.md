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
  `opengear_openrgb::server` dans `ui/backend.rs` et `ui/backend/lighting.rs`).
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
  - Tout le refroidissement Corsair est dans le pilote **expérimental** `corsair_cooling` (opt-in) :
    hubs Bragi (Commander CORE/DUO, iCUE LINK : appareil distinct `corsair_cooling_bragi_…`,
    l'éclairage du hub reste dans `corsair`), Platinum/Pro XT/Elite, Asetek et PSU HXi/RMi. L'encodage
    du mode « courbe firmware » Platinum n'est pas documenté : un ventilateur hors pilotage manuel (et
    toute restauration) passe à 100 % fixe, à remplacer par la vraie courbe une fois validée sur matériel.
  - À confirmer sur matériel (tests `#[ignore]` `hardware_*_round_trip`, voir
    [corsair_cooling.md](protocols/corsair_cooling.md)) : en-têtes réels des tables Bragi, prise en
    charge du tampon 1 par les hubs, liste complète des types de connexion (un type inconnu reçoit le
    plancher pompe 45 %), effet du mode éclairage matériel sur les consignes, relecture du registre
    PAGE des alimentations, écho d'opcode des écritures Asetek. Les PropertyId Bragi
    ([corsair_bragi.md](protocols/corsair_bragi.md)) viennent de l'énumération iCUE 5, sans trace USB.
- **Studio Voix (APO)** — corrigé, reste à valider sur matériel / dans `audiodg.exe` :
  - l'attache n'écrit qu'**un** emplacement (EFX, sinon SFX, sinon MFX ; LFX seul sur un point de
    terminaison « ancien style ») et refuse plutôt que de remplacer un APO constructeur ; le
    détachement restaure valeurs, propriétaire et DACL d'origine. Non vérifié : chargement réel de la
    DLL en SFX/MFX, restauration du propriétaire `TrustedInstaller` (test `#[ignore]`, admin). Un
    micro laissé par une ancienne version d'OpenGear n'a plus ses droits d'origine à restaurer ;
  - la chaîne DSP vit dans la DLL (`tools/opengear-audio-apo/src/dsp.rs`) : latence constante
    déclarée par `GetLatency` (à 48 kHz : 41,5 ms avec DeepFilterNet3, 21,5 ms avec RNNoise ; jusqu'à
    3,5 ms de plus aux autres fréquences ; la même DSP coupé, pour ne jamais faire sauter le son),
    remise à zéro et fondu de 10 ms aux bascules (changer de modèle coupe le son environ 60 ms, et
    Windows ne relit la latence qu'au flux suivant), FTZ/DAZ, limiteur à anticipation (1,5 ms) à -1 dBFS, compresseur à genou doux, de-esser à bandes
    séparées. Non vérifié : prise en compte réelle de la latence par Windows, rendu sonore ;
  - débruitage (`denoise.rs`, `resample.rs`) : de 16 à 192 kHz (multiples de 100 Hz, 2 canaux au
    plus), le bruit ne baisse jamais de plus que « Réduction maximale » ; un modèle est coupé 10 s ou
    plus s'il dépasse plusieurs fois 3 ms par trame : RNNoise remplace DeepFilterNet3, un réducteur
    classique remplace RNNoise. Non vérifié : ce repli dans un `audiodg.exe` réellement chargé ;
  - DeepFilterNet3 (`dfn.rs`, choisi par défaut) est un moteur écrit pour OpenGear, comparé à ONNX
    Runtime sur 24 mélanges (écart de -55 dB ou moins). Environ 0,2 ms par trame de 10 ms et par canal
    (Ryzen 5 7600X), 9 Mo de mémoire. Il garde les voix qui parlent autour, et prend une note tenue
    pour du bruit. Mesuré sur voix de synthèse seulement ;
  - le RNNoise de 2018 prend parfois un souffle constant pour une voix (19 bruits blancs sur 60 à
    -39 dBFS, mesure sur signaux synthétiques) : le bruit passe alors presque en entier ;
  - `voice_apo.bin` est en version 2 (`nr_strength_db` devient une atténuation en dB, `nr_model` est ajouté).
    La version 1 est relue et convertie. Une DLL plus ancienne que l'application ignore les réglages :
    toujours installer les deux ensemble ;
  - la calibration (`voice_analysis.rs`) est testée sur signaux synthétiques seulement : loudness
    BS.1770, spectre moyen de parole de Byrne et al. (1994), verdicts. « Micro trop loin » est déduit
    du niveau et du rapport signal/bruit, pas mesuré. À valider avec de vraies voix et de vrais micros ;
  - l'écoute micro est pilotée par événements avec compensation de dérive ; latence et rendu réels
    à mesurer avec un micro et un casque.
  - RNNoise est une copie corrigée de `nnnoiseless` 0.5.2 (`tools/opengear-audio-apo/vendor/`,
    licence BSD conservée) dont les plans FFT sont construits hors du thread audio : à
    resynchroniser à la main si l'amont évolue (un test compare la sortie à la version amont).
- **RAM ENE** (`ram_stream.rs`) : 12 images/s sur deux barrettes, pour la moitié d'un cœur : le
  processeur attend chaque octet du SMBus. Une image prend 40 ms, dont 27 ms de vérifications avant
  écriture, gardées exprès. L'écriture par bloc n'aiderait pas : seuls 8 octets sur 24 changent par
  image. Pour un effet fluide sans aucun coût, utiliser un effet interne aux barrettes.
- **Cadence de l'éclairage** (`ui/backend/player.rs`) : le clavier Corsair, l'Aura ASUS et la RAM ont
  leur propre fil (`Lighting::open_sink`). Les autres appareils passent encore par la boucle du
  backend (au plus 22 images/s) : leur ouvrir un `FrameSink` demande de mesurer chaque bus sur le
  vrai matériel (`lighting_bench.rs`).
- **Logitech** : corrections faites à partir des spécifications HID++ publiques (molette `0x2121`,
  rétroéclairage `0x1982`, égaliseur `0x8310` en persistance RAM + EEPROM). Restent sans source
  publique et à confirmer par capture : ANC `0x0605` (utilisé seulement s'il figure dans la table de
  fonctions, mode relu après écriture), disposition des bandes de l'égaliseur Centurion `0x0636`
  (repli sur les anciennes bornes ±12 dB si l'info est illisible), rétroéclairage clavier `0x1983`.
  Deux fiches viennent à l'origine de sources tierces (bytecode des macros `0x8100`, retour micro du
  G PRO X) et doivent être re-dérivées : voir la section Provenance de
  [logitech_ghub.md](protocols/logitech_ghub.md). Une souris déjà détournée par l'ancien bug de la
  molette `0x2121` le reste jusqu'à sa remise sous tension.
- **Sauvegardes flash** : rangées par appareil (`<magasin>\<clé appareil>\`), la plus ancienne
  (l'origine) et la plus récente ne sont jamais supprimées ; les anciennes sauvegardes à la racine
  restent listées et restaurables. Logitech identifie l'appareil par VID/PID, index récepteur et
  modèle (pas de numéro de série lu) : deux souris identiques au même index partagent un dossier.
- **Labo sur matériel simulé ([LAB.md](LAB.md))** : les corrections qu'il a provoquées reposent sur
  des hypothèses de firmware à confirmer sur le vrai matériel :
  - Corsair : la consigne `FAN_COMMAND_1` d'une alimentation est retenue avant le passage en mode
    manuel ; les tables Bragi `0x18`/`0x30` ne prennent effet qu'à `0x15` ; décalage du régime du
    3ᵉ ventilateur des Platinum (télémétrie seulement) non vérifié ;
  - RAM ENE : `APPLY_NOW` envoyé deux fois, relecture des registres (bien plus de transferts, plus
    lent via ASUS WMI), V1 limité à 5 LED, séparation des barrettes essayée sur les 8 slots ;
  - Logitech : `setCurrentProfile` prend une adresse de secteur ; un refus `0x02` d'un réglage DPI
    en mode embarqué est maintenant une erreur (plus de bascule en mode hôte) ; une réponse perdue
    au début d'écriture est suivie d'une fin d'écriture avant le retour arrière.
  - Laissés en l'état après relecture (choix conservateurs, à revoir avec le matériel) : un hub
    Bragi qui refuserait `0x15` ferait échouer tout réglage (sûr, mais bloquant) ; `apply_all` RAM
    s'arrête à la première barrette en échec (chaque barrette reste cohérente, pas l'ensemble) ;
    une barrette toujours sautée en mode par LED renvoie une erreur à chaque trame ; l'arrondi DPI
    n'utilise que le dernier pas annoncé par le capteur ; une fin d'écriture envoyée après un délai
    dépassé pourrait clore la session d'un autre outil ; les entrées BIOS (WMI/SuperIO) en attente
    d'une session précédente ne sont retentées qu'au lancement suivant ou par le chien de garde.
  - Non simulés : SuperIO (il faudrait une interface au niveau des ioctl LpcIO), WMI ASUS, autres
    marques. `driver_owns_id("corsair", "corsair_cooling_…")` est vrai : le chien de garde sonde
    aussi le pilote `corsair` pour ces ids, sans effet nuisible.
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
