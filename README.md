# Lueur

Contrôle RGB de tout le PC, natif, en un seul exécutable Rust. Pas de navigateur embarqué, pas de
compte, pas de télémétrie. Seul téléchargement possible : le pilote PawnIO, si tu actives la RAM.

## Utilisation

Lance `target\release\lueur.exe`. Au premier démarrage, si SignalRGB est installé, Lueur reprend tes
plugins, tes effets, ta disposition et l'effet actif (SignalRGB n'est pas modifié).

Le moteur vit dans la zone de notification. Fermer la fenêtre libère toute sa mémoire, les LED
continuent. « Quitter » dans le menu de l'icône arrête tout.

**Un seul logiciel RGB à la fois.** Tant que `SignalRgb.exe` tourne, Lueur se met en pause tout seul.

```
lueur --tray          moteur seul
lueur quitter         arrêt propre
lueur appareils [-v]  matériel détecté, sans rien envoyer
lueur son 10          affiche ce que Lueur entend sur chaque sortie audio
lueur essai 10        pilote 10 s puis affiche un bilan
lueur effets 120 planche.png   teste tous les effets, image récapitulative
lueur cmd {"cmd":"SetEffect","id":"builtin/Feu"}
```

## Fichiers (`%APPDATA%\Lueur`)

| Chemin | Rôle |
|---|---|
| `config.json` | tous les réglages |
| `effects\*.html` | effets : ajoute les tiens, même format que SignalRGB |
| `plugins\signalrgb`, `plugins\addons` | copie locale des plugins SignalRGB |
| `plugins\lueur` | pilotes écrits pour Lueur, réécrits au démarrage |
| `plugins\perso` | tes plugins, prioritaires sur les autres |
| `effets-retires` | effets retirés de la liste (remets-les dans `effects\signalrgb` pour les retrouver) |
| `sauvegardes` | anciennes configurations |
| `lueur.log` | journal |

Les plugins et effets copiés appartiennent à leurs auteurs : ils servent sur ton PC, ne les publie pas
avec Lueur. Ils ne sont pas dans ce dépôt.

## Pris en charge

- Appareils USB HID couverts par un plugin SignalRGB : claviers, souris, contrôleurs ARGB, cartes mères.
- Corsair Sabre RGB, par un pilote propre à Lueur (`assets/plugins`).
- RAM Corsair RGB sur carte mère Intel, à activer dans Appareils. Vérifié sur des Vengeance RGB DDR5.
- WLED (rubans Wi-Fi), éteint par défaut, à activer dans Réglages.
- Effets canvas 2D, audio (son du PC, indépendant du volume) et ambiance écran.

## Pas encore

- RAM d'autres marques, RAM sur carte mère AMD, cartes graphiques.
- USB brut (hors HID), écrans LCD, vitesse des ventilateurs (laissée au BIOS).
- Services réseau autres que WLED ; effets WebGL ; effets liés à un jeu ou aux touches.

## Compiler

Avec Rust déjà installé : `cargo build --release`. Sur le PC d'origine, une toolchain locale est dans
`.toolchain` (non publiée) et `c.sh` s'en sert :

```
sh c.sh test
sh c.sh build --release
```

## Code

| Fichier | Rôle |
|---|---|
| `src/engine.rs` | appareils : index des plugins, branchement à chaud, conflits |
| `src/plugin.rs`, `src/js/plugin_api.js` | hôte des plugins JS, un thread par appareil |
| `src/effect.rs`, `src/c2d.rs`, `src/js/effect_api.js` | moteur d'effets et canvas logiciel |
| `src/hid.rs`, `src/wled.rs` | accès matériel |
| `src/audio.rs`, `src/screen.rs` | captures, actives seulement à la demande |
| `src/ipc.rs`, `src/tray.rs`, `src/ui.rs` | canal local, icône, interface |
| `src/import.rs` | reprise depuis SignalRGB |
| `src/ram.rs` | RAM Corsair : assistant administrateur séparé, via PawnIO |

## Assistant RAM

La RAM se pilote par un bus réservé aux administrateurs. Lueur reste un programme normal ; seul
`C:\Program Files\Lueur\lueur-ram.exe`, lancé par la tâche planifiée « Lueur RAM », a ces droits. Il
n'écrit qu'aux contrôleurs RGB Corsair identifiés avec une somme de contrôle valide. Journal :
`C:\Program Files\Lueur\ram.log`. « Retirer l'assistant RAM » enlève la tâche et le dossier, pas PawnIO.

## Publier sur GitHub

Le dépôt ne contient que du code de Lueur, plus le module PawnIO (LGPL-2.1, voir `assets/pawnio`).
N'y ajoute jamais le contenu de `%APPDATA%\Lueur` : il contient les plugins et effets d'autres auteurs.

Voir aussi [la rétro-ingénierie de SignalRGB](docs/RETRO-INGENIERIE.md).
