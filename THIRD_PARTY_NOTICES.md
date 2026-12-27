# Composants tiers

OpenGear est distribué sous licence **MIT OR Apache-2.0** (voir `LICENSE-MIT` et
`LICENSE-APACHE`). Les composants suivants, inclus dans le dépôt ou distribués avec
l'exécutable, restent soumis à **leur propre licence**.

## PawnIO.Modules — LGPL-2.1

- Fichiers : `crates/opengear-platform/pawnio_modules/*.bin`
  (`SmbusPIIX4`, `SmbusI801`, `AMDFamily17`, `IntelMSR`, `LpcIO`)
- Projet : PawnIO.Modules (namazso) — modules de bytecode signés exécutés par le pilote PawnIO
- Version : v0.2.12
- Licence : GNU Lesser General Public License v2.1 — texte complet dans
  `crates/opengear-platform/pawnio_modules/COPYING`
- Le code source correspondant est publié par le projet amont (dépôt PawnIO.Modules de namazso).
- Ces modules ne sont **pas** incorporés statiquement dans `OpenGear.exe` : ils sont copiés
  comme fichiers séparés et remplaçables dans le dossier `pawnio_modules/` à côté de
  l'exécutable (conformément à la LGPL-2.1 §6).

## Pilote PawnIO

Le pilote noyau signé PawnIO n'est **pas** inclus : il est installé séparément par
l'utilisateur (ou via le bouton « Installer PawnIO » du diagnostic après vérification SHA-256 et
signature Authenticode) depuis sa source officielle.

## Microsoft WebView2 — WebView2Loader.dll

Copié à côté de l'exécutable par `crates/opengear-app/build.rs` depuis la crate
`webview2-com-sys`. Redistribué selon les conditions du SDK Microsoft Edge WebView2.

## DeepFilterNet3 (poids du réseau) — MIT ou Apache-2.0

- Fichier : `tools/opengear-audio-apo/models/dfn3.bin`, incorporé dans `opengear_audio_apo.dll`
- Projet : DeepFilterNet (Hendrik Schröter), <https://github.com/Rikorose/DeepFilterNet>
- Origine : `models/DeepFilterNet3_onnx.tar.gz` (SHA-256 vérifié), converti en flottants 16 bits par
  `tools/opengear-audio-apo/models/convert_dfn3.py`. Le code qui l'exécute est écrit pour OpenGear.

## nnnoiseless / RNNoise — BSD-3-Clause

- Fichiers : `tools/opengear-audio-apo/vendor/nnnoiseless/`, incorporé dans `opengear_audio_apo.dll`
- Projet : nnnoiseless 0.5.2 (Joe Neeman), d'après RNNoise (Xiph.Org, Jean-Marc Valin) — texte complet
  dans `tools/opengear-audio-apo/vendor/nnnoiseless/COPYING`

## Visuels matériels (`crates/opengear-app/assets/*.webp`)

Rendus 3D studio originaux et sans marque produits pour OpenGear, distribués sous la même
licence (`MIT OR Apache-2.0`). RAM, carte graphique, ventilateur, ruban LED, écran, portable, tapis
et boîtier générique sont produits par `tools/device-renders/`. Si G HUB ou iCUE 5 sont déjà installés localement sur la
machine de l'utilisateur, OpenGear peut lire leurs visuels locaux à la volée sans jamais les
redistribuer.

## Dépendances Rust

Les crates listées dans `Cargo.lock` sont sous leurs licences respectives (majoritairement
MIT et/ou Apache-2.0).
