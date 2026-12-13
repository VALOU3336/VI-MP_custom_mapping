# Jouer sur un serveur avec un mapping

VI:MP charge les exports **Exporter jeu** de GTA6 Mapper pour GTA VI Xbox Series 1.0.2.1 sous VODKA. Le serveur fixe une révision au démarrage. Le lanceur affiche l’avancement des téléchargements, vérifie les empreintes des fichiers et vérifie la compatibilité des blocs de façade avec le `levels.rpf` local. Le jeu démarre après ces vérifications. Le serveur exige la même révision à la connexion, y compris pour les joueurs qui rejoignent plus tard.

## Configurer le mapping dans le lanceur

1. Dans GTA6 Mapper, exporter le projet dans un dossier.
2. Dans VI:MP, ouvrir **Host Server → Mapping**. Dans **Mapping folder**, choisir le dossier exporté, par exemple `D:\Jeux\mapping_save\teste_mapping_int - Export`. VI:MP utilise les fichiers de ce dossier et vérifie ceux déclarés dans son `manifest.json`.
3. Si le kit est déjà configuré dans VI:MP, laisser **Mapping kit** vide. Sinon, choisir une fois le dossier qui contient MapLoader, ViceHook et VODKA. Ce réglage est réutilisable avec d’autres exports. VI:MP publie les versions approuvées de MapLoader et ViceHook pour les joueurs qui en ont besoin.
4. Choisir **Include exported facades** pour les ouvertures et collisions de `mapping.rpfmod`, ou **Placements only** pour les ajouts, masquages et remplacements du fichier `mapping.rmp` seul.
5. Cliquer sur **Save & Start** puis **Play on it**. Une nouvelle exportation prend effet après **Save & Restart** et une nouvelle connexion.

## Publier via server.cfg

Sélectionner le dossier exporté dans `vimp_mapping`. Le chemin relatif se résout depuis le dossier de `server.cfg`. Si le manifeste d’export fournit l’identifiant de la publication et les empreintes de MapLoader et de VODKA compact, le serveur réutilise ces valeurs. Renseigner les autres empreintes à partir des binaires compatibles avec `Get-FileHash -Algorithm SHA256`.

```cfg
set vimp_mapping "D:\Jeux\mapping_save\teste_mapping_int - Export"
set vimp_mapping_release "downtown-south-1"
set vimp_mapping_loader_sha256 "<SHA-256 de MapLoader.asi>"
set vimp_mapping_vicehook_sha256 "<SHA-256 de ViceHook.dll du kit de mapping>"
set vimp_mapping_runtime_sha256 "<SHA-256 de vodka-tequesta-compact.exe>"
set vimp_mapping_loader_file "kit/MapLoader.asi"
set vimp_mapping_vicehook_file "kit/ViceHook.dll"
```

`vimp_mapping_runtime_sha256` est nécessaire si le dossier contient `mapping.rpfmod`. Les deux réglages `_file` activent le téléchargement de MapLoader et ViceHook quand leurs empreintes sont reconnues par VI:MP. Ils désignent des fichiers sur la machine qui héberge le serveur. Un changement de publication demande un redémarrage du serveur et une nouvelle connexion des clients. Pour un serveur accessible à distance, ouvrir **TCP et UDP** sur le port VI:MP. Pour un serveur utilisant `sv_password`, configurer HTTPS sur le même port TCP.

## Configurer un serveur privé

Ajouter ces réglages dans `server.cfg` ou dans **Host Server → Convars**. Les chemins relatifs partent du dossier de `server.cfg`.

```cfg
set vimp_tls_cert "certs/fullchain.pem"
set vimp_tls_key "certs/privkey.pem"
```

Utiliser un certificat qui couvre le nom DNS communiqué aux joueurs. Ils doivent rejoindre via ce nom pour que le lanceur puisse vérifier le certificat. Pour une autorité de certification privée, chaque joueur peut désigner son certificat public avec la commande `vimp config tls_ca CHEMIN_CA.pem`. La clé privée reste sur le serveur. Pour un essai depuis ce PC via 127.0.0.1, le certificat doit aussi couvrir cette adresse.

Les téléchargements d’un serveur privé se font par HTTPS. Le lanceur échange ensuite le mot de passe contre un ticket temporaire lié à l’adresse du joueur. Le jeu présente le ticket en UDP. Si le ticket expire avant l’admission ou si une nouvelle connexion est nécessaire plus tard, relancer depuis VI:MP.

## Configurer un joueur

Utiliser le nouveau `vimp.exe` et le nouveau `vimp.asi`. Lorsque le serveur publie le kit approuvé, VI:MP cherche une copie compatible de MapLoader et ViceHook, puis télécharge chaque fichier manquant avant de démarrer. Les téléchargements sont vérifiés avec les empreintes intégrées au lanceur et restent dans le cache de VI:MP, à côté du `config.ini`.

Configurer VODKA et le jeu comme pour une partie VI:MP classique. Pour sélectionner manuellement le kit local, depuis la racine de VI-MP après compilation :

```powershell
& .\target\release\vimp.exe config larp 'D:\Jeux\vodka-win64'
& .\target\release\vimp.exe config game 'CHEMIN_DU_JEU\game_scarlett_master.exe'
& .\target\release\vimp.exe config mapping_loader 'D:\Jeux\Test_GTA6_Mapping\mods\MapLoader.asi'
& .\target\release\vimp.exe config mapping_vicehook 'D:\Jeux\Test_GTA6_Mapping\mods\ViceHook.dll'
& .\target\release\vimp.exe config mapping_runtime 'D:\Jeux\Test_GTA6_Mapping\vodka-tequesta-compact.exe'
```

`mapping_runtime` sélectionne VODKA pour les serveurs avec mapping. La version compacte est requise pour les façades. Un serveur de placements seul peut utiliser VODKA standard si celui-ci prend en charge `LARP_MODS_DIR`.

Pour utiliser une autre version du kit, configurer un chemin local ou une URL HTTPS directe dans `mapping_loader` ou `mapping_vicehook`. Pour une URL, définir aussi `mapping_loader_sha256` ou `mapping_vicehook_sha256` avec l’empreinte obtenue auprès de sa source de confiance. VODKA est fourni par l’installation locale.

Cliquer sur **Connect**, ou utiliser `vimp play ADRESSE:7788`. Pour vérifier la publication et remplir le cache sans démarrer le jeu, utiliser `vimp play ADRESSE:7788 --prepare-mapping`. Pour un serveur privé, ajouter `--password MOT_DE_PASSE`.

Le cache `mapping-cache` se trouve à côté du `config.ini` de VI:MP. Chaque révision possède son dossier de mods. VODKA applique le paquet de façade à la lecture de l’archive d’origine et MapLoader reçoit le chemin des placements pour ce processus. Le jeu et ses archives d’origine restent dans leur dossier. Les journaux du test se trouvent dans le cache de la révision. Chercher `verified blocks` dans le journal VODKA pour le montage de façade et `export loaded` dans `mods/CustomMap/MapLoader.log` pour la lecture des placements.

Les joueurs reçoivent la même géométrie et les mêmes placements. L’état des portes interactives créées par MapLoader dépend encore de la proximité du joueur local. Les véhicules placés par le mappeur peuvent aussi être créés localement sur plusieurs clients. Pour les entités interactives qui doivent avoir un état partagé, leur création et leur synchronisation relèvent d’une ressource serveur dédiée.
