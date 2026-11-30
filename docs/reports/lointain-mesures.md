# Lointain : mesures de départ (étape 0)

Mesures prises le 2026-11-29 avant le lointain réduit et les optimisations du lointain (`roadmap.md`, « Prochaine étape » et « Pistes d'optimisation du lointain » ; `roadmap-serveur.md`, « Débit des colonnes et lointain »). Elles servent de référence pour juger chaque gain.

Machine : le portable de référence (Ryzen 5 5600H, 6 cœurs et 12 fils ; RTX 3050 Laptop 4 Go ; Xubuntu 24.04). Monde de référence `out/m2/world-42` (graine 42, échelle 1, générateur 25). Le serveur et le client tournent sur la même machine (boucle locale) : la mesure exclut le vrai réseau.

## Outils
- `netbench columns <monde> --at x,z --radius 2112 --csv <fichier>` (nouveau) : construit hors ligne, comme le serveur (`ColumnCache::build` : génération, codec v2, zstd 3), toutes les colonnes du disque diffusé autour d'un point. Il donne les octets et le temps de construction par colonne, ventilés par biome et par anneau de distance.
- `netbot` (complété) : octets de colonnes reçus, débit, instants où 10, 50, 90 et 100 % des colonnes sont arrivées, mémoire résidente au pic.
- Ligne `stats` du serveur (complétée) : temps de génération cumulé et taux de succès du cache des colonnes.
- `nascio-viewer --features trace` (nouveau, développement seulement) : une trace Chrome de chaque système et passe de rendu. Elle se lance avec le trajet court `bench/profile-forest.toml` (20 s de vol en forêt à 2 048 m). La trace pèse environ 4 Go pour 50 s ; un petit script Python en fait la somme par système.

Correction au passage : `Connection::column_bytes` du client comptait aussi les tuiles d'horizon et le ciel ; il ne compte plus que les colonnes, comme son nom l'indique.

## 1. Colonnes : poids et coût de construction (hors ligne)
Disque de 2 112 m (ce que le serveur diffuse pour une vue de 2 048 m), soit 13 673 colonnes, construit sur 10 fils.

| Site | Biomes | Mo | o/colonne (moy.) | p95 o | chunks | ms/colonne (1 fil) | Remplissage à 1 Mio/s |
|---|---|---|---|---|---|---|---|
| (58200, 38600), départ de `forest` | forêt tempérée 79 %, savane | 38,7 | 2 829 | 4 364 | 54 511 | 6,7 | 37 s |
| (50000, 90000) | forêt tempérée, méditerranéen, lacs | 28,1 | 2 055 | 3 366 | 52 739 | 7,1 | 27 s |
| (10000, 10000) | forêt tempérée, océan, méditerranéen | 23,3 | 1 703 | 3 236 | 52 236 | 7,0 | 22 s |
| (100, 99900), sur la couture | calotte glaciaire | 14,1 | 1 028 | 1 545 | 45 683 | 7,5 | 13 s |
| (80000, 20000) | steppe, forêt tempérée | 11,1 | 810 | 2 032 | 46 192 | 7,7 | 11 s |
| (30000, 70000) | océan 98 % | 6,0 | 440 | 719 | 185 814 | 8,9 | 6 s |

Par biome, en octets compressés par colonne : forêt tempérée 2 100 à 3 200 ; savane 1 500 ; méditerranéen et lac 1 000 à 1 200 ; glacier 1 000 ; steppe 630 ; océan 360 à 430.

Lecture :
- **La génération coûte 7 à 9 ms par colonne et par fil, quel que soit le contenu.** Une colonne d'océan pèse 8 fois moins qu'une colonne de forêt, mais coûte autant, et même plus : 13,8 chunks par colonne sous la mer profonde, contre 4 sur terre. Le poids d'une colonne et son coût de génération sont donc indépendants.
- **L'anneau au-delà de 1 024 m représente 76 % des colonnes, 73 à 82 % des octets et 75 à 79 % du temps de génération**, sur tous les sites. C'est ce que le lointain réduit doit alléger.
- zstd (niveau 3) ne réduit le codec v2 que d'un facteur 2,8 à 4 sur terre (forêt : 9,0 Ko → 3,2 Ko ; steppe : 2,5 Ko → 0,6 Ko). Sur l'océan, le facteur monte à 5,5, avec de longues plages uniformes.
- La distance change peu le poids moyen : 3,4 Ko près du point de départ, 2,5 Ko au bord, en forêt. Tout l'anneau coûte donc presque plein tarif.

## 2. Remplissage en réseau (serveur local, `netbot`)
Serveur neuf, apparition au départ de `forest` (`--spawn-xz 58200,38600`), 10 fils de génération (défaut : tous les cœurs moins deux).

| Cas | Durée | Débit | 10 % | 50 % | 90 % | Génération | Succès du cache |
|---|---|---|---|---|---|---|---|
| Budget 1 Mio/s, à froid, 1 bot | 36,0 s | 1,07 Mo/s | 3,4 s | 19,0 s | 32,7 s | 108 s de fil | 4/13 677 |
| Budget 1 Mio/s, à chaud, 1 bot | 36,0 s | 1,08 Mo/s | 3,4 s | 19,0 s | 32,7 s | — | 100 % |
| Budget 1 Mio/s, à chaud, 4 bots | 36,1 s | 1,07 Mo/s chacun | 3,4 s | 19,0 s | 32,8 s | — | 100 % |
| Sans budget, à froid, 1 bot | 10,1 s | 3,8 Mo/s | 1,1 s | 5,3 s | 9,2 s | 95 s de fil | 4/13 677 |
| Sans budget, à chaud, 1 bot | 0,6 s | 64 Mo/s | 0,1 s | 0,4 s | 0,6 s | — | 100 % |
| Sans budget, à chaud, 4 bots | 2,5 s | 16 Mo/s chacun | 0,3 s | 1,2 s | 2,0 s | — | 100 % |

Lecture :
- **Avec le budget actuel (1 Mio/s), c'est le budget qui limite**, pas la génération : à froid comme à chaud, le remplissage prend exactement 36 s. Pendant ce temps, 108 s de génération occupent environ 3 des 10 fils.
- **Sans budget, c'est la génération qui limite à froid** : 10 s, à environ 1 350 colonnes/s sur 10 fils. Avec 4 fils (un serveur de 6 cœurs), il faudrait environ 25 s, presque autant que le budget. Le cache disque du serveur et le lointain réduit doivent donc tous deux viser la génération, pas seulement les octets.
- À chaud, l'envoi lui-même coûte peu : 64 Mo/s pour un client sur la boucle locale.
- Les octets reçus (38,7 Mo, 2 830 o par colonne) sont ceux du calcul hors ligne : la mesure hors ligne suffit pour comparer les formats.

## 3. Mémoire du client
**`netbot`, qui ne garde que le miroir décodé des colonnes (sans maillage ni rendu), atteint 2,7 Go de mémoire résidente au pic avec le disque de 2 048 m.**

L'explication : un chunk non uniforme est stocké en dense, sur 64 Kio (`u16` par bloc). Les 54 511 chunks du disque comptent environ 41 000 chunks denses. À 4 096 m, ce serait environ 11 Go : impossible. Ne garder décodé que le proche est donc un préalable au lointain réduit, pas une simple optimisation.

## 4. CPU du client (profil, vol en forêt à 2 048 m, monde local)
Trajet `bench/profile-forest.toml`, plein écran 1920×1080, 1 028 images en 20 s. Le traçage ralentit l'image (19,5 ms en moyenne, contre 12,9 ms au banc du 2026-11-28) : on lit la **répartition** du temps, pas sa valeur absolue.

Temps de fil par image, sommé sur tous les fils, des systèmes qui parcourent les entités (valeurs rapportées aux 946 images des 18,4 dernières secondes) :

| Système | ms de fil par image |
|---|---|
| Visibilité de Bevy : héritage, visibilité des vues, élimination CPU (`par_for_each`, `check_visibility_cpu_culling`, `collect_visible…`) | 6,6 |
| Requête des maillages changés (`Changed<Mesh3d>`, `par_for_each`) | 1,6 |
| `check_entities_needing_specialization` (4 matériaux : terrain, ciel, étoiles, aurores ; environ 0,7 ms chacun) | 2,9 |
| `check_dir_light_mesh_visibility` (visibilité pour les ombres) | 1,9 |
| `nascio_viewer::fly::column_visibility` (le nôtre) | 1,7 |
| `nascio_viewer::fly::stream_chunks` (le nôtre) | 1,2 |
| `allocate_and_free_meshes`, `extract_meshes_for_gpu_building` | 0,9 |
| **Total** | **environ 17** |

Sur le fil de rendu (16,7 ms par image tracée) : 7 ms d'attente de présentation (le GPU), 4,1 ms de graphe de rendu, 2,4 ms de soumission des tampons de commandes. Le fil principal passe 6,5 ms à attendre le fil de rendu avant l'extraction.

Lecture :
- **Le coût CPU qui croît avec la distance de vue est bien celui des entités** : environ 17 ms de fil par image, sur 6 cœurs, pour la visibilité, les ombres et la « specialization » des matériaux. Regrouper les chunks lointains en maillages par région (4 × 4 ou 8 × 8 colonnes : 16 à 64 fois moins d'entités) s'attaque directement à ce poste.
- La vérification de « specialization » des matériaux du ciel, des étoiles et des aurores coûte autant que celle du terrain. Elle parcourt donc des entités qui ne les concernent pas : à examiner, c'est un gain possible indépendant du regroupement.
- La visibilité des ombres (1,9 ms) confirme l'intérêt d'exclure les chunks au-delà de la distance des ombres dès l'extraction.

## Conséquences pour l'étape 1 (lointain réduit)
1. **La mémoire du client est le premier mur** : 2,7 Go à 2 048 m. Le lointain réduit doit arriver avec un client qui ne garde décodé que le proche, et le lointain sous une forme légère (maillée ou grossie).
2. **Grossir les colonnes après les avoir générées en entier ne soulage que le réseau**, pas la génération (7 à 9 ms par colonne). Pour que le serveur y gagne aussi, le lointain réduit doit être produit directement à partir des hauteurs, des matériaux de surface et de la végétation, sans générer les chunks complets. Il faut vérifier que c'est faisable avec `nascio_chunk::lod` et `Terrain`.
3. Un format grossi propre à chaque anneau (cellules de 4 m, puis de 8 m) permet d'entraîner plus tard le dictionnaire zstd sur les formats définitifs.
4. Le budget de 1 Mio/s limite le remplissage aujourd'hui (36 s pour la forêt à 2 048 m). Il faudra le revoir après les gains.

## Étape 1b : colonnes lointaines construites par le serveur (2026-11-29)
Mesure : `netbench columns <monde> --at x,z --far`. Le serveur construit les colonnes lointaines à partir des mêmes chunks que les colonnes complètes, éditions et bordure comprises (`ColumnCache::far_column`). Il n'en garde que les chunks qui peuvent montrer une face (`may_have_faces`, plus les chunks édités). Mêmes disques de 2 112 m que ci-dessus. Le temps est celui d'un fil, avec 10 fils en parallèle.

| Site | Complète, o | 4 m, o | 4 m, ms | 8 m, o | 8 m, ms | Rapport 4 m |
|---|---|---|---|---|---|---|
| Forêt (58200, 38600) | 2 829 | 298 | 4,8 | 165 | 4,7 | 9,5 |
| Steppe (80000, 20000) | 810 | 135 | 5,1 | 104 | 5,0 | 6,0 |
| Glacier, couture (100, 99900) | 1 028 | 139 | 4,6 | 85 | 4,6 | 7,4 |
| Océan (30000, 70000) | 440 | 156 | 5,2 | 117 | 5,1 | 2,8 |

Lecture :
- Une colonne lointaine pèse 85 à 330 octets. Sur terre, c'est 6 à 10 fois moins que la colonne complète à 4 m. En mer, la teinte (48 octets de coins, 64 profondeurs) pèse plus que les chunks.
- Sa construction coûte 4,6 à 5,2 ms, contre 6,7 à 8,9 ms pour la colonne complète. Le gain vient des chunks qu'on ne remplit plus. Une première version, qui prenait une plage continue de chunks, remplissait toute l'eau entre le fond et la surface, et coûtait plus cher que la colonne complète en mer (9,5 ms). Le format envoie donc chaque chunk avec son `cy`. La production sans remplissage des chunks (étape 1c) doit encore réduire ce coût.
- Test `crates/server/tests/far.rs` : sur 8 colonnes (les deux coutures, un coin du tore, des terres de 104 à 1 523 m, des fonds de −1 097 à −430 m), le maillage de chaque chunk lointain est identique au maillage grossi que ferait un client à partir des colonnes complètes voisines. Un chunk non envoyé n'a aucune face. Le résultat tient aussi après une édition au bord d'une colonne voisine.

## Étape 1c : production sans remplir les chunks (2026-11-29)
Le serveur calcule désormais les cellules d'un chunk que rien n'édite (bordure comprise) directement à partir des colonnes du générateur (`ColumnSet::coarse_chunks`). Chaque colonne de blocs est lue par tronçons : le sol (toujours solide), l'eau et sa glace, puis chaque bloc de plante et la couche de neige. Seul le bloc solide le plus haut de chaque colonne d'une cellule est évalué. La règle du bloc représentatif est la même des deux côtés (`nascio_chunk::lod::CellTally`). Les chunks qu'une édition atteint passent encore par le remplissage.

Décomposition sur un fil (disque de 600 m en forêt, cellules de 4 m, par colonne) :

| Part | ms |
|---|---|
| `ColumnSet::new` | 1,76 |
| Cellules par remplissage (1b) | 1,43 |
| Cellules sans remplissage (1c) | 0,77 |

Mêmes disques de 2 112 m qu'en 1b, 10 fils en parallèle. Les tailles sont identiques à celles de 1b, comme les cellules :

| Site | 4 m, ms (1b → 1c) | 8 m, ms (1b → 1c) |
|---|---|---|
| Forêt | 4,8 → 4,1 | 4,7 → 3,7 |
| Steppe | 5,1 → 4,1 | 5,0 → 3,9 |
| Glacier, couture | 4,6 → 3,8 | 4,6 → 3,5 |
| Océan | 5,2 → 4,5 | 5,1 → 4,1 |

Lecture :
- Les cellules coûtent moitié moins. Le temps d'une colonne lointaine est maintenant dominé par `ColumnSet::new` (deux tiers sur un fil). Les hauteurs de 36² colonnes, la géologie, l'eau et la végétation y sont calculées bloc par bloc. Pour aller plus loin au-delà de 2 048 m, il faudra la production à partir d'échantillons espacés, gardée de côté pour une comparaison visuelle.
- Égalité bit à bit : `coarse_chunks_without_filling_match_the_filled_ones` (crate `voxel`, toutes les tailles de cellule, tous les chunks de la plage et un de part et d'autre, les deux coutures et un coin du tore). `crates/server/tests/far.rs` compare aussi les valeurs des cellules, et plus seulement les maillages.

## Étape 1g : bilan du lointain réduit (2026-11-29)
Anneaux par défaut : colonnes complètes jusqu'à 1 024 m, cellules de 4 m jusqu'à 2 048 m (puis de 8 m, inutilisées tant que la vue s'arrête à 2 048 m). Même monde, même machine, même point qu'en section 2 (`--spawn-xz 58200,38600`), serveur neuf à chaque mesure.

### Réseau (`netbot`, 1 bot, à froid)

| Cas | Étape 0 | Étape 1 |
|---|---|---|
| Octets du disque de 2 112 m | 38,7 Mo | 13,2 Mo (10,3 Mo de colonnes complètes, 2,9 Mo de lointaines) |
| Colonnes | 13 673 complètes | 3 209 complètes (3 194 o en moyenne), 10 464 lointaines (282 o) |
| Remplissage, budget 1 Mio/s | 36,0 s (10 % à 3,4 s, 50 % à 19,0 s, 90 % à 32,7 s) | 13,1 s (0,7 s, 3,0 s, 9,0 s) |
| Remplissage sans budget | 10,1 s | 7,2 s (0,7 s, 3,0 s, 6,0 s) |
| Mémoire de netbot au pic (miroir décodé) | 2,7 Go | 0,71 Go (dont 38,5 Mo de cellules lointaines) |

### Client connecté (visualiseur, vue de 2 048 m)
Mesuré au moment de la capture automatique (`--screenshot`, scène complète). La référence est le même code avec un seul anneau de colonnes complètes (`[[rings]] until_m = 4096, cell = 1`), qui reproduit l'envoi d'avant l'étape 1.

| | Tout en colonnes complètes | Anneaux |
|---|---|---|
| Mémoire résidente du visualiseur | 3,81 Go | 1,75 Go |
| Quads des chunks | 8,27 M | 7,42 M |
| De la connexion à la scène complète | 37 s | 20 s |

Lecture :
- **Le disque coûte trois fois moins d'octets et arrive presque trois fois plus vite** avec le budget de 1 Mio/s. Les colonnes lointaines arrivent tôt : la moitié du disque est là en 3 s, et le budget ne limite plus que les colonnes complètes de la fin.
- Sans budget, le remplissage reste limité par la génération côté serveur (7,2 s) : chaque colonne lointaine coûte encore environ 4 ms de génération, dominées par `ColumnSet::new` (étape 1c). C'est la piste de la production par échantillons, et celle du cache disque du serveur.
- **La mémoire du client est divisée par deux** (visualiseur) à près de quatre (miroir seul). Ce qui reste vient surtout des 3 209 colonnes complètes décodées (environ 13 000 chunks, dont beaucoup denses à 64 Kio) et, pour le visualiseur, des maillages. C'est l'objet de l'étape 2 (mémoire du client).
- Les quads ne baissent que de 10 % : la vue grossissait déjà localement les chunks au-delà de 1 365 m, et les cellules de 4 commencent maintenant à 1 024 m. Le coût CPU des entités (section 4) ne change donc presque pas : c'est l'objet de l'étape 3 (regroupement par région).
- Vérification visuelle (`out/far/`, forêt (6000, 15000), en plein jour, depuis 357 m) : en vue connectée comme en vol libre, la forêt est continue jusqu'à l'horizon, sans trou ni marche entre colonnes complètes et cellules de 4. Une côte vue de près (profondeur d'eau par cellule) et la traversée d'un anneau en vol restent à regarder à l'écran.

## Modification de la spec (validée par l'auteur le 2026-11-29, appliquée)
**§8.1**, 2ᵉ point : « `PROTOCOL_VERSION` vaut **19** (…) ». 3ᵉ point : « des flux unidirectionnels pour les colonnes, les colonnes lointaines, les tuiles d'horizon et `WorldSky` (un octet de type en tête : 0 colonne, 1 tuile, 2 ciel, 3 colonne lointaine ; pour une colonne ou une colonne lointaine, suivi d'un numéro d'envoi en varint, croissant sur la connexion : le client garde le plus récent de chaque colonne) ».

**§8.3**, remplacer le 4ᵉ point par :
- Le serveur choisit les colonnes envoyées : rayon demandé par le client (sa distance de vue + 64 m, `ClientMsg::ViewRadius`), borné par `chunk_radius_m` (2 112 m par défaut). Il les envoie par **anneaux** (`[[rings]]`, annoncés dans `ServerHello.rings`) : colonnes complètes jusqu'à 1 024 m, puis **colonnes lointaines** en cellules de 4 m jusqu'à 2 048 m et de 8 m jusqu'à 4 096 m. Ordre d'envoi : les colonnes complètes à moins de `near_first_m` (128 m), puis toutes les lointaines, puis les autres colonnes complètes, chaque groupe de la plus proche à la plus lointaine. Une colonne qui entre dans un anneau plus fin est renvoyée aussitôt ; une colonne qui passe à un anneau plus grossier garde son niveau dans `forget_margin_m` (64 m). Le client ne génère jamais de terrain.
- **Colonne lointaine** (`FarColumn`) : la valeur représentative (règle de `nascio_chunk::lod`) de chaque cellule et de chaque cellule de la bordure d'un bloc, pour les seuls chunks qui peuvent montrer une face, chacun avec son `cy` ; teinte grossie (profondeur d'eau d'une cellule : la plus grande de ses colonnes) ; codage palette et plages du codec v2, zstd. Sa version est le plus grand LSN des régions de ses 3 × 3 colonnes. Le serveur la produit sans remplir les chunks qu'aucune édition n'atteint, avec un résultat identique au grossissement des chunks remplis. Cache à part (`cache_far_columns`). Les éditions (`Blocks`) ne vont qu'aux détenteurs de la colonne complète ; une édition renvoie les colonnes lointaines de ses 3 × 3 colonnes à leurs détenteurs, après les colonnes plus proches qui leur manquent.
- Le client tient chaque colonne complète ou lointaine. Une colonne lointaine se maille seule ; une colonne complète voisine d'une lointaine prend sa bordure dans les cellules de celle-ci.

Le reste du §8.3 ne change pas (codec v2, tuiles, `WorldSky`, cache disque, éditions et prédiction).

## Étape 2 : mémoire du client (2026-11-29)
Mesures en forêt (58200, 38600), vue de 2 048 m, serveur neuf à chaque mesure (la mémoire résidente varie de plusieurs centaines de Mo selon l'ordre d'arrivée des colonnes et ce que l'allocateur garde : seules des mesures faites dans les mêmes conditions se comparent).

D'où vient la mémoire du visualiseur connecté avant l'étape (1,75 Go) :

| Part | Mo |
|---|---|
| Visualiseur au menu, sans monde (Bevy, wgpu, pilote ; les textures de blocs pèsent 0,3 Mo) | 710 |
| Vue de 128 m (horizon, ciel, 49 colonnes) | 820 en tout |
| Chunks décodés des colonnes complètes (10 159 chunks à 64 Kio ; mesuré par netbot) | 666 |
| Cellules des colonnes lointaines | 39 |
| Maillages remis à Bevy (sommets et indices ; surtout en mémoire vidéo) | 460 |

Aucun chunk du monde ne compte plus de 15 sortes de blocs (5 en médiane, 11 au 9ᵉ décile). Le client garde donc ses chunks **emballés** : une palette et des indices de 1, 2, 4 ou 8 bits, lus bloc par bloc comme avant (`Chunk::pack`, appelé au décodage d'une colonne ; une édition élargit les indices si la palette grandit, et passe à un tableau au-delà de 256 sortes). Le serveur génère et encode toujours en tableau.

| | Avant | Après |
|---|---|---|
| Chunks des colonnes complètes (netbot) | 666 Mo | 122 Mo |
| netbot au pic | 707 Mo | 182 Mo |
| Visualiseur, vue de 2 048 m (deux mesures chacun) | 1 759 et 1 746 Mo | 1 221 et 1 235 Mo |
| Construction d'un chunk bordé pour le maillage (`padded_chunk`, 1 633 chunks) | 81 à 83 µs | 96 à 100 µs |

Lecture :
- **La mémoire du visualiseur baisse de 30 %** (−0,52 Go), celle du miroir de 82 %. Il reste 0,7 Go de socle (Bevy, wgpu, pilote), que le jeu ne contrôle guère, et les maillages.
- La lecture d'un bloc emballé coûte un décalage et un masque : le chunk bordé se construit 15 à 20 µs plus lentement, environ 5 % du maillage d'un chunk. Si besoin, une lecture par rangées de 32 blocs regagnerait ce temps.
- Ne garder décodées que les colonnes proches (piste de `roadmap.md`) ne gagnerait plus qu'une centaine de Mo, au prix d'un décodage à chaque remaillage : écarté pour l'instant.

## Étape 3 : regroupement des chunks par région (2026-11-29)
Au-delà de `[render] region_from_m` (512 m par défaut, 0 : jamais), le visualiseur dessine les chunks par **régions de 5 × 5 colonnes** (160 m ; 5 divise 3 125, une région ne traverse pas la couture) : un maillage fusionné par matière au lieu d'un par chunk. Le décalage de chaque chunk dans la région est écrit dans les 16 bits libres du mot 2 des sommets (`nascio_chunk::packed::merge` ; `packed.wesl` l'ajoute à la position), sans changer la taille des sommets. Une région se fusionne quand ses colonnes sont toutes maillées et toutes entre `region_from_m` et le bord de la vue ; la première fusion reprend les maillages des colonnes (une copie gardée jusque-là), les suivantes remaillent ses colonnes. Un changement d'une de ses colonnes (édition, niveau de détail, niveau envoyé par le serveur) la fusionne à nouveau, l'ancien maillage restant affiché ; une région qui sort de son anneau fait remailler ses colonnes une à une, gardées cachées jusqu'à ce qu'elles soient toutes prêtes. Les colonnes d'une région prennent le niveau de détail du centre de la région, pour qu'elle change de niveau en une seule fusion. Le cycle de vie des régions n'est examiné en entier qu'au changement de colonne de la caméra ; sinon, seules les régions touchées par un résultat ou une demande le sont.

Captures (forêt (6000, 15000), 357 m, vue de 2 048 m, `out/far/`) : avec et sans régions, image identique (0,25 % de pixels différant faiblement en vol local ; en réseau, quelques centaines de pixels, du niveau de détail pris par région).

| Vue de 2 048 m | Sans régions | Avec régions |
|---|---|---|
| Entités des chunks, vol local à l'arrêt | 23 042 | 4 980 |
| Entités des chunks, client connecté | 22 817 | 4 972 |
| Mémoire du client connecté | 1,26 Go | 1,37 Go |

Banc `bench/profile-forest.toml` (vol local de 20 s en forêt à 2 048 m, 1920×1080) :

| | Avant l'étape | Après |
|---|---|---|
| Image, ms (moyenne, p95) | 19,4 ; 20,9 | 20,1 ; 21,9 |
| CPU du fil principal, ms (moyenne, p95) | 8,9 ; 12,6 | 8,6 ; 15,8 |
| GPU (passes chronométrées), ms | 9,7 | 10,1 |
| Entités des chunks (moyenne du vol) | environ 23 000 | 5 159 |
| Fusions de régions pendant le vol | — | 292 (15 par seconde) |

Temps de fil par image (trace, somme sur les fils), comparé à la section 4 :

| Poste | Étape 0 | Étape 3 |
|---|---|---|
| Visibilité de Bevy (héritage, vues, élimination) | 5,9 | 1,5 |
| Requête des maillages changés | 1,6 | 0,5 |
| Visibilité pour les ombres | 1,6 | 0,6 |
| Vérification des matériaux (4) | 2,9 | 1,2 |
| `stream_chunks` + `column_visibility` (les nôtres) | 2,9 | 4,4 |

Lecture :
- **Le coût par entité a fondu** : environ 8 ms de fil en moins par image pour les systèmes de Bevy, pour 4,6 fois moins d'entités. Notre gestion des régions en reprend 1,5 ms (résultats, fusions, cycle de vie) ; une première version, qui réexaminait tout à chaque image et calculait les boîtes englobantes des régions sur le fil principal, coûtait 4 ms de plus.
- **Le temps d'image ne baisse pas** : sur ce portable en 1080p, l'image est limitée par le GPU (le fil de rendu attend 7,6 ms par image la présentation). Le GPU travaille même un peu plus (+0,4 ms) : les boîtes englobantes d'une région (160 m de côté) écartent moins finement ce qui est hors du champ et hors des ombres. Le gain CPU servira sur une machine où le CPU limite, et pour ouvrir la vue à 4 096 m.
- Le p95 du fil principal monte (12,6 → 15,8 ms) : les images où arrivent des fusions (création des entités et des maillages de 25 colonnes). À lisser si besoin en limitant les fusions reçues par image.
- **La vue à 4 096 m n'est pas encore ouverte** : l'horizon ne s'ouvre que sur 2 048 m (niveau 0 de 292 cellules), et une colonne n'est montrée que là où il a un trou. Il faut d'abord l'étape 4 (horizon qui suit la distance de vue).

## Étape 4 : l'horizon suit la distance de vue, vue de 4 096 m (2026-11-29)
L'horizon garde 292 cellules par niveau et son niveau le plus grossier (256 m, environ 37 km de portée), mais son premier niveau suit la distance de vue (`HorizonConfig::for_view`) : cellules de 16 m jusqu'à 2 048 m de vue (5 niveaux, le niveau 0 couvre 2 048 m), de 32 m au-delà (4 niveaux, le niveau 0 couvre 4 128 m). Il se reconstruit quand la distance de vue franchit ce seuil. La vue maximale passe à 4 096 m (`VIEW_MAX`), le rayon du serveur par défaut à 4 160 m (`chunk_radius_m`) ; l'anneau en cellules de 8 m (étape 1) sert enfin.

Trois coûts qui croissaient avec le nombre de colonnes sont corrigés au passage :
- le visualiseur ne gardait que 2 maillages de colonne en attente par fil : à 4 096 m, le remplissage plafonnait vers 360 colonnes par seconde (8 par fil désormais) ;
- `column_visibility` et la recherche des colonnes manquantes parcouraient toutes les colonnes à chaque image : elles ne le font plus qu'après un changement (colonne de la caméra, trou de l'horizon, colonnes parties), sinon seulement pour les colonnes touchées ;
- le trou de l'horizon (85 000 colonnes du niveau 0 testées une à une, jusqu'à 10 fois par seconde) se construit à partir des colonnes prêtes.

Client connecté, forêt (6000, 15000), 357 m :

| Vue | Colonnes | Quads | Entités | Mémoire | Arrivée complète |
|---|---|---|---|---|---|
| 2 048 m | 12 853 | 6,5 M | 4 972 | 1,32 Go | 27 s |
| 4 096 m | 51 433 | 12,2 M | 8 814 | 1,39 Go | 43 s à froid, 33 s serveur chaud |

Serveur, disque de 4 160 m : 3 209 colonnes complètes et 48 224 lointaines, 22 Mo envoyés ; 226 s de fil pour construire les colonnes lointaines (4,7 ms chacune), ce qui limite l'arrivée à froid.

Banc en vol local (`bench/profile-forest.toml` et `profile-forest-4096.toml`, 20 s, 1920×1080) :

| | 2 048 m | 4 096 m, avant les corrections | 4 096 m |
|---|---|---|---|
| Image, ms (moyenne, p95) | 21,5 ; 24,2 | 35,7 ; 39,8 | 35,3 ; 39,3 |
| CPU du fil principal, ms (moyenne, p95) | 7,2 ; 15,6 | 27,4 ; 43,0 | 18,3 ; 37,2 |
| GPU, ms | 10,7 | 15,4 | 15,2 |
| Quads | 8,0 M | 23,1 M | 23,1 M |
| Entités | 5 164 | 9 771 | 9 544 |

Lecture :
- **La vue de 4 096 m fonctionne** en réseau : tout le disque arrive en une quarantaine de secondes à froid, pour 70 Mo de mémoire de plus qu'à 2 048 m. L'image est continue jusqu'à l'horizon (`out/far/remote-4096.png`).
- **À 4 096 m en vol local, l'image coûte 35 ms** (28 i/s) sur le portable : 23 M de quads (le vol local maille en cellules de 2 et de 4 m jusqu'à 2 730 m), et le fil de rendu attend le GPU. En réseau, les cellules de 8 m au-delà de 2 048 m divisent les quads par deux. Les pistes qui restent : moins de quads au loin (cellules de 16 m au-delà d'une distance), tracé indirect multiple (étape 8), ombres limitées à leur distance dès l'extraction.
- Les pointes du fil principal (p95 37 ms à 4 096 m) viennent des passages complets sur 51 000 colonnes à chaque changement de colonne de la caméra (niveaux de détail, régions, visibilité).

### Modification de la spec (validée par l'auteur le 2026-11-29, appliquée)
- **§7**, distance de vue : « réglable de 128 à **4 096** m, 512 m au premier lancement ».
- **§7**, horizon, 1ᵉʳ sous-point : « le niveau L échantillonne la grille fixe de pas 16·2^(L + p) m, où le premier niveau p vaut 0 jusqu'à 2 048 m de vue et 1 au-delà (le niveau 0 couvre la distance de vue ; le niveau le plus grossier reste de 256 m) ».
- **§8.3** : « borné par `chunk_radius_m` (**4 160** m par défaut) ».

## Étape 5 : dictionnaire zstd et niveau de compression (2026-11-29)
Mesure : `netbench dict <monde>`. 1 500 colonnes tirées sur tout le monde (graine fixe) pour l'entraînement, 1 600 autres pour la mesure (moitié sur le monde, moitié à moins de 2 048 m de la forêt de départ), chacune en colonne complète et en colonnes lointaines de 4 et de 8 m. Octets compressés par colonne, et écart au réglage d'alors (niveau 3, sans dictionnaire) ; temps de compression et de décompression moyens d'un lot, sur un fil :

| Réglage | Niveau | Complète | Lointaine 4 m | Lointaine 8 m | Compression | Décompression |
|---|---|---|---|---|---|---|
| Sans dictionnaire | 3 | 1 869 o | 230 o | 140 o | 13 µs | 4 µs |
| Sans dictionnaire | 9 | −5 % | −1 % | 0 % | 45 µs | 4 µs |
| Sans dictionnaire | 19 | −12 % | −4 % | −3 % | 316 µs | 5 µs |
| Un dictionnaire de 64 Kio | 3 | −2 % | −8 % | −9 % | 12 µs | 3 µs |
| Un dictionnaire de 64 Kio | 19 | −13 % | −13 % | −13 % | 264 µs | 4 µs |
| Deux dictionnaires (complètes, lointaines) | 3 | −2 % | −11 % | −14 % | 12 µs | 3 µs |
| Deux dictionnaires (complètes, lointaines) | 19 | −14 % | −18 % | −18 % | 274 µs | 4 µs |

(Lots avant zstd : 5 802 o pour une colonne complète, 428 et 183 o pour les lointaines. Un dictionnaire de 32 ou 110 Kio fait à 1 % près comme 64 Kio.)

Lecture :
- **Le dictionnaire gagne bien moins que prévu** (30 à 50 % attendus) : le codec v2 (palette et plages en varints) laisse déjà peu de redondance. Il gagne 2 % sur les colonnes complètes, qui font les trois quarts des octets, et 8 à 14 % sur les lointaines.
- **Le niveau 19 donne l'essentiel sans rien changer au protocole** : −12 % sur les colonnes complètes, le même décodeur, la même mémoire ; la compression coûte environ 0,5 ms de plus par colonne complète (5,8 → 6,3 ms de construction sur un fil, +9 %), payée une fois grâce au cache du serveur.
- Retenu : **niveau 19, sans dictionnaire**. En forêt à 2 048 m (netbot, budget de 1 Mio/s) : 13,2 → 11,8 Mo (colonnes complètes 3 194 → 2 796 o, lointaines 282 → 270 o), remplissage 13,1 → 12,0 s.
- Les deux dictionnaires ajouteraient environ 0,4 Mo de gain sur ces 11,8 Mo, pour deux dictionnaires à envoyer, à versionner par `generator_version` et à garder dans le cache du client : laissés de côté, à reprendre si les colonnes lointaines deviennent la plus grosse part des octets (vue de 4 096 m : 7 Mo de lointaines sur 22).

### Modification de la spec (validée par l'auteur le 2026-11-29, appliquée)
- **§8.3**, 3ᵉ point : « Les chunks voyagent par lots compressés en zstd (**niveau 19**) ».

## Étape 6 : cache disque des colonnes chez le client, colonnes non renvoyées (2026-11-29)
Protocole 20. Choix validés par l'auteur avant le travail : une version par colonne, un plafond de 2 Go.

### Ce qui change
- **Version d'une colonne** : la plus grande, sur ses 3 × 3 colonnes, du numéro de la dernière édition de chaque colonne (`DeltaStore::column_lsn`, 0 si jamais éditée), au lieu du numéro de sa région de 800 m. Une édition ne change donc plus que 9 colonnes, au lieu des 625 de sa région (et de ses voisines pour les lointaines). Après un redémarrage, une colonne éditée reprend le numéro de son fichier de région : jamais moins que sa vraie dernière édition, au pire un renvoi de trop. Les fichiers ne changent pas.
- **Identifiant du cache** (`ServerHello.column_cache`) : empreinte d'un identifiant aléatoire tiré une fois par dossier d'éditions (`deltas/history-id`), de la version du protocole et de la table des blocs. Un historique neuf ne reprend jamais les versions d'un ancien.
- **Annonce** : à la connexion, le client annonce ce que son disque tient autour du point d'apparition (`ClientMsg::Have`, 8 192 colonnes par message, le dernier avec `done`), puis, à chaque changement de paquet du joueur, les paquets nouveaux à portée. Le serveur attend la fin de l'annonce (3 s au plus) avant d'envoyer.
- **Réponse** : arrivé sur une colonne dans son ordre d'envoi, si le client la tient au même niveau et à la même version, le serveur l'abonne, lit la version après l'abonnement, et ne l'envoie pas : il la cite dans `ServerMsg::Kept` (regroupés par passage, avec le numéro d'envoi), sans la générer. Il retient aussi ce qu'il envoie à un client qui garde ses colonnes : une colonne quittée puis retrouvée dans la même connexion n'est pas renvoyée. Une colonne absente du disque ou abîmée est redemandée (`Resend`, désormais aussi pour les lointaines).
- **Disque du client** (`nascio_client::disk`) : `client-cache/g<version>-<empreinte>/columns-<identifiant>/`, paquets de 25 × 25 colonnes (800 m, un fichier `p<x>_<z>.bin` chacun) où chaque colonne reçue s'ajoute telle qu'elle est arrivée (compressée), avec sa version et une somme de contrôle. Un paquet est réécrit quand ses anciennes copies pèsent plus que les vivantes ; au-delà du plafond (`column_cache_mb` dans `client-settings.toml`, 2 048 Mo), les paquets les plus loin du joueur sont supprimés. Un verrou de fichier réserve le dossier à un client : un second client lancé du même endroit se passe du cache.

### Mesures (`netbot --cache`, serveur local, forêt de l'étape 0, budget de 1 Mio/s)

| Cas | Octets de colonnes reçus | Remplissage | Colonnes générées par le serveur |
|---|---|---|---|
| 2 048 m, première connexion | 11,8 Mo | 12,1 s | 13 673 |
| 2 048 m, seconde connexion | 0 | 0,4 s | 0 (13 673 citées) |
| 2 048 m, serveur redémarré à froid, client au cache plein | 0 | 0,4 s | 0 (4 pour poser le joueur) |
| 4 096 m, première connexion | 17,6 Mo | 27,9 s | 51 433 |
| 4 096 m, seconde connexion | 0 | 0,7 s | 0 |

- L'annonce lit 9 à 104 paquets en 0,04 à 0,06 s ; le cache pèse 12 Mo à 2 048 m et 18 Mo à 4 096 m. Les messages `Kept` coûtent environ 12 octets par colonne (0,6 Mo pour la vue de 4 096 m), hors des octets de colonnes ci-dessus.
- Le remplissage n'est plus limité ni par le budget ni par la génération, mais par la lecture du disque et le décodage chez le client (netbot ne maille pas : dans le visualiseur, c'est le maillage qui limitera).
- Test de bout en bout `crates/server/tests/disk_cache.rs` : après une édition au bord des colonnes complètes, une seconde connexion ne reçoit que les 4 colonnes complètes que l'édition a atteintes. Les 5 lointaines atteintes étaient déjà arrivées à leur nouvelle version au premier client, qui les avait gardées. Toutes les autres sont citées, et l'édition est bien là.

### Ce qui reste (L16 révisée)
- Une édition renvoie ses 3 × 3 colonnes, même si seule la sienne a changé de blocs (la plage de chunks d'une voisine peut changer).
- Une sauvegarde du dossier `deltas/` restaurée garde son identifiant, alors que ses numéros d'édition reprennent plus bas : un client pourrait garder une colonne périmée. Pour l'éviter, supprimer `deltas/history-id` en restaurant.
- Un second client lancé depuis le même dossier n'a pas de cache de colonnes.

### Modification de la spec (validée par l'auteur le 2026-11-30, appliquée)
- Remplacer « Une colonne porte une version : le LSN de sa région (§5) lu avant ses chunks. » par : « Une colonne, complète ou lointaine, porte une version : le plus grand, sur ses 3 × 3 colonnes, du numéro de la dernière édition de chaque colonne (0 si jamais éditée ; après un redémarrage, le numéro du fichier de sa région pour une colonne éditée), lu avant ses chunks. »
- Dans « **Colonne lointaine** », supprimer « Sa version est le plus grand LSN des régions de ses 3 × 3 colonnes. »
- Remplacer « Le client pourra garder aussi les colonnes reçues dans ce cache disque, indexées par la position et la version (à venir). » par : « **Colonnes en cache** (protocole 20) : `ServerHello.column_cache` nomme le cache (empreinte de l'identifiant aléatoire de l'historique des éditions, de la version du protocole et de la table des blocs). Le client garde les colonnes reçues, complètes et lointaines, dans `columns-<nom>/`, par paquets de 25 × 25 colonnes, au plus `column_cache_mb` (2 048 Mo), les paquets les plus éloignés supprimés d'abord. Il annonce celles qu'il tient (`Have`) à la connexion, puis en avançant ; le serveur commence à envoyer après l'annonce (3 s au plus). Une colonne que le client tient au niveau et à la version où elle serait envoyée ne l'est pas : le serveur la cite (`Kept`, avec son numéro d'envoi), et le client la lit sur son disque, ou la redemande (`Resend`) s'il ne l'a plus. »

## Étape 7 : cache disque du serveur, cache compté en octets, génération anticipée (2026-11-30)
Interne au serveur : le protocole ne change pas.

### Ce qui change
- **Cache disque** (`disk_cache_mb`, 8 192 Mo par défaut, 0 pour s'en passer) : chaque colonne construite, complète ou lointaine, est gardée sur le disque avec sa version, dans `<data>/column-cache/<identifiant>/`, en paquets de 25 × 25 colonnes. L'identifiant est celui du cache des clients (générateur, protocole, table des blocs, historique des éditions) : un autre générateur repart d'un cache vide, et le serveur supprime les anciens dossiers. Une colonne demandée et absente de la mémoire est lue sur le disque si sa version n'a pas changé, sinon construite. Une colonne construite n'est écrite que si sa version n'a pas bougé pendant sa lecture. Au-delà du plafond, les paquets les moins récemment utilisés sont supprimés. Le stockage est celui du client, déplacé dans `nascio_protocol::store`.
- **Cache mémoire en octets** : un seul cache pour les colonnes complètes et lointaines, `cache_mb_per_player` (32 Mo, environ une vue de 4 096 m) par joueur en ligne, entre `cache_mb` (256 Mo) et `cache_max_mb` (4 096 Mo) ; les moins récemment utilisées partent d'abord. Il remplace `cache_columns` et `cache_far_columns`, comptés en colonnes. Une édition retire maintenant de la mémoire ses 3 × 3 colonnes complètes aussi, comme leur version change.
- **Génération anticipée** (`prefetch.rs`), seulement quand aucun joueur n'attend une colonne, sur la moitié des fils au plus : au démarrage, les colonnes à moins de `prefetch_spawn_m` (1 024 m) des sites d'apparition, vers le disque ; chaque seconde, pour un joueur plus rapide que `prefetch_speed` (8 m/s), les colonnes complètes autour de sa position dans `prefetch_ahead_s` (8 s) qui ne sont pas encore dans son anneau complet, vers la mémoire.

### Mesures (`netbot`, serveur local, forêt de l'étape 0, 2 048 m, sans budget : la génération limite)

| Cas | Remplissage | Colonnes générées | Temps de fil |
|---|---|---|---|
| Avant l'étape, démarrage à froid | 8,2 s | 13 673 | 80 s |
| Avant l'étape, après un redémarrage | 8,2 s | 13 673 | 80 s |
| Avec le cache disque, à froid | 8,8 s | 13 673 | 86 s |
| Avec le cache disque, après un redémarrage | **0,5 s** | **0** | 1,2 s (lectures) |
| Génération anticipée finie (20 s après le démarrage), première arrivée | 4,7 s | 10 464 (lointaines) | 80 s |

- Le cache disque pèse 12 Mo pour ce disque de 2 048 m (33 paquets). Les écritures coûtent environ 7 % au premier passage (un seul verrou pour le disque).
- Le cache mémoire tient 12 Mo des 268 Mo permis pour un joueur. La mémoire du serveur reste à 0,66 Go (la plus grosse part est le terrain).
- La génération anticipée ne couvre que les colonnes complètes (1 024 m) autour du point fixe de la mesure ; avec les 10 sites d'un vrai monde, environ 32 000 colonnes et quelques minutes en arrière-plan, une seule fois grâce au disque. L'anticipation devant les joueurs rapides n'est pas mesurée (aucun bot ne vole).
- Tests : `crates/server/tests/server_cache.rs` (après un redémarrage, seules les 9 colonnes autour d'une édition sont reconstruites ; autour d'un site, aucune colonne n'est construite pour le premier joueur), tests unitaires du cache en octets et du stockage.

### Modification de la spec (validée par l'auteur le 2026-11-30, appliquée)
- 3ᵉ point : remplacer « l'unité de cache du serveur est la colonne de chunks encodée et compressée, faite une fois et partagée entre les clients, invalidée par une édition. » par : « l'unité de cache du serveur est la colonne encodée et compressée, complète ou lointaine, faite une fois et partagée entre les clients, invalidée par une édition (la colonne et ses 8 voisines). Cache en mémoire compté en octets (`cache_mb_per_player` par joueur en ligne, entre `cache_mb` et `cache_max_mb`) ; derrière lui, un cache disque (`disk_cache_mb`) des colonnes par version, qui survit aux redémarrages. Les colonnes autour des sites d'apparition (`prefetch_spawn_m`) et devant les joueurs rapides sont construites à l'avance quand aucun joueur n'attend. »
- « **Colonne lointaine** » : supprimer « Cache à part (`cache_far_columns`). »

## Étape 8 : tracé indirect multiple — mesures avant travail (2026-11-30)
Vol `bench/profile-forest-4096.toml` (local, forêt, vue de 4 096 m, plein écran 1080p, portable RTX 3050 de 4 Go).

### Le tracé indirect multiple n'apporterait presque rien
- **Bevy 0.20 dessine déjà en indirect** : le prétraitement GPU est actif (`gpu_preprocess`), et les chunks partagent trois matériaux (opaque, feuillage, eau) et les mêmes blocs de sommets, ce qui permet à Bevy de les regrouper.
- **Le dessin ne coûte presque rien au CPU** (trace) : environ 1,3 ms par image pour préparer les passes 3D sur le fil de rendu, 0,12 ms d'encodage. Le fil de rendu attend la présentation environ 20 ms par image : l'image est limitée par le GPU.

### Ce qui coûte : les ombres de la géométrie pleine résolution
Les passes d'ombre ne sont pas chronométrées par Bevy : le « GPU » du banc (15 ms) ne les compte pas.

| Réglage (vue de 4 096 m) | Image, ms (moyenne ; p95) | GPU chronométré, ms | Quads |
|---|---|---|---|
| Actuel (ombres jusqu'à 1 200 m, niveaux de détail au tiers et aux deux tiers de la vue : pleine résolution jusqu'à 1 365 m) | 35,1 ; 39,0 | 15,1 | 23,1 M |
| Ombres réduites à 16 m | 18,2 ; 28,9 | 14,9 | 23,1 M |
| Pas d'ombre projetée au-delà de 1 456 m (essai) | 33,8 ; 38,1 | 15,2 | 23,1 M |
| Niveaux de détail de la vue de 2 048 m (cellules de 2 dès 682 m, de 4 dès 1 365 m) | 22,5 ; 27,5 | 11,6 | 9,0 M |
| Niveaux de détail fixes (256 et 512 m) | 14,3 ; 31,2 | 8,2 | 3,6 M |
| Niveaux de détail fixes, ombres à 16 m | 13,5 ; 32,3 | 7,5 | 3,6 M |

- **Environ 17 ms par image vont aux ombres**, et presque tout vient de la géométrie à moins de 1 200 m : couper les projeteurs lointains ne gagne qu'environ 1,3 ms.
- **La cause est la règle des niveaux de détail à grande vue** : au tiers et aux deux tiers de la vue, la pleine résolution va jusqu'à 1 365 m à 4 096 m de vue, au lieu de 682 m à 2 048 m. Les ombres (jusqu'à 1 200 m) et la passe principale dessinent alors 23 M de quads.
- Avec des niveaux de détail fixes, les ombres ne coûtent plus que 0,8 ms. Le p95 reste haut (31 ms) : ce sont les à-coups du fil principal (passages complets sur 51 000 colonnes, L24).
- En réseau, le serveur n'envoie des colonnes complètes que jusqu'à 1 024 m : la pleine résolution y est donc déjà bornée, et ces chiffres concernent surtout le vol local. Pas encore mesuré en réseau.
- Un premier passage de ce vol s'est arrêté sur un manque de mémoire vidéo (`OutOfMemory` à l'allocation d'un tampon de sommets) ; le second a tourné avec un pic de 2,9 Go sur les 4 Go de la carte. La marge est faible à 4 096 m en vol local.

### Choix à faire (auteur)
L'étape 8 telle que prévue ne servirait à rien. Pistes à la place : borner la règle des niveaux de détail à grande vue (par exemple la pleine résolution jamais au-delà de 682 ou 1 024 m), ou des ombres moins chères (distance des ombres plus courte à grande vue, feuillage sans ombre au loin).

### Choix de l'auteur et résultat (2026-11-30)
Décisions : pleine résolution plafonnée à 512 m quelle que soit la vue (`curvature::FULL_DETAIL_MAX_M` ; les cellules de 4 suivent toujours les deux tiers de la vue) ; distance des ombres au plus 1 024 m (1 200 avant) ; distance de transparence au plus 1 024 m, ou 512 m si c'est plus économe. Même vol (`profile-forest-4096.toml`, 4 096 m local) et vol de 2 048 m (`profile-forest.toml`) :

| Réglage | Image, ms (moyenne ; p95) | GPU chronométré, ms | Quads |
|---|---|---|---|
| 4 096 m, avant | 35,1 ; 39,0 | 15,1 | 23,1 M |
| 4 096 m, après (transparence par défaut, 128 m) | **19,6 ; 29,7** | 10,8 | 9,8 M |
| 4 096 m, après, transparence à 512 m | 30,4 ; 33,9 | 14,9 | 13,6 M |
| 4 096 m, après, transparence à 1 024 m | 30,7 ; 33,5 | 15,1 | 13,7 M |
| 2 048 m, après (transparence 128 m) | 17,1 ; 19,7 | 9,5 | 6,0 M |

- La transparence coûte autant à 1 024 m qu'à 512 m : le feuillage ajouré n'existe que dans les chunks en pleine résolution, qui s'arrêtent à 512 m. Le curseur s'arrête donc à 512 m (`settings::TRANSPARENCY_MAX`). La pousser de 128 à 512 m coûte environ 11 ms par image sur ce portable (L17 : surtout les ombres du feuillage ajouré).
- Le p95 de 4 096 m reste à 30 ms : les passages complets du fil principal (L24).

## Étape 9 : revue du budget par client — mesures (2026-11-30)
`client_budget_bytes_per_s` vaut 1 Mio/s depuis le 2026-11-28. Hypothèses de travail du serveur (`roadmap-serveur.md`, non confirmées) : sortie de 1 Gbit/s (100 Mbit/s garantis), 500 joueurs.

### Remplissage d'un client neuf selon le budget
`netbot`, client sans cache, serveur au cache disque plein (la génération ne limite pas), forêt, vue de 2 048 m (11,8 Mo de colonnes) :

| Budget | Remplissage | 10 % | 50 % | 90 % |
|---|---|---|---|---|
| 256 Kio/s | 43,9 s | 1,1 s | 6,9 s | 29,9 s |
| 512 Kio/s | 21,5 s | 0,1 s | 3,0 s | 14,4 s |
| 1 Mio/s (actuel) | 10,3 s | 0,1 s | 1,1 s | 6,8 s |
| 2 Mio/s | 4,7 s | 0,1 s | 0,3 s | 2,9 s |
| 4 Mio/s | 1,9 s | 0,1 s | 0,2 s | 1,0 s |

- Le remplissage suit exactement le budget. Le sol proche (colonnes complètes à moins de 128 m) arrive en premier quel que soit le budget.
- À 4 096 m (17,6 Mo), compter environ 16 s à 1 Mio/s et 8 s à 2 Mio/s.
- Un client qui revient au même endroit ne reçoit presque rien (étape 6) : le budget ne compte que pour les lieux nouveaux.

### Débit nécessaire en se déplaçant (estimation)
À partir de la densité des anneaux en forêt (le biome le plus lourd) : colonnes complètes 2,73 o/m², cellules de 4 m 0,26 o/m², de 8 m 0,15 o/m². En ligne droite, chaque limite d'anneau de rayon R balaie 2R mètres carrés par mètre parcouru : environ 7,2 Ko par mètre à 2 048 m de vue (dont 5,6 pour les colonnes qui deviennent complètes), 9 Ko par mètre à 4 096 m.

| Déplacement | Vue de 2 048 m | Vue de 4 096 m |
|---|---|---|
| Marche (4,3 m/s) | 31 Ko/s | 39 Ko/s |
| Course (5,6 m/s) | 40 Ko/s | 50 Ko/s |
| Vol du client (20 m/s) | 144 Ko/s | 180 Ko/s |
| Vol au maximum du serveur (120 m/s) | 0,86 Mo/s | 1,08 Mo/s |

Le budget de 1 Mio/s ne limite donc qu'à l'arrivée sur un lieu nouveau et en vol très rapide.

### Le serveur entier
- 500 joueurs qui marchent : environ 20 Mo/s (160 Mbit/s) de colonnes, plus les entités ; au-delà des 100 Mbit/s garantis, sous le 1 Gbit/s.
- Des arrivées simultanées : chacune prend jusqu'au budget entier. 100 Mbit/s (12,5 Mo/s) ne portent qu'une douzaine de remplissages à 1 Mio/s à la fois. Rien aujourd'hui ne borne la sortie totale du serveur : au-delà de la capacité du lien, c'est le contrôle de congestion de QUIC qui ralentit chaque connexion, sans ordre de priorité entre les joueurs.
- La capacité du lien d'un client est déjà prise en compte : le serveur n'a que 16 colonnes en vol par client (`columns_in_flight`) et attend leur envoi, donc un lien lent ralentit le flux de lui-même (non mesuré : la boucle locale n'a pas de limite).

### Choix à faire (auteur)
1. Garder 1 Mio/s par client et ajouter une **sortie totale du serveur** (`server_budget_bytes_per_s`) partagée équitablement entre les clients qui ont des colonnes en attente (recommandé).
2. La même chose avec **2 Mio/s par client** (remplissage de 2 048 m en 4,7 s).
3. Baisser à 512 Kio/s : remplissage deux fois plus long, sans gain en marche.
4. Ne rien changer.

Décision de l'auteur (2026-11-30) : garder 1 Mio/s pour le moment.

## Chargement dans la direction du joueur — mesures (2026-11-30)

Demande de l'auteur pendant les vérifications : charger d'abord devant le joueur. Mesures avec `netbot` sur le monde `out/m2/world-42`, à la forêt (58 200, 38 600), avec un rayon de 2 112 m et un budget de 1 Mio/s. Le serveur part à froid, sans cache ni génération anticipée. On compare `[ahead] weight = 0` (l'ordre d'avant) et `weight = 1`.

| Mesure | Poids 0 | Poids 1 |
|---|---|---|
| Arrivée, regard fixe : 50 % du quart de vue regardé (3 464 colonnes à 45° du regard) | 3,1 s | 1,4 s |
| Arrivée : 90 % de ce quart | 8,6 s | 6,1 s |
| Arrivée : 100 % de ce quart | 12,1 s | 8,5 s |
| Arrivée : toutes les colonnes | 12,1 s | 12,1 s |
| Vol droit à 60 m/s (`--fly 60`) : attente moyenne d'une colonne complète entrée devant (0–30°) | 0,27 s | 0,26 s |
| Vol droit à 120 m/s : même mesure | 0,26 s | 0,26 s |

En vol droit, même à 120 m/s, le serveur ne prend pas de retard. Il envoie chaque colonne dans le quart de seconde qui suit son entrée dans la portée, quel que soit son angle, et l'ordre n'y change rien. L'ordre compte quand une file attend : à l'arrivée, après une téléportation ou un agrandissement de la vue, et côté client quand le maillage a du retard.

Les tuiles d'horizon ne sont pas ordonnées : un nouvel horizon ne s'affiche qu'une fois toutes ses tuiles reçues, donc leur ordre ne change pas le moment où il apparaît.

