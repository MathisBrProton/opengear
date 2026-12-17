@AGENTS.md

# Instructions spécifiques Claude Code

## 1. Économie de tokens & Vitesse (RTK)
Toujours préfixer les commandes verbeuses (`cargo`, `git`, `gh`) par `rtk` pour filtrer automatiquement 70 % à 85 % des logs inutiles :
- Tests unitaires / ciblés : `rtk cargo test -p opengear-<crate> --locked`
- Linter : `rtk cargo clippy -p opengear-<crate> --all-targets --locked -- -D warnings`
- Diff et status : `rtk git status`, `rtk git diff`

Ne lancer `rtk cargo test --workspace --locked` et `rtk cargo clippy --workspace ...` qu'en étape finale de validation.

## 2. Navigation intelligente dans la codebase (sans MCP)
Le graphe de connaissances d'OpenGear (6 000+ nœuds, 25 000+ arêtes) est disponible en CLI local. Au lieu d'ouvrir et lire des dizaines de fichiers au hasard :
- Cartographie d'ensemble : consulter [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
- Recherche d'un symbole / méthode :
  `codebase-memory-mcp cli search_graph --project C-Users-brevet-Documents-GitHub-opengear --name-pattern ".*<symbole>.*"`
- Suivi de chemin ou d'impact :
  `codebase-memory-mcp cli trace_path --project C-Users-brevet-Documents-GitHub-opengear --from "<Depart>" --to "<Cible>"`
- Fichiers impactés par les modifications locales :
  `codebase-memory-mcp cli detect_changes --project C-Users-brevet-Documents-GitHub-opengear`

## 3. Méthodologie et Skills actifs
- **Ponytail** (actif par défaut) : chercher la solution la plus simple, réutiliser le code existant et la stdlib avant d'ajouter une dépendance. Ne jamais rogner sur la sécurité ou la validation matérielle.
- **Superpowers** : diagnostic de la cause racine d'abord (`systematic-debugging`), preuves par les tests avant de déclarer terminé (`verification-before-completion`).
- **Skills projet** (invocables ou consultables) :
  - `add-device-driver` (`.claude/skills/add-device-driver/SKILL.md`) : ajout propre d'un pilote ou d'une marque.
  - `hardware-safety-review` (`.claude/skills/hardware-safety-review/SKILL.md`) : vérification des sécurités avant de toucher flash, SMBus, SuperIO ou ventilateurs/pompe.
- **Réponses concises** : si l'utilisateur demande `/caveman` ou un mode court, supprimer tout blabla conversationnel et garder le code/commandes exacts.
