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
