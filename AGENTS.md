# Règles pour les agents (et les humains) qui modifient OpenGear

Ces règles sont **obligatoires**. Les règles d'architecture sont vérifiées automatiquement par
`crates/opengear-app/tests/architecture.rs` : un `cargo test` rouge sur ce fichier signifie que la
modification est mal placée, pas que le test est à assouplir.

## 1. Architecture des crates

```
opengear-core        types partagés, sans marque : modèle d'appareil (`driver`), capacités
                     `Lighting` (`lighting`) et `Cooling` (`fans`), couleurs/effets, profils TOML,
                     courbes de ventilation carte mère (`cooling`), géométrie clavier
opengear-platform    services Windows sans marque : client WMI COM, pilote PawnIO, mutex
                     inter-applications, élévation UAC, plans d'alimentation, télémétrie,
                     batterie portable, écran intégré (appareil `laptop_display`), disposition
                     clavier OS
opengear-mainboard   puces de carte mère sans marque : SMBus (trait `SmbusBus`), contrôleurs RGB
                     de RAM ENE, SuperIO Nuvoton/ITE, température CPU, capteurs
opengear-input       hook clavier/souris : remap, macros, SOCD, anti-rebond
opengear-<marque>    UN crate par fabricant ou protocole : corsair, logitech, asus, hp, openrgb…
opengear-app         orchestration : CLI, backend de l'UI, tray, installeur. Aucun protocole.
                     `src/drivers.rs` est le SEUL endroit où les pilotes sont branchés.
```

Dépendances autorisées (vérifiées par le test) :

| Crate | Peut dépendre de |
|---|---|
| `opengear-core` | rien d'interne |
| `opengear-platform` | `opengear-core` |
| `opengear-mainboard` | `opengear-core`, `opengear-platform` |
| `opengear-input`, `opengear-<marque>` | `opengear-core`, `opengear-platform`, `opengear-mainboard` |
| `opengear-app` | tout |

Interdits absolus :

- **Un crate marque ne dépend jamais d'un autre crate marque.** Du code HP n'a rien à faire dans
  `opengear-asus` (c'est exactement l'erreur corrigée en novembre 2026).
- **Rien de propre à une marque dans `core`, `platform` ou `mainboard`** : classes WMI (`hpqBIntM`,
  `ASUSManagement`), noms de protocole (Bragi, HID++), valeurs « fil » d'un protocole. Si une brique
  générique manque (ex. appel WMI avec objet imbriqué), on l'ajoute **générique** dans `platform`
  et le wrapper spécifique reste dans le crate marque.
- **`opengear-app` ne parle jamais au matériel** : pas de HID, WMI, `DeviceIoControl`. Il appelle les
  crates pilotes.

### Où mettre du code ?

1. Ça dépend d'une marque / d'un modèle précis ? → `opengear-<marque>` (le créer s'il n'existe pas,
   l'ajouter au workspace **et** à `VENDOR_MARKERS` dans `tests/architecture.rs`).
2. C'est un service Windows utile à plusieurs marques ? → `opengear-platform`.
   Une puce standard de carte mère (bus, contrôleur générique) ? → `opengear-mainboard`.
3. C'est un type de données ou un calcul pur partagé ? → `opengear-core`.
4. C'est de l'assemblage pour l'UI ou la CLI ? → `opengear-app`.

### Ajouter un appareil ou une marque

Protocoles d'autres projets : jamais leur code (travail en salle blanche depuis `docs/protocols/`,
tables générées par `tools/protocol-lab/`). Pour la procédure complète (crate marque,
`VENDOR_MARKERS`, `Device::settings()`, `drivers.rs`, flag `experimental()`, `RamRgbBackend`,
`SmbusBus`), charger le skill projet `add-device-driver` (`.agents/skills/add-device-driver/SKILL.md`).

Règle clé : **aucune commande IPC ni aucun écran UI par marque** — tout passe par `device_set` et
les traits de `opengear-core` (`Device`, `Lighting`, `Cooling`, `CurveCooling`, `PointerDevice`,
`Equalizer`, `OnboardMemory`). Ne jamais réintroduire de chemin spécifique marque.

## 2. Matériel « dynamique », jamais câblé sur un appareil

- L'UI ne code **aucune** disposition, liste de touches ou image propre à un appareil. Elle affiche ce
  que le backend décrit (`S.keyboard`, listes d'appareils, capacités).
- Clavier : une touche est identifiée par sa **position physique** (`code` W3C : `KeyQ`, `Digit1`,
  `IntlBackslash`…). Son libellé et son identifiant d'assignation viennent de la **disposition
  Windows active** (`opengear_platform::KeyResolver`), jamais d'une table AZERTY/QWERTY.
  - géométrie générique : `opengear_core::keyboard::physical_layout(format, norme)` ;
  - carte exacte d'un appareil (LED par touche) : fournie par son crate (ex.
    `opengear_corsair::keys_for_layout`), avec un `code` physique par touche ;
  - assemblage : `opengear-app/src/ui/keyboard_view.rs`.
- Les noms de `opengear_input::keys::KEY_TABLE` sont des identifiants **persistés dans les profils** :
  ne jamais les renommer ; l'UI ne les affiche pas (elle affiche le libellé Windows).
- Un nouvel appareil ne doit demander **aucune** modification de l'UI pour apparaître correctement.

## 3. Sécurité matérielle (ne jamais affaiblir)

- Écriture en flash (souris, clavier) : sauvegarde avant, vérification octet par octet, retour
  arrière automatique, confirmation explicite dans l'UI.
- Ventilateurs/pompe : planchers (pompe ≥ 45 %, CPU ≥ 20 %, PWM direct ≥ 30 %), repli sur température
  haute si capteur absent, retour BIOS à la fermeture **et** via le processus de surveillance.
- SMBus : pas d'écriture sans empreinte vérifiée, adresses SPD jamais sondées, verrou partagé.
- Toute nouvelle écriture matérielle : lecture préalable, garde-fous équivalents, test unitaire de la
  logique de sécurité, et chemin en lecture seule (`probe`) pour le diagnostic.

## 4. Vérification (itération ciblée puis CI complète)

Pendant l'itération, cibler le crate modifié pour éviter de recompiler les 14 crates :

```powershell
cargo test -p opengear-<crate> --locked
cargo clippy -p opengear-<crate> --all-targets --locked -- -D warnings
cargo test -p opengear-app --test architecture --locked
```

Avant de rendre la main (commandes exactes de la CI) :

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Si `cargo fmt` ou `cargo clippy` est introuvable :
`rustup component add --toolchain 1.99.1-x86_64-pc-windows-gnu rustfmt clippy`.

- Pas de `#[allow(...)]` pour faire taire clippy sans raison écrite à côté.
- Pour toute écriture matérielle (flash, SMBus, SuperIO, ventilos/pompe), passer par le skill projet
  `hardware-safety-review`.
- Ce qui ne peut être vérifié qu'avec le vrai matériel doit être **dit** (test `#[ignore]` + mention
  dans le compte rendu), jamais présenté comme vérifié.
- Interface en français ; code, identifiants et commentaires techniques en anglais.

## 5. Dette connue et état des pilotes

Voir [docs/DEBT.md](docs/DEBT.md) avant de toucher aux profils hérités, aux pilotes expérimentaux
(Razer, SteelSeries, HyperX, OpenRGB), à SuperIO ou aux cartes LEDs manquantes.
