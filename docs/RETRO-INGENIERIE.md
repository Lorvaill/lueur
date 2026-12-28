# SignalRGB 2.5.86, vu de l'intérieur

Analyse faite le 28/12/2026 sur l'installation locale (`%LOCALAPPDATA%\VortxEngine`), avec REA
(`rea-agents` 6.8.0) et Ghidra 12.1.4, plus la lecture des plugins, effets, journaux et du registre.
Rien n'a été modifié dans SignalRGB.

## En bref

- **Ce n'est pas de l'Electron, mais le résultat est le même.** C'est une application Qt 6 en C++ qui
  embarque **trois moteurs web/JS** : Chromium 140 (l'interface), Ultralight/WebKit (les effets) et
  QJSEngine (les pilotes de périphériques).
- **Le vrai savoir-faire est dans des fichiers JavaScript lisibles.** Chaque appareil est géré par un
  plugin JS qui fabrique des paquets HID. Le reste est de l'habillage.
- **Les effets sont de simples pages HTML** avec un canvas 2D de 320x200.
- Il suffit donc d'un hôte de plugins, d'un canvas et d'un accès HID pour refaire le cœur. C'est ce que
  fait Lueur.

## Ce qui prend de la place et du temps

| Élément | Taille |
|---|---|
| `Qt6WebEngineCore.dll` (Chromium 140) | 198 Mo |
| `SignalRgb.exe` | 115 Mo |
| `WebCore.dll` (Ultralight 1.4.0, WebKit) | 53 Mo |
| Une version installée | 739 Mo |
| Paquets de mise à jour conservés | 451 Mo |

Deux versions complètes étaient présentes (2.5.84 et 2.5.86). S'y ajoutent ffmpeg, tesseract (OCR),
libgit2, OpenSSL, et la télémétrie (Statsig, Firebase, Sentry).

**Démarrage mesuré dans les journaux du 28/12** : lancement à 10:12:27, état `Running` à 10:13:31,
soit **environ 64 s**, pour 586 Mo de mémoire résidente et 834 Mo privés. Les jours précédents donnent
582 à 587 Mo et 832 à 839 Mo.

| Étape | Durée approximative |
|---|---|
| Détection graphique | 6 s |
| Attente avant la vérification du pilote noyau | 13 s |
| Synchronisation git des addons | 5,5 s |
| Téléchargement puis lecture de 647 plugins | 8 s |
| Reste : conflits, SMBus, interface, compte | le solde |

Tout est enchaîné, réseau compris : les LED attendent que tout soit fini. Chaque session journalise
170 à 190 avertissements et 4 à 8 erreurs. Le moteur d'effets se fige par moments (jusqu'à 262 ms pour
une purge mémoire). L'application ferme aussi de force les logiciels concurrents (services Corsair et
SteelSeries), qui redémarrent en boucle.

## Architecture

```
SignalRgb.exe (Qt 6 / C++)
 ├─ interface ......... QML + QtWebEngine (Chromium)
 ├─ effets ............ Ultralight, page HTML → image 320x200
 ├─ appareils ......... QJSEngine, un plugin JS par appareil → HID / USB / SMBus
 ├─ réseau ............ 9 services JS : WLED, Hue, Nanoleaf, Govee, Twinkly, Yeelight, Cololight,
 │                      LeetDesk, SRGBmods
 └─ mise à jour ....... Squirrel + CDN de plugins + dépôts git
SignalRgbService.exe .. service Windows, chargement du pilote
SignalRgbDriver.sys ... pilote noyau : ports, MSR, PCI (RAM et cartes via SMBus)
```

### Contrat d'un plugin

Module ES qui exporte `Name`, `VendorId`, `ProductId`, `Size`, `LedNames`, `LedPositions`,
`ControllableParameters`, `Validate(endpoint)`, `Initialize`, `Render`, `Shutdown`.

- `device.write(data, len)` : rapport de sortie HID. `send_report` / `get_report` : rapports de fonction.
- `device.read(data, len, timeout)` : la réponse garde l'octet d'identifiant de rapport en tête, même
  s'il vaut 0. hidapi le retire : il faut le remettre, sinon tous les décalages sont faux.
- `device.set_endpoint(interface, usage, usage_page, collection)` choisit l'interface.
- `device.color(x, y)` lit le canvas ; `device.channel(nom).getColors()` rend les couleurs d'un canal
  ARGB **dans l'ordre du fil**, après application du `LedMapping` de chaque composant.
- Cadence d'environ 30 ms par image.

### Contrat d'un effet

Page HTML. Chaque `<meta property="…" type="number|color|boolean|combobox|hue">` devient une variable
globale, et `on<Nom>Changed()` est appelée quand elle change. L'objet `engine` fournit :

- `engine.audio` : `level` (dB, -100 à 0), `density` (0 à 1), `freq` (200 bandes) ;
- `engine.zone` : couleurs de l'écran en grille 28x20 (`hue`, `saturation`, `lightness`) et image 160x100.

### Pourquoi la souris Sabre RGB ne s'allumait pas

`Corsair_Legacy_Mouse.js` lit la version du chargeur (1.0 sur cette souris) et prend l'octet bas, 0,
pour une réponse vide. Après cinq essais, le type d'appareil reste indéfini et la commande d'éclairage
part incomplète (`07 05 02 00 00` au lieu de `07 05 02 00 01`). Les zones sont aussi numérotées de 0 à 3
au lieu de 1 à 4.

Piège rencontré : la première version du pilote Lueur envoyait 33 paquets par seconde sans pause, et le
mode d'éclairage toutes les 5 s. La souris a cessé de répondre aux requêtes USB jusqu'à sa reconnexion.
D'où 20 envois par seconde au plus, des pauses, et une liste du matériel qui n'interroge plus aucun
appareil (hidapi attendait 60 s la souris bloquée ; Lueur met maintenant moins de 0,1 s).

### Réglages (registre)

`HKCU\Software\WhirlwindFX\SignalRgb`

| Clé | Contenu |
|---|---|
| `devices\<uid>` | composants branchés sur chaque canal, en JSON |
| `lighting\endpoint\<zone>` | échelle, luminosité, position sur le canvas |
| `effects\<id>` | réglages d'effet, couleurs au format Qt `@Variant(` |
| `effects\selected` | effet actif |

### Pilote noyau

`SignalRgbDriver.sys` (55 Ko, version 1.3.9.0) crée `\Device\SignalIo` et offre des accès aux ports
d'E/S, aux MSR et à la configuration PCI, avec une liste blanche de ports. À l'ouverture, il vérifie le
nom du processus appelant, puis fait un contrôle supplémentaire que je n'ai pas détaillé.

**Lueur ne l'utilise pas et ne cherche pas à le contourner.** Pour la RAM, la voie propre est
[PawnIO](https://pawnio.eu), un pilote signé et ouvert prévu pour cet usage.

## Ce qui n'a pas été analysé

- `SignalRgb.exe` n'a **pas** été décompilé : 115 Mo, pour un intérêt faible une fois les plugins lus.
  Seuls ses imports, exports et chaînes ont été inspectés.
- `SignalRgbService.exe` n'a pas été analysé.
- La seconde vérification du pilote noyau n'a pas été lue en détail.

## Choix retenus pour Lueur

| SignalRGB | Lueur |
|---|---|
| Chromium pour l'interface, toujours en mémoire | Fenêtre native dans un processus séparé, fermée = 0 Mo |
| WebKit pour les effets | QuickJS + canvas logiciel |
| Démarrage en série, réseau compris | Tout en parallèle, aucun téléchargement |
| Tous les plugins évalués au démarrage | Index en cache, seuls les plugins utiles sont chargés |
| Un appareil lent peut gêner les autres | Un thread isolé par appareil, avec temps et mémoire limités |
| Ferme de force les logiciels concurrents | Prévient, ne ferme rien |
| Audio et capture d'écran | Actifs seulement si l'effet s'en sert |
| Compte, télémétrie, mises à jour | Aucun |
