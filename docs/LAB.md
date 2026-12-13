# Labo OpenGear — tests sur matériel simulé (étage 1)

Le labo fait tourner **le vrai moteur de l'application** (mêmes commandes IPC que l'interface,
même code de pilotes) sur des **appareils simulés** auxquels on peut injecter des pannes. Les
vérifications lisent l'état du matériel simulé, jamais ce que croit le pilote ou le moteur.

```powershell
cargo test -p opengear-app --locked lab::
```

Tout est réservé aux tests : la fonctionnalité `sim` des crates n'est activée que par les
`dev-dependencies` de `opengear-app`, rien n'entre dans le binaire livré.

## Comment c'est construit

| Couche | Où | Rôle |
|---|---|---|
| Socle | `crates/opengear-core/src/sim.rs` | `SimCore` (journal d'événements, plan de pannes, branché/débranché), trait `SimHardware`, redirection du dossier de données (`use_data_root`) |
| Firmwares simulés | `crates/opengear-<marque>/src/sim.rs` | Un modèle d'état par appareil, branché derrière le vrai transport (`HidIo`, `SmbusBus`…) ; un pilote simulé qui porte le même nom et produit les mêmes ids que le vrai |
| Scénarios | `crates/opengear-app/src/lab/` | Démarrage du moteur, commandes utilisateur, arrêt propre, plantage, chien de garde, relance |

## Bancs disponibles

| Banc | Matériel simulé | Scénarios (`crates/opengear-app/src/lab/`) |
|---|---|---|
| Refroidissement Corsair | AIO Asetek et Platinum, alimentation HXi, hub Bragi (ventilateur, pompe, canal inconnu), Commander Pro | `cooling.rs` : réglage sous le plancher puis fermeture, plantage puis chien de garde, appareil débranché pendant le plantage, entrée en attente gardée d'une session à l'autre, chaque panne à chaque opération, restauration ratée à la fermeture, maintiens périodiques |
| RAM RGB (SMBus) | 2 barrettes ENE, une barrette sans RGB (SPD), une puce étrangère | `ram.rs` : couleur statique, chaque panne sur chaque écriture SMBus (jamais d'effet à moitié appliqué, jamais d'accès SPD/puce étrangère/sans verrou), SMBus occupé par un autre outil |
| Souris Logitech (HID++ 2.0) | Souris filaire avec mémoire embarquée (secteurs, CRC, ROM) | `onboard.rs` : flash d'un profil avec sauvegarde, chaque panne à chaque étape de l'écriture (flash d'origine, voulu, ou restaurable depuis la sauvegarde si la souris a disparu) |

Chaque crate marque a aussi ses propres tests de firmware simulé (`cargo test -p opengear-<crate>
--features sim`).

## Ce que le labo a trouvé (et qui est corrigé)

- **Application** : une entrée du marqueur de plantage laissée par une session précédente (appareil
  débranché) était effacée dès que l'utilisateur réglait un autre ventilateur ; en mode audit, la
  fermeture supprimait le vrai marqueur de `%APPDATA%`.
- **Corsair** : alimentation brièvement sous son plancher (mode manuel envoyé avant la consigne) ;
  hub Bragi qui déclarait réussis un réglage et une restauration dont l'application avait échoué ;
  Commander Pro qui oubliait un canal resté en manuel après une réponse perdue.
- **RAM ENE** : effet à moitié écrit affiché à l'application suivante, trame par LED déclarée
  appliquée alors qu'une barrette avait été sautée, nombre de LED illisible qui faisait écrire dans
  les registres de contrôle (V1), barrettes hors du slot 0 jamais séparées, écritures jamais
  relues, commande APPLY corrompue non rattrapée.
- **Logitech** : secteur vide « restauré » avec un CRC, lecture corrompue avant écriture qui
  désactivait le retour arrière, DPI hors grille qui basculait la souris en mode hôte, restauration
  de sauvegarde sans sauvegarde préalable, étages DPI inutilisés réécrits, activation par numéro de
  slot au lieu d'adresse, session d'écriture restée ouverte après une réponse perdue (retour arrière
  refusé « Busy »).

## Pannes injectables

`FaultRule::new("<préfixe d'opération>", Fault::…)`, avec `.after(n)` / `.times(n)` / `.forever()` :

- `NoReply` : l'appareil applique la requête mais ne répond pas ;
- `IoError` : la requête n'arrive pas, l'hôte reçoit une erreur ;
- `Corrupt` : réponse incohérente (mauvais opcode, CRC, données) ;
- `Disconnect` : l'appareil disparaît jusqu'à `set_connected(true)`.

## Invariants vérifiés après chaque action

- aucun ventilateur ni pompe n'a tourné sous son plancher documenté (pompe 45 %, ventilateur PWM
  30 %, ventilateur d'alimentation 40 %, canal inconnu traité comme une pompe) ;
- tout matériel qui n'est pas sous contrôle du firmware est listé dans le marqueur de plantage ;
- après un arrêt propre, ou un plantage suivi du chien de garde, tout est rendu au firmware.

## Limites (à dire, pas à cacher)

- Un firmware simulé encode **notre** compréhension du protocole. Les modèles sont écrits depuis
  `docs/protocols/`, pas depuis la logique de sécurité des pilotes, et choisissent le comportement
  le plus hostile quand la documentation se tait (marqué `assumption:` dans le code) ; cela réduit
  le biais sans le supprimer. Seules des captures du vrai matériel (étage 4) le suppriment.
- Le chien de garde est exécuté dans le même processus (mêmes fonctions que
  `opengear --fan-watchdog`), pas comme un vrai processus séparé.
- Pas de temps réel : les maintiens périodiques sont déclenchés par `Lab::tick`.
