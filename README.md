<p align="center"><img src="assets/logo.png" width="120" alt="Logo de Lueur"></p>

# Lueur

Une alternative à SignalRGB qui consomme beaucoup trop de RAM ? Ici, on a juste ce qu'on veut : on peut gérer ses appareils avec des effets simples. 
Alors oui, il n'y aura pas tout l'écosystème derrière SignalRGB, mais c'est en Rust, ça pèse rien, ça consomme rien, et ça fait le travail.


Si vous n'y connaissez rien, n'hésitez pas à brancher votre assistant IA dessus et il pourra vous aider.

## Installation

Il faut d'abord passer par SignalRGB. Lueur utilise ses plugins pour parler à vos appareils, mais ils ne sont pas à moi, donc je n'ai pas le droit de les publier ici. À la place, Lueur les copie depuis votre PC.

1. Installez [SignalRGB](https://signalrgb.com/) et lancez-le. Il détecte votre matériel et télécharge les plugins.
2. Une fois que vos appareils s'affichent, quittez-le complètement, y compris l'icône près de l'horloge. Tant qu'il tourne, Lueur reste en pause.
3. Allez dans [releases](https://github.com/Lorvaill/lueur/releases/latest), prenez le `.exe` de la dernière version, mettez-le dans un dossier où il pourra rester, et lancez-le. Il récupère les plugins tout seul au premier démarrage. Si Windows affiche un avertissement, c'est parce que le programme n'est pas signé : cliquez sur « Informations complémentaires », puis « Exécuter quand même ».
4. Si vos appareils s'allument avec Lueur, vous pouvez virer SignalRGB. Les plugins restent chez vous.

Ci-dessous, les spécifications techniques pour les nerds.

## Utilisation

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
