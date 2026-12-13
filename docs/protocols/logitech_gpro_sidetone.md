# Logitech G PRO / PRO X Gaming Headset (`046D:0AAA`) : sidetone brut

> **Provenance** : fait repris à l'origine (commit `c75beee`, novembre 2026) des sources de
> HeadsetControl, sans fiche intermédiaire, ce que la règle salle blanche ([README.md](README.md))
> ne permet pas. Décrit ici avec nos propres mots ; **à re-dériver** d'une capture USB (réglage du
> sidetone dans G HUB) avant d'être considéré comme vérifié. Aucune spec publique ne couvre ce
> casque. **Incertain.**

## Contexte

Ce casque filaire expose une interface HID++ (usage page `0xFF43`, usage `0x0202`) mais OpenGear
n'y trouve pas forcément les features `0x8300` (Sidetone) ni `0x0604` dans la table de features.
Le rapport ci-dessous n'est utilisé qu'en dernier recours, pour ce seul PID, quand ni `0x8300` ni
`0x0604` ne sont annoncées.

## Rapport

Rapport HID++ long (20 octets), écrit sans attendre de réponse :

| Octet | Valeur | Signification |
|---|---|---|
| 0 | `0x11` | ID de rapport long |
| 1 | `0xFF` | index d'appareil (filaire) |
| 2 | `0x05` | index de feature fixe (non résolu par la racine `0x0000`) |
| 3 | `0x1A` | fonction 1, software id `0x0A` |
| 4 | `0..=100` | niveau de sidetone en % (OpenGear borne à 100) |
| 5..19 | `0x00` | remplissage |

L'index `0x05` est supposé être celui de la feature sidetone sur ce modèle ; il n'est pas lu sur
l'appareil, d'où le caractère incertain : sur un firmware où l'index 5 désigne une autre feature,
ce rapport appellerait sa fonction 1. Une capture doit confirmer l'index et l'absence d'effet de
bord avant toute généralisation.
