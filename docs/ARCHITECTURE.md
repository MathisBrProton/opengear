# Architecture & Cartographie du Workspace OpenGear

Ce document résume l'architecture des 15 packages et des traits partagés pour permettre une orientation instantanée sans scanner l'ensemble des fichiers.

## 1. Découpage en couches (15 crates)

```
Niveau 0 (Pur / Abstraction) :
  opengear-core (306 nœuds)
    ├── Modèle de pilote : Driver, Device (opengear_core::driver)
    ├── Capacités : Lighting, Cooling, CurveCooling, PointerDevice, Equalizer, OnboardMemory
    ├── Éclairage : modes, effets, profils TOML, géométrie physique clavier

Niveau 1 (Services système & bus matériels) :
  opengear-platform (306 nœuds)
    ├── Services Windows : WMI COM, pilote PawnIO, mutex inter-processus, élévation UAC
    └── Gestion écran PC portable (LaptopDisplayDevice), disposition clavier OS
  opengear-mainboard (243 nœuds)
    ├── Bus carte mère : SMBus (trait SmbusBus)
    ├── Contrôleurs : RAM RGB ENE (trait RamRgbBackend), SuperIO Nuvoton/ITE (PWM direct)
    └── Capteurs température CPU / système

Niveau 2 (Pilotes constructeurs & Hooks) :
  opengear-input (144 nœuds)       Hook bas-niveau Windows : remap, macros, SOCD, anti-rebond
  opengear-corsair (221 nœuds)     Souris, claviers, AIOs Corsair (Bragi / HID)
  opengear-logitech (292 nœuds)    Périphériques Logitech (HID++)
  opengear-asus (102 nœuds)        Cartes mères & accessoires ASUS Aura
  opengear-hp (112 nœuds)          PC portable HP OMEN (thermique, ventilateurs WMI, clavier 4 zones)
  opengear-razer (135 nœuds)       Protocole 90 octets (expérimental, opt-in)
  opengear-steelseries (60 nœuds)  Casques, souris, claviers (expérimental, opt-in)
  opengear-hyperx (180 nœuds)      Casques et micros HyperX (expérimental, opt-in)
  opengear-nzxt (42 nœuds)         Kraken AIO / contrôleurs RGB (expérimental, opt-in)
  opengear-openrgb (68 nœuds)      Pont client / serveur OpenRGB

Niveau 3 (Application / UI) :
  opengear-app (838 nœuds)
    ├── Point d'entrée : CLI, backend IPC, WebView2, zone de notification
    ├── src/drivers.rs : SEUL endroit où tous les pilotes sont branchés dans device_drivers()
    ├── src/ui/commands/ : commandes de l'interface, un fichier par domaine
    ├── src/ui/backend/ : moteur (ventilation, éclairage en direct, branchements, batterie, profil)
    ├── src/ui/backend/player.rs : un fil d'éclairage par appareil, à la cadence de son bus
    ├── src/{tray_icon,app_icon,autostart,single_instance,install}.rs : intégration à Windows
    └── ui/js/ : interface WebView2, sans étape de build
        ├── main.js (événements), router.js (écran affiché), state.js (état reçu du moteur)
        ├── views/ : le HTML de chaque écran ; actions/ : ce que font ses boutons et ses champs
        └── tests/ui_contract.rs (côté Rust) échoue si une commande ou une action n'a pas de code
```

## 2. Dépendances autorisées (stricte conformité vérifiée par architecture.rs)
- `opengear-core` ne dépend d'aucun crate interne.
- Aucun crate marque ne dépend d'un autre crate marque.
- `opengear-app` ne parle jamais directement au matériel (il consomme les traits de `core` via `drivers.rs`).

## 3. Requêtes rapides sur le graphe (sans MCP)
Pour localiser un symbole ou un appelant sans faire de `grep` lourd :
```powershell
# Chercher un trait, struct ou fonction
codebase-memory-mcp cli search_graph --project C-Users-brevet-Documents-GitHub-opengear --name-pattern ".*<Symbole>.*"

# Tracer le chemin entre deux abstractions
codebase-memory-mcp cli trace_path --project C-Users-brevet-Documents-GitHub-opengear --from "<SymboleA>" --to "<SymboleB>"

# Voir l'impact de tes modifications en cours
codebase-memory-mcp cli detect_changes --project C-Users-brevet-Documents-GitHub-opengear
```
