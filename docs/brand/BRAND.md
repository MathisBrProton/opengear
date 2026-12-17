# Identité visuelle d'OpenGear : le logo « Spectre »

Un anneau de lumière **ouvert** dont la couleur parcourt toute la palette de l'interface, avec un
moyeu au centre. L'anneau rappelle la couronne RVB d'un ventilateur ou d'une pompe ; la couleur qui
le parcourt dit « tous les appareils, toutes les lumières » ; l'ouverture dit « libre ».

<p>
  <img src="logo.svg" width="96" alt="Logo OpenGear">
  <img src="app-icon.svg" width="96" alt="Icône d'application OpenGear">
  <img src="loader.svg" width="96" alt="Animation de chargement OpenGear">
</p>

## Fichiers

| Fichier | Usage |
|---|---|
| `logo.svg` | Logo couleur sur fond sombre (moyeu clair). Version principale. |
| `logo-light.svg` | Logo couleur sur fond clair (moyeu sombre). |
| `logo-mono-white.svg`, `logo-mono-black.svg` | Une seule couleur : gravure, tampon, documents imprimés en noir. |
| `app-icon.svg` | Icône d'application : tuile sombre arrondie, symbole à 70 %. |
| `loader.svg` | Animation de chargement autonome (SVG animé, respecte la réduction des animations). |

Dans le code :

- barre latérale : SVG en ligne dans `crates/opengear-app/ui/index.html` (`.brand-mark`) ;
- écran de démarrage : animation `.og-loader` dans `index.html`, règles dans `ui/app.css` ;
- petits indicateurs (`.spinner`, `.spinner.sm`) : anneau spectral en CSS dans `ui/app.css` ;
- icône de la fenêtre, de la zone de notification et `opengear.ico` (16, 24, 32, 48, 64 et
  256 px) : calculées dans `crates/opengear-app/src/tray_icon.rs` (`render_opengear_rgba`).

## Construction

Grille de 64 unités, centre en (32, 32) :

- anneau : rayon 20, épaisseur 10, extrémités arrondies ;
- arc : part de 80° (sens horaire depuis 3 h) et couvre 300° ; l'ouverture est en bas à droite,
  entre 20° et 80° ;
- moyeu : disque de rayon 6 ;
- marge de protection : 7 unités autour de l'anneau (le symbole occupe 50 × 50 sur 64).

Dans l'icône d'application et l'icône Windows, le symbole est réduit à 70 % sur une tuile de coins
15 (dégradé vertical `#1C2436` → `#0B0E15`, liseré blanc à 8 %). En dessous de 24 px, l'icône
calculée agrandit le symbole à 84 % pour que l'anneau garde environ 2 px d'épaisseur.

Le tracé SVG découpe l'anneau en 12 segments à raccords droits, chacun avec son propre dégradé :
un seul dégradé linéaire par grand arc laisse des pastilles visibles aux raccords.

## Couleurs

Du début de l'arc (en bas) à sa fin (à droite), interpolation linéaire entre :

| Émeraude | Cyan | Bleu | Violet | Ambre |
|---|---|---|---|---|
| `#2EE59D` | `#00D4FF` | `#3B82F6` | `#AD80FF` | `#FFA53D` |

Moyeu : `#EEF2FA` sur fond sombre (`--text` dans l'interface), `#0D1018` sur fond clair. Ce sont
les couleurs déjà utilisées par l'interface : aucune couleur n'est propre au logo.

## Tailles minimales

- symbole seul : 16 px ;
- icône d'application (tuile) : 16 px ;
- logo avec le nom : symbole d'au moins 24 px, nom « OpenGear » en Segoe UI Variable gras,
  approche −0,02 em, espacé du symbole d'un tiers de sa largeur.

## À ne pas faire

- **Ajouter une barre horizontale** dans l'ouverture : un anneau multicolore ouvert avec une barre
  devient le « G » de Google.
- Tourner le symbole : l'ouverture reste toujours en bas à droite.
- Changer l'ordre des couleurs, en retirer une ou en ajouter une.
- Remplir le centre, retirer le moyeu, ajouter un contour, une ombre ou un reflet.
- Mettre le logo couleur sur un fond chargé : utiliser la tuile ou la version monochrome.
- Reprendre un élément d'une marque de matériel (Razer, Logitech, Corsair, ASUS…).

## Animation de chargement

L'anneau devient une boucle complète de couleurs, d'émeraude à émeraude, révélée par un arc qui
s'allonge puis se resserre :

- l'arc visible passe de 6 % à 70 % du tour puis revient, en 1,4 s (`ease-in-out`) ;
- l'ensemble tourne d'un tour en 1,8 s ; les couleurs dérivent en sens inverse en 4 s, comme une
  vague RVB ;
- le moyeu respire au même rythme que l'arc (échelle 1 → 0,78).

Quand Windows demande moins d'animations (`prefers-reduced-motion`), tout s'arrête et l'animation
montre le logo fixe : arc de 300° ouvert en bas à droite.

Les petits indicateurs (`.spinner`) sont une version CSS simplifiée : le même anneau spectral avec
son ouverture, qui tourne sur lui-même.
