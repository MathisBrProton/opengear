# Logitech HID++ 2.0 `0x8100` : macros embarquées (bytecode)

> **Provenance** : ces faits ont été repris à l'origine (commit `c75beee`, novembre 2026) des
> sources de libratbag (en-tête HID++ 2.0) et de Solaar, sans fiche intermédiaire, ce que la règle
> salle blanche ([README.md](README.md)) ne permet pas. Ils sont décrits ici avec nos propres mots
> et **doivent être re-dérivés** d'une capture USB (macro créée par G HUB puis relue en flash) ou
> d'une spec publique Logitech : aucune spec publique de `0x8100` n'a été trouvée dans le dossier
> HID++ 2.0 publié par Logitech. Tout ce qui suit est **incertain** tant que ce n'est pas fait.

## Référence d'un bouton vers une macro

Une affectation de bouton d'un profil embarqué fait 4 octets. Une macro y est référencée par
`[0x00, secteur, offset_hi, offset_lo]` : `secteur` = numéro de secteur flash (`0x01..=0x7F`)
contenant la macro, `offset` = position (big-endian) du début de la macro dans ce secteur.
OpenGear écrit toujours une macro par secteur, à l'offset `0`.

Les valeurs `0x01` et `0x02` au premier octet (même disposition) désignent des variantes
« répéter » / « bascule » de la macro ; OpenGear ne les écrit pas mais considère leur secteur comme
occupé.

## Bytecode

Suite d'instructions de longueur variable, terminée par `0xFF`. Le reste du secteur est laissé à
`0xFF` (flash effacée) et les 2 derniers octets du secteur portent le CRC du secteur
(CRC-16 CCITT, voir [logitech.md](logitech.md)), d'où une macro limitée à `taille_secteur - 2`
octets fin comprise.

| Opcode | Longueur | Paramètres | Effet |
|---|---|---|---|
| `0x20` | 2 | `usage` (1 octet) | Appui d'une touche clavier (usage HID page clavier) |
| `0x21` | 2 | `usage` | Relâchement de la touche |
| `0x22` | 3 | masque 16 bits big-endian | Appui de boutons souris : bouton `n` (1 = gauche) → bit `n-1` |
| `0x23` | 3 | masque 16 bits big-endian | Relâchement des boutons du masque |
| `0x40` | 3 | délai 16 bits big-endian, en ms | Attente ; OpenGear borne à `1..=30000` ms |
| `0xFF` | 1 | — | Fin de macro |

Exemple : « A appuyé, 50 ms, A relâché » = `20 04 40 00 32 21 04 FF`.

D'autres opcodes existent probablement (modificateurs, consumer control, boucles) ; ils ne sont
pas décrits faute de source vérifiable et OpenGear ne les émet pas.

## Sécurité (rappel)

Écriture en flash : uniquement dans un secteur vierge ou déjà occupé par une macro OpenGear,
sauvegarde préalable, vérification octet par octet, retour arrière automatique
(`crates/opengear-logitech/src/onboard.rs`, AGENTS.md §3).
