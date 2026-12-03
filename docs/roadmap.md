# Feuille de route — Phase « Monde »

Chaque jalon se termine par une revue avec l'auteur. On ne passe pas au jalon suivant sans validation.

## M0 — Fondations
- Workspace Cargo (`core`, `worldgen`, `voxel`, `viewer`), `.gitignore` (`target/`, `out/`), formatage et clippy.
- CI GitHub Actions : fmt, clippy et tests sous Windows et Linux.
- `nascio-core` :
  - `torus` : wrap, delta, distance, versions i32 et f64 ;
  - coordonnées de bloc et de chunk ;
  - temps du jeu ;
  - astronomie (φ, λ, δ, δ_eff, e, e_vis, azimut, Q).
- Tests :
  - propriétés sur la couture ;
  - continuité de `e` et de `e_vis` à travers la couture ;
  - garanties de la bande crépusculaire (§2.5).

**Validation** : `cargo test` passe au vert ; un petit CLI ou un test affiche les courbes de hauteur du soleil sur 24 h pour plusieurs valeurs de s.

## M1 — Tectonique et visualiseur 2D
- Tectonique (§4.1), points chauds compris, à pleine et à basse résolution.
- Export des couches en `.bin` et en PNG.
- Visualiseur, mode Carte : sélection de couche, répétition périodique, graticule, infobulle.
- Test de déterminisme (même graine, même hachage).

**Validation** : plusieurs graines donnent des continents variés, des chaînes de montagnes aux collisions, des dorsales, des fosses, des archipels de points chauds, et une couture invisible.

## M2 — Premier terrain 3D et horizon
- Registre de blocs minimal (`u16`, couleurs provisoires) et `generate_chunk` pure et déterministe. L'altitude vient de la bicubique périodique de la grille tectonique de 160 m (provisoire jusqu'à M3), plus un bruit de détail périodique selon le contexte. Colonne simple : herbe, terre, pierre, sable, eau jusqu'à y = 0. L'interface `generate ⊕ delta` est déclarée, sans implémentation.
- Visualiseur, mode 3D :
  - caméra libre (5 m/s à 2 km/s) et téléportation ;
  - génération asynchrone, maillage glouton, rendu relatif à la caméra, éclairage simple ;
  - affichage de la position, de φ, λ et s ;
  - distance de vue de 512 m par défaut.
- Horizon : niveaux de détail en maillage de hauteurs au-delà des chunks, sur plusieurs dizaines de km.
- Compteur des temps CPU et GPU par image, et mode benchmark scripté.

**Validation** :
- on traverse les coutures est-ouest et nord-sud sans artefact, ni dans les chunks ni dans l'horizon ;
- aucune couture visible entre les chunks et l'horizon ;
- 60 i/s en 1080p, réglages maximum, sur le portable de référence (benchmark).

**Mesure de performance (2026-11-15)** : critère atteint sur le portable de référence (RTX 3050 Mobile, Linux) avec `bench/default.toml`. Sur 32 545 images, la moyenne est de 3,84 ms (260 i/s), le p95 de 5,92 ms, le p99 de 7,16 ms et le 1 % low de 116 i/s. Seules 2 images dépassent 16,7 ms (max 25,9 ms). La traversée à 2 km/s est limitée par le CPU (chargement des chunks, GPU sous 1 ms). Le passage le long de la haute chaîne est la phase la plus lourde pour le GPU (3,7 ms en moyenne).

## M3 — Érosion et hydrographie
- Érosion de type stream power sur la grille de 32 m, priority-flood, lacs, première ébauche de rivières.

**Validation** : les vallées et les bassins versants sont crédibles, et les rivières atteignent la mer ou un lac.

**Notes issues de M1** :
- la ligne de lacs en pointillés de la graine 7 (chenal de rift dans le grand continent) : à transformer en vrais lacs ou en vallée avec l'hydrologie ;
- la tranche −200..0 m presque vide dans l'histogramme hypsométrique : le plateau, très étroit (1,2 km en 1/5), et le premier anneau du talus laissent un creux ; à reprendre avec l'érosion et la sédimentation côtière.

**Réalisé (2026-11-16, à valider en revue)** :
- grille fine de 32 m (3 125², ou 625² en 1/5) : suréchantillonnage bicubique, bruit de détail selon la rugosité, rifts en graben continu ;
- précipitations provisoires (zonales, orographiques le long des vents zonaux, bande polaire) ;
- 1 Ma d'érosion : stream power implicite, diffusion de Roering, cônes de sédiments côtiers ;
- lacs (dépressions d'au moins 2 m et 20 000 m²), directions D8, débits, bassins par exutoire, rivières (débit ≥ 0,1 m³/s, ordre de Strahler) ;
- chunks et horizon sur la grille érodée, avec l'eau des lacs ;
- graines 42, 7, 1234 et 2026 : génération complète en pleine résolution en 48 à 60 s (érosion 41 à 53 s), 70 à 115 lacs par monde, terre abaissée de 37 à 68 m en moyenne ;
- ligne de lacs de la graine 7 : devenue une vallée de graben avec des lacs ; creux −200..0 m : comblé par les cônes de dépôt (voir `hypsometry.png`).
- benchmark `bench/default.toml` sur la graine 42 érodée (RTX 5060, Windows) : p95 de 4,29 ms, moyenne de 2,96 ms (338 i/s), 1 % low à 144 i/s ; aucune régression par rapport à M2. À refaire sur le portable de référence.

## M4 — Climat, saisons, biomes, ciel
- Climat (§4.3) avec stockage en harmoniques, hydrologie finale (§4.4), biomes (§4.5).
- Chunks générés jusqu'au Moho (pierre générique), puis magme du manteau ; la vraie colonne de roches vient en M5.
- Visualiseur : couches climatiques animées selon la date, superposition jour/nuit.
- Ciel 3D : course du soleil, crépuscule et couvert nuageux de la couture, anneau d'aurores, Lune et étoiles, neige saisonnière en surface.

**Validation** : des cartes de température et de pluie plausibles en janvier et en juillet, des déserts subtropicaux, des forêts équatoriales, une sécheresse visible à l'abri des montagnes, une bande polaire sombre sans saut du soleil.

**Réalisé (2026-11-16, à valider en revue)** :
- revue de M3 : soulèvement tectonique pendant l'érosion, tiré des vitesses de convergence (sutures soudées comprises) ;
- climat sur la grille de 160 m (24 pas par an, harmoniques) : température (profil calé, inertie terre/mer, continentalité, gradient vertical, courants), vents à trois cellules suivant `δ_eff`, humidité advectée et pluies orographiques, ZCIT et ceintures sèches, nuages, neige au sol, bande polaire climatique (pluies fortes, neige permanente) ; amplitude diurne ;
- hydrologie finale avec les pluies du climat (largeur et profondeur des rivières) ; biomes Köppen sur la grille de 32 m (14 codes) ;
- chunks jusqu'au Moho (pierre générique), magma dessous ;
- côtes en escalier de 160 m corrigées (distorsion de domaine) ;
- visualiseur : cartes climatiques animées selon la date, jour/nuit par pixel ; en 3D, soleil calculé par pixel, ombres dans le shader courbé, dôme du ciel, Lune et ses phases, étoiles réelles, aurores, couvert polaire, neige saisonnière ; `R_vis` = 200 km ;
- graines 42, 7, 1234 et 2026 : génération complète en 61 à 73 s (climat 7,5 s) ; benchmark : p95 6,22 ms avec les ombres, 4,43 ms sans (M3 : 4,29 ms).

**Retouches après la revue de M4 (2026-11-16)** :
- relief marin : abysse à −1 800 m, fosses à −2 500 m, talus de 5 km sur toutes les marges, pente du fond bornée à 0,35 et pente côtière à terre bornée à 0,8 (plus de parois ni de murs de cônes) ; écart à l'hypsométrie terrestre consigné au §3 ;
- continentalité sur 20 km avec une saison amortie en mer ; soulèvement maximal de 0,5 mm/an ;
- rendu : neige sur les faces verticales et limite des neiges par l'altitude fine, étoiles du BSC5 jusqu'à la magnitude 6,5 (curseur, 5 par défaut), Lune texturée (NASA SVS), FOV de 42°, minimap, point d'apparition choisi sur la carte, vsync, horloge locale et d'origine, distance des chunks de 1 024 m par défaut ;
- graines 42, 7 et 1234 : génération en 80 à 93 s ; benchmark sur la graine 42 : moyenne 3,52 ms, p95 4,78 ms (M4 : 3,72 et 6,22 ms).

**Atmosphère et pluies par saturation (2026-11-16)** :
- pression atmosphérique selon le profil terrestre comprimé ×2, nulle à 50 km (472 hPa à 3 km) ; gradient thermique conservé à −6,5 °C/km ;
- humidité de l'air (rapport de mélange) advectée et exportée ; pluies par condensation au-delà de la saturation `w_s(T, P)` ;
- profil thermique réchauffé vers 45–60° : juillet de 14 à 17 °C sur les côtes, mer libre jusqu'à 55° ;
- plateformes de dépôt en pente depuis la côte : de −1 m au rivage jusqu'à −20 m environ à 1 km ;
- HUD 3D : température, humidité relative et pression à la caméra, sous l'horloge ;
- graines 42, 7, 1234 et 2026 : génération en 87 à 136 s (`generator_version` 8) ; benchmark sur la graine 42 : moyenne 3,49 ms, p95 4,77 ms (sans changement).

## M5 — Géologie et sous-sol
- Colonne géologique (§4.6), Moho variable, température en profondeur, magme mortel, gisements par contexte.
- Visualiseur : coupe verticale (2D) et couche des « gisements ».

**Validation** : une coupe à travers une zone de subduction et à travers un orogène montre les bonnes roches, la bonne profondeur du Moho et les bons gisements.

## M6 — Finition du générateur de chunks
- Biomes et climat dans les chunks (sol, végétation provisoire, neige, glace), eau des rivières et des lacs.
- Préparation pour le serveur : implémentation du stockage des deltas (`generate ⊕ delta`), mesures de performance (chunks par seconde).

**Plan validé (2026-11-17)**. Une étape à la fois ; à la fin de chaque étape, un court rapport, puis l'auteur vérifie dans le visualiseur. Les vérifications approfondies se font à la fin du jalon et à l'audit.
1. **Sol selon le biome** — fait. L'herbe est un seul bloc partout : sa couleur varie selon le climat, avec des transitions en dégradé (même une fois texturée).
2. **Neige et glace permanentes** — fait : bloc `ice` (teinté de bleu) pour les glaciers et la banquise (mer et lacs) ; bloc `snow` (blanc) pour la neige permanente ; une **surcouche de neige** fine qui peut s'accumuler (à la manière de Minecraft). La neige saisonnière reste un effet de rendu jusqu'à la météo.
3. **Eau des rivières** — fait : tracé lissé le long de `flow_direction` (distances par `torus::delta`), chenal creusé (largeur et profondeur des couches), surface de l'eau qui ne remonte jamais vers l'aval, paliers sur les fortes pentes, raccord avec les lacs et la mer. De l'eau à partir d'environ 1,5 m de large ; vers l'aval, un ruisseau garde au moins la plus petite largeur atteinte jusqu'à son lac ou à la mer. Mêmes blocs d'eau que la mer, transparents et teintés de bleu, plus sombres et plus opaques avec la profondeur. Pas d'animation ni d'écoulement.
4. **Végétation provisoire** — fait : un seul modèle d'arbre fixe, de type « sapin », quel que soit le biome ; des cactus de 3 blocs dans le désert chaud. Points de départ des troncs procéduraux et déterministes (hachage des coordonnées du monde), densité selon le biome ; un arbre peut déborder sur le chunk voisin. Une liste d'arbres par biome est prévue, à remplir plus tard (étape « Végétation » dédiée).
5. **Stockage des deltas** — fait : `DeltaStore` (blocs modifiés en valeur absolue, structure triée, palette au-delà d'un seuil), fichiers de région dans `world-<seed>/deltas/` avec la version du générateur et l'empreinte du monde ; outil de pose et de destruction dans le visualiseur (futur « god mode »).
6. **Performance** — fait : binaire `chunkbench` (`cargo run -p nascio-tools --release --bin chunkbench -- out/m6/world-42`), génération et maillage sur 1 et N cœurs. Pas de cible fixée. Référence du 2026-11-17 (monde 42 d'échelle 5, grille fine de 160 m ; 61 colonnes/s sur 1 cœur à l'échelle 1 selon l'audit ; 8 sites de 4×4 colonnes, 12 cœurs) : 65 colonnes/s sur 1 cœur, 524 colonnes/s sur 12 (×8) ; par chunk, 4,3 ms de génération et 2,7 ms de maillage, plus 3,6 ms par colonne.
7. **Vérification et clôture** — fait (2026-11-17, à valider en revue) : binaire `topview` (vues de dessus en PNG dans `out/m6/topview/`), captures 3D dans `out/m6/captures/` (rivière, montagne, plaine près du grand lac), `generator_version` inchangée (14), spec (§5, outils de mesure) et décisions à jour. Quatre anomalies relevées, non corrigées (voir `decisions.md`) : limite droite de la banquise, chenal gelé sur la banquise, limite de roche alignée sur un bord de chunk, rivières à un seul bloc d'eau.

## Audit — Revue complète avant la phase « Serveur et réseau »
Audit complet du projet par Fable, à partir des derniers benchmarks du PC Windows (RTX 5060) et du portable Linux de référence (RTX 3050 Mobile). Il couvre :
- le déterminisme et le respect des invariants de `CLAUDE.md` (tore, coordonnées entières, RNG, bruit périodique) ;
- la performance de la génération et du maillage des chunks ;
- l'architecture des crates et le sens des dépendances ;
- la dette des solutions provisoires consignées dans `decisions.md` ;
- le rendu (shaders, éclairage, ciel, horizon).

**Validation** : un rapport priorisé, trié en revue avec l'auteur avant d'ouvrir la phase « Serveur et réseau ».

**Fait (2026-11-17)** : rapport `rapport-audit-M7.md` (0 critique, 6 élevés, 11 moyens, 9 faibles), validé par l'auteur. Tous les constats sont appliqués avant la phase Serveur, en cinq lots, un commit par lot (lot 5 : un commit par sous-lot) :
1. **Déterminisme** — fait et validé (2026-11-17) : empreinte de génération (monde + `[voxel]`), `--dev-override` marqué, `libm` pour le code de génération, hachages de référence (monde au 1/25, 24 chunks), CI Linux et Windows ; `generator_version` 15. Monde de référence d'échelle 1 : `out/m7/world-42` (101 s).
2. **Rivières et anomalies** — fait et validé (2026-11-17) : gabarit de jeu par ordre de Strahler, méandres, vallées sans gorges, embouchures, pas d'eau sous la glace ; banquise tramée ; altération amincie et tramée (cause de l'anomalie c prouvée) ; `generator_version` 16. Vues avant/après dans `out/m7/lot2/`.
3. **Performances** — fait et validé (2026-11-17) : données de roche et bruits par colonne, gauchissement et biome dédoublonnés (sortie identique), pools mesurés et écartés ; table de gradients de Perlin, `generator_version` 17, qui rattrape le coût de libm. Monde d'échelle 1 : 55 → 143 colonnes/s sur 1 cœur, 410 → 1 214 sur 12. Le monde de référence `out/m7/world-42` est régénéré en version 17 (121 s).
4. **Stockage des deltas** — fait et validé (2026-11-17) : régions verrouillées séparément et chargées à la demande, journal en ajout seul compacté dans le fichier de région (format conservé), instantanés par chunk, régions en mémoire bornées, `ColumnCache` borné, tests `proptest` à travers la couture. Une édition coûte 0,007 ms au lieu de 4,6 ms (1 million de blocs modifiés, un lecteur actif).
5. **Constats restants** : 5a crates — fait (2026-11-17, à valider) : crate de lecture `nascio-world` (dont `voxel` dépend seule), outils dans `nascio-tools`, mondes antérieurs à M5 refusés et chemins `Option` retirés du terrain, `torus::delta_chunks`, diviseurs mis en cache ; sortie identique ; 5b maillage — fait (2026-11-17, à valider) : faces trouvées par masques de bits (0,27 ms par chunk au lieu de 2,63, même maillage), chunks uniformes sans tableau, codec palette + plages ; 5c shaders — fait (2026-11-17, à valider ; bancs du portable Linux à refaire) : soleil local sous forme vectorielle (plus d'`atan2` ni de second `asin` par pixel hors de la bande de la couture), atmosphère et soleil en modules WESL partagés (`atmosphere.wesl`, `sun.wesl`) avec un test contre `core::astro`, canal de matériau en UV0 au lieu des étiquettes dans l'alpha ; rendu identique au pixel près hors de la ligne d'eau lointaine, 5d documentation — fait (2026-11-17) : décisions closes ou remplacées signalées (normales de la courbure, relaxation de talus, anomalies de M6), tests du climat, des biomes et des glaciers à l'échelle 1/5 (M11-1), ensemble ordonné pour le trou de l'horizon (F9). Références de `chunkbench` à l'échelle 1 (`out/m7/world-42`, version 17) : 143 colonnes/s sur 1 cœur, 1 214 sur 12 ; maillage 0,27 ms par chunk ; ligne verticale du site polaire (86 592, 0) — corrigée (2026-11-17) : gradin dû au bornage de la bicubique par cellule, remplacé par une bicubique monotone (`generator_version` 18) ; climat de la couture — recalé (2026-11-17) : la banquise pérenne suit l'air, moyenne zonale −18,8 °C pour une cible ≈ −20 °C, test actif (`generator_version` 19).

**Audit clos (2026-11-18)** : tous les constats sont appliqués ou classés (statut et commit de chacun dans `rapport-audit-M7.md`), CI verte sous Linux et Windows (`c960dad`). Références de performance en `generator_version` 19, monde d'échelle 1 `out/m7/world-42` (graine 42), PC Windows (12 cœurs, RTX 5060) :
- `chunkbench` (8 sites de 4×4 colonnes, médiane de trois passes) : 374 colonnes/s sur 1 cœur (1,42 ms par colonne, génération 0,37 ms et maillage 0,28 ms par chunk) ; 2 505 colonnes/s sur 12 cœurs (×6,7). Avant le lot 3 (même monde, version 16) : 55 colonnes/s sur 1 cœur et 410 sur 12 ;
- banc du visualiseur `bench/default.toml` (1920×1080, 25 700 images) : moyenne 3,84 ms (260 i/s), p95 6,07 ms, p99 8,00 ms, 1 % low 97,6 i/s, 4 images au-delà de 16,7 ms ; CPU 2,46 ms, GPU 1,17 ms en moyenne. Une première passe, perturbée par des blocages périodiques extérieurs au banc, donnait la même charge CPU et GPU (2,52 et 1,20 ms) mais un p95 de 16,18 ms : elle est écartée ;
- le portable Linux (RTX 3050 Mobile) sera re-mesuré plus tard, à la demande de l'auteur.

## Végétation
Remplace la végétation provisoire de M6 (un sapin, un cactus). Arbres à **taille réelle** ; deux essences au moins par biome qui porte des arbres. Une étape à la fois ; à la fin de chaque étape, un court rapport, puis l'auteur vérifie. Chaque étape qui change les chunks incrémente `generator_version` et met à jour la spec (§5, végétation) et `decisions.md`.

1. **Espacement des troncs** — fait (2026-11-20 ; `generator_version` 21) : au moins un bloc (deux depuis l'étape 6) entre deux troncs, diagonale comprise. Dans une cellule de côté `c`, un tronc de largeur `w` se place dans `[0, c − 1 − w]` : l'écart avec toute cellule voisine est alors d'au moins un bloc, sans comparer les cellules entre elles (couture comprise). Largeur de tronc de 2 au plus avec `c = 5`. **Validation** : test de propriétés (`proptest`) sur l'écart, couture comprise ; promenade de l'auteur.
2. **Couleur et relief du lointain** — fait (2026-11-20 ; `generator_version` 22 ; outil `cargo run -p nascio-tools --release --example far_ground -- <monde> <dossier>`) : les tuiles d'horizon et le sol lointain (`ground_colors`) tiennent compte des arbres par une **couverture attendue**, calculée sans tirer les arbres : densité du biome × aire moyenne des couronnes de ses essences ÷ aire d'une cellule, nulle là où les arbres ne poussent pas (limite des arbres, pente, sable, gravier, rivières, eau), bornée à 1. La couleur mêle celle du sol et celle des feuillages selon la couverture ; les tuiles restent au niveau du sol (relief de canopée essayé, écarté par l'auteur). **Validation** : passage des chunks aux tuiles sans saut de couleur visible, en forêt dense et en lisière.
3. **Modèles paramétriques et taille variable** — fait et validé (2026-11-20 ; couronne assez pleine pour cacher le tronc, fût nu de 12 %, pointe raccourcie (`apex_share`) ; `generator_version` 24 ; formes `conic` et `column`, les autres viendront avec leurs essences à l'étape 5 ; en forêt, `chunkbench --at 58200,38600 --at 58600,39000 --side 6` : 2 440 → 3 250 octets par colonne, 5 700 → 10 900 quads par colonne, génération des colonnes inchangée ≈ 2,9 ms) : un modèle par forme (conique, ovale, ronde, parasol, plate, palmier, retombante…) et paramètres en TOML (hauteur visée, part du tronc, rayon de couronne, largeur du tronc, blocs) ; modèles construits une fois par essence et par hauteur. Facteur de taille tiré du hachage de la cellule dans [0,7 ; 1,3] (réglable par essence), qui s'applique à la hauteur et à la couronne ; orientation parmi quatre. Portée horizontale (`MAX_RADIUS`) déduite de la table. L'épicéa passe au nouveau format, à taille réelle. Densités par biome recalées sur les couronnes réelles. **Validation** : hauteurs dans ±30 % (test), `chunkbench` et octets par colonne mesurés (la portée des couronnes augmente le nombre de cellules lues par chunk).
4. **Atelier de structures** — fait et validé (2026-11-25 ; `cargo run -p nascio-atelier --release`, captures dans `out/atelier/`, format des structures en spec §5.1) : exécutable de développement autonome `nascio-atelier` (crate `crates/atelier`), éditeur visuel des fichiers TOML des essences et des structures. Parcelle plate de 128 m × 128 m hors du monde (pas de tore), dont une zone libre à côté des rangées (64 m × 48 m, cerclée de gravier), jamais plantée et conservée à la replantation, pour construire des arbres à la main, rendu simple des voxels (textures, découpe, transparence, ciel uni, lumière fixe), vol libre. Panneau egui : liste des essences (ajouter, dupliquer, renommer, supprimer), tous les champs de `Species` avec leurs bornes (paramètre invalide signalé, pas appliqué), replantation immédiate (tailles 0,7 / 1,0 / 1,3, quatre orientations, petit peuplement à densité réelle ; densité et biome réglables), enregistrer et recharger le TOML (`[[voxel.species]]`, relisible par `nascio-voxel`). Édition des blocs (casser, poser, pipette, palette, annuler / rétablir, remplir ou vider une boîte). Structures nommées (boîte, ancrage, rotation d'un quart de tour, « figer » un arbre planté), un fichier TOML texte par structure dans `structures/`, format dans la spec et code du format dans une crate sans Bevy. Blocs nouveaux déclarés dans un `blocks.toml` propre à l'atelier, textures relues à chaud (T). Séances sauvegardées dans `out/atelier/`. Le client du jeu, le serveur et la génération des chunks ne changent pas (`generator_version` reste 24). **Validation** : arbre de l'atelier identique bloc par bloc au modèle du jeu, relecture à l'identique des essences et des structures, rotations, annuler / rétablir, séances, paramètre invalide refusé (tests) ; essai de l'auteur.
5. **Essences** — fait et validé (2026-11-26 ; douze essences, le palétuvier abandonné), une à la fois : proposée par Claude, évaluée et retouchée par l'auteur dans l'atelier. Les arbres restent **paramétriques** (pas de variantes faites main dans le jeu) : l'auteur peut construire un arbre à la main dans la zone libre et l'enregistrer comme structure, que Claude lit pour proposer les paramètres, voire une forme nouvelle, qui le reproduisent. Le tableau des essences par biome est conservé :

   | Biome | Essences |
   |---|---|
   | Forêt boréale | épicéa, pin sylvestre |
   | Toundra (sous la limite des arbres) | épicéa, bouleau |
   | Forêt tempérée | chêne, bouleau |
   | Méditerranéen | pin parasol, olivier |
   | Steppe | chêne, pin sylvestre |
   | Savane | acacia, baobab |
   | Forêt tropicale | fromager, palmier |
   | Mangrove | palmier (palétuvier abandonné le 2026-11-26) |
   | Marais, lac | saule, bouleau |
   | Désert chaud | cactus (inchangé) |

   Ordre de conception (validé le 2026-11-25) : épicéa (fait et validé, forme `tiered`), bouleau (fait et validé, forme `branched`), chêne (fait et validé, forme `spreading`), pin sylvestre (fait et validé, forme `layered`), pin parasol (fait et validé, forme `spreading`), olivier (fait et validé, forme `spreading` avec âges), palmier (fait et validé avant l'acacia, forme `palm`), acacia (fait et validé, forme `spreading`), baobab (fait et validé, forme `spreading`, tronc de 3 blocs), fromager (fait et validé, forme `spreading`, tronc de 2 blocs), saule (fait et validé, forme `spreading` avec rideaux de feuilles) ; le palétuvier est abandonné (2026-11-26).

   **TODO** : textures du pin sylvestre (`pine_log`, `pine_log_end`, `pine_leaves`), du pin parasol (`stone_pine_log`, `stone_pine_log_end`, `stone_pine_leaves`) de l'olivier (`olive_log`, `olive_log_end`, `olive_leaves`) du palmier (`palm_log`, `palm_log_end`, `palm_leaves`) de l'acacia (`acacia_log`, `acacia_log_end`, `acacia_leaves`) du baobab (`baobab_log`, `baobab_log_end`, `baobab_leaves`) du fromager (`kapok_log`, `kapok_log_end`, `kapok_leaves`) et du saule (`willow_log`, `willow_log_end`, `willow_leaves`), non disponibles ; celles du chêne les remplacent (feuilles du bouleau pour le palmier, l'acacia et le saule, écorce de l'épicéa pour le baobab), teintées du vert de l'épicéa, d'un vert-gris pour l'olivier, d'un vert vif pour le palmier, d'un vert-jaune pour l'acacia, d'un vert profond pour le fromager, d'un vert tendre pour le saule (`config/blocks.toml`).

   **TODO** : fromager à reprendre plus tard : contreforts qui montent haut au pied et couronne en plateaux bien séparés (aujourd'hui un petit empattement et un dôme continu, faute de forme dédiée).

   **TODO** : branches plus fines : des blocs plus petits qu'un voxel (comme `snow_layer`, qui fait 1/8 de bloc) pour les branches. Aujourd'hui, une branche fait au moins 1 m de large.

   **TODO** (gameplay) : abattage. Un arbre coupé tombe (chute à 9,8 m/s²). À l'impact, les blocs qui tombent sont détruits et libèrent des items, selon des probabilités propres à chaque type de bloc. Il faut d'abord le système d'items et l'inventaire (TODO suivant).

   **TODO** (gameplay) : système d'items et inventaire plus développé (items lâchés au sol, ramassage, piles, inventaire du joueur).
6. **Intégration au jeu** — fait (2026-11-26 ; `generator_version` 25, protocole 15 ; `chunkbench --at 58200,38600 --at 58600,39000 --side 6` : 3 250 → 2 923 octets par colonne, 10 900 → ≈ 9 870 quads par colonne, génération ≈ 2,8 ms par colonne ; forêt tropicale 1,95 ms par colonne sur un fil) : le jeu lit `config/species.toml`, intégré à la compilation ; l'épicéa ne pousse plus qu'en forêt boréale et en toundra ; les blocs des essences entrent dans `config/blocks.toml`, qui déclare aussi le rendu et les teintes des blocs (L3, L7) ; cellules de 8 m, au moins 2 blocs libres entre deux troncs, place du tronc selon la largeur de son essence ; densités recalées ; les anciens mondes sont régénérés. **Validation** : test de propriétés de l'écart (couture comprise), lointain sans saut de couleur, captures en jeu, essai serveur–client.
7. **Dégradé entre biomes** : la fréquence d'une essence croît progressivement en entrant dans son biome, pour passer d'un type de forêt à l'autre sans limite nette.

**Plus tard** : saisons du feuillage (couleurs d'automne, arbres nus en hiver), avec leur effet sur la couleur du lointain.

## Météo et nuages *(plan validé le 2026-12-01 ; jalon validé le 2026-12-03)*
Spec §4.7. Visuelle uniquement pour cette phase. Systèmes de 10 à 20 km qui vivent 1,5 à 3 jours de jeu ; même météo pour tous les clients.
1. **Spec** : fait (2026-12-01).
2. **Modèle** : crate `nascio-weather`, climat réduit complété (précipitations, vent), table de calibration. Tests :
   - déterminisme, avec un hachage fixé identique sous Windows et Linux ;
   - couture ;
   - continuité dans le temps ;
   - moyennes annuelles de la couverture et des précipitations proches du climat.

   Fait le 2026-12-01 (à valider) : crate `nascio-weather` (ne dépend que de `core`), réglages `[weather]` dans `world.toml`, clé `blake3("nascio-weather" ‖ graine)`, climat réduit complété (protocole 23). Calibration en 1,1 à 1,3 s ; 0,17 µs par point.

3. **Animations** : commande `nascio-tools weather` qui exporte des cartes du monde entier sur quelques jours, en GIF et en planche d'images (PNG) : pression, nuages par étage, précipitations (pluie et neige), sur le relief.

   Fait le 2026-12-01 (à valider ; `verifications.md`) : `weather animate` (GIF, images, planche) et `weather climatology` (moyennes d'un an contre le climat).

4. **Transmission** : clé, réglages, climat complété et calibration dans `WorldSky` (nouvelle version du protocole) ; météo au point dans le HUD (vent, pression, précipitations).

   Fait le 2026-12-02 (à valider ; `verifications.md`) : `WorldSky` porte la clé, les réglages et la calibration (protocole 24, 589 Ko) ; calibration en cache côté serveur ; vol libre calibré à l'ouverture ; HUD : vent, nuages, précipitations, pression modulée. `weather sky` mesure `WorldSky`.

5. **Rendu (a)** : couche nuageuse 2D en altitude, lue dans la météo au point vu, et ombres des nuages au sol. Elle remplace le gris actuel, qui dépend de la seule couverture à la caméra.

   Fait le 2026-12-02 (à valider à l'écran ; `verifications.md`) : carte de la météo du monde (256², recalculée en tâche de fond), couches à 2 000 et 8 000 m dans le dôme, les étoiles et le relief, ombres portées au sol, lumière du ciel grisée au point. Captures dans `out/clouds/` ; coût GPU d'environ 0,7 ms (RTX 5060, 1080p). Corrigé au passage : le vol libre ne gardait pas les couches de précipitations et de vent, et n'avait donc pas de météo (HUD compris) ; `--screenshot` attend désormais au moins 600 images, le temps que Bevy compile le shader du relief.
6. **Rendu (b)** : pluie et neige autour de la caméra, ciel assombri, sol mouillé ; vent de la mer pris dans la météo (L28).

   Fait le 2026-12-02 sur le portable (à valider à l'écran ; `verifications.md`) : particules de pluie et de neige autour de la caméra (ni sous l'eau, ni sous un toit), brume de pluie et rideaux d'averse au loin, lumière et nuages assombris, sol mouillé lu dans une seconde carte (pluie des dernières heures), vent de la mer tiré de la météo ; `[render.precipitation]`, `--rain`, `--snow`, interrupteur « Précipitations ». Banc `bench/rain.toml`. Coût sur la RTX 3050 du portable : 0,6 à 0,8 ms de GPU sous une forte pluie (p95 de 13,5 ms sur le banc), rien par temps sec (L32). Captures dans `out/rain/`.
7. **Rendu (c)** : nuages volumétriques en lancer de rayons à basse résolution, avec reprojection temporelle et réglage de qualité ; la RTX 3050 du portable sert de plancher.

   Fait le 2026-12-03 sur le portable, validé à l'écran le 2026-12-03 : marche des rayons à la moitié de la résolution (densité, lumière et bruit portés de bevy-volumetric-clouds 0.2.0, MIT), base et sommet lus dans une seconde carte de la météo, reprojection temporelle, composition selon la profondeur ; ombres au sol tirées du volume (carte en anneau de 1 024² sur 33 km, une bande sur quatre redessinée par image, couches 2D au-delà) ; pluie sous la base calculée à la caméra, plus de gouttes au-dessus, nuages voilés par la pluie devant eux ; réglage « Qualité des nuages » (Basse : couches 2D ; Moyenne ; Haute), `--cloud-quality`, `cloud_quality` des bancs. Banc `bench/clouds.toml` sur la RTX 3050 du portable : 6,86 ms de GPU en Haute, 5,96 en Moyenne, 5,98 en Basse (les nuages en volume coûtent 0,9 ms de plus que les couches en Haute ; la carte d'ombre 0,14 ms). Limites : L33. Captures dans `out/clouds/` et `out/shadow/`.

**Validation** : sur les animations, des systèmes qui naissent, voyagent vers l'est dans les vents d'ouest et meurent en 1,5 à 3 jours ; des averses l'après-midi sous les tropiques ; des déserts presque toujours dégagés ; une bande polaire toujours couverte ; aucune couture visible. En 3D, des éclaircies et des averses visibles au loin.

## Reste à faire (phase « Monde »)
Les limites détaillées sont dans `docs/limites.md` (numéros L…). Cocher ou retirer une ligne quand elle est faite.
- [x] Banc complet sur le portable Linux (RTX 3050 Mobile), fait le 2026-11-28 (`reports/banc-2026-11.md`) : monde identique sous Linux et Windows, aurores acceptables (L8 levée), trajet de référence à 1 024 m tout juste sous le seuil ; la forêt à 1 024 m épuise les 4 Go de mémoire vidéo (L19).
- [x] Réduire la mémoire vidéo de la géométrie des chunks (L19 levée le 2026-11-28 : sommets compacts, 60 octets par quad au lieu de 248), puis refaire les bancs `forest` sur le portable (L17 mesurée).
- [x] Tenir 60 i/s en forêt à 1 024 m sur le portable (L20 levée le 2026-11-28 : niveaux de détail au-delà du tiers de la vue (256 m au moins), p95 14,1 ms ; réglage « Distance des ombres » ; le tri des faces par direction, essayé, n'aidait pas).
- [x] Distance de vue portée à 2 048 m (2026-11-28, `decisions.md`). Banc `forest` sur le portable (RTX 3050 Laptop, une passe, monde local) : à 1 024 m, p95 12,8 ms, CPU 4,1 ms, GPU 4,7 ms en moyenne, 2,3 M quads, 0,84 Go de mémoire vidéo ; à 2 048 m, p95 20,2 ms (échec du seuil de 60 i/s, 24 % des images au-delà de 16,7 ms), CPU 8,8 ms, GPU 6,4 ms, 8,3 M quads, 12 850 colonnes, 1,5 Go de mémoire vidéo. Le surcoût vient surtout du CPU (entités des chunks). Le portable garde 1 024 m ; reste à mesurer le remplissage en réseau.
- [x] **Lointain réduit** (fait ; le plan des étapes 0 à 9 s'est terminé le 2026-11-30, à valider à l'écran : `verifications.md`) — lointain réduit envoyé par le serveur, pour étendre la distance de vue au-delà de 2 048 m (jusqu'à 4 096 m). *Fait et vérifié à 2 048 m le 2026-11-29 (à valider ; `reports/lointain-mesures.md`, L22) ; la vue à 4 096 m s'ouvrira après le regroupement des chunks par région.* Description d'origine : pour l'anneau lointain, le serveur envoie des colonnes déjà grossies (cellules de 4 ou 8 m, bien plus légères) au lieu des colonnes complètes, et le client les maille comme les niveaux de détail actuels (`nascio_chunk::lod`). Aujourd'hui, le rendu supporterait une vue plus longue, mais le chargement non : réseau, mémoire du client et génération côté serveur croissent avec le carré du rayon. Touche au protocole, au serveur et au client ; plan détaillé à soumettre à l'auteur.
- [x] **Pistes d'optimisation du lointain** (toutes traitées le 2026-11-30 ; restent le graphe de visibilité ci-dessous et les dictionnaires zstd de `roadmap-serveur.md` ; notées le 2026-11-28 après le banc à 2 048 m ; ordre de travail fixé avec l'auteur le 2026-11-29 : mesures, lointain réduit, mémoire du client, regroupement par région, horizon, compression, caches disque, tracé indirect, budget ; mesures de départ dans `reports/lointain-mesures.md`, qui confirment le coût CPU des entités et chiffrent la mémoire du client à 2,7 Go à 2 048 m) :
  - *Horizon* : suit la distance de vue, vue de 4 096 m ouverte — fait le 2026-11-29 (à valider ; `reports/lointain-mesures.md`, étape 4, L24).
  - *Rendu (CPU, le goulot mesuré à 2 048 m)* : regroupement par régions de 5 × 5 colonnes au-delà de 512 m — fait le 2026-11-29 (à valider ; `reports/lointain-mesures.md`, étape 3, L23) : entités ÷ 4,6, systèmes de Bevy −8 ms de fil par image ; le temps d'image reste limité par le GPU sur le portable. Reste : exclure des ombres les chunks au-delà de la distance des ombres dès l'extraction ; la vue à 4 096 m attend l'horizon qui suit la distance de vue.
  - *Rendu (GPU)* : un troisième niveau de détail (cellules de 8 blocs) au-delà de 1 024 m environ ; élimination des chunks cachés (ci-dessous) ; tracé indirect groupé (*multi-draw indirect*) : inutile, Bevy 0.20 le fait déjà (mesuré le 2026-11-30) ; à la place, pleine résolution plafonnée à 512 m, ombres à 1 024 m et transparence à 512 m au plus (vol local de 4 096 m : 35 → 19,6 ms par image ; `reports/lointain-mesures.md`, étape 8).
  - *Réseau* : lointain réduit envoyé par le serveur (étape ci-dessus) : colonnes déjà grossies au-delà d'une distance, maillées par le client comme `nascio_chunk::lod` ; niveau zstd 19, payé une seule fois grâce au cache du serveur — fait le 2026-11-29 (−11 % en forêt) ; dictionnaire zstd — mesuré (−2 % sur les colonnes complètes, −14 % sur les lointaines), reporté aux optimisations potentielles de `roadmap-serveur.md` ; envoyer d'abord le lointain réduit puis affiner vers le détail complet en se rapprochant.
  - *Mémoire du client* — chunks emballés (palette et indices de 1 à 8 bits) fait le 2026-11-29 (à valider ; `reports/lointain-mesures.md`, étape 2) : visualiseur à 2 048 m 1,75 → 1,23 Go, miroir 666 → 122 Mo. Cache disque des colonnes par version fait le 2026-11-29 (étape 6, à valider ; L16). Reste : ne garder décodées que les colonnes proches, écarté tant que le gain reste d'une centaine de Mo.
  - *Serveur et débit* : détaillés dans `roadmap-serveur.md` (« Débit des colonnes et lointain ») : niveau de compression (fait), colonnes non renvoyées, cache disque, puis révision du budget de 1 Mo/s.
  - *Horizon* : le niveau 0 couvre la distance de vue maximale quel que soit le réglage (292 cellules) ; le faire suivre la distance réglée (rebâtir l'horizon à son changement) rendrait 2 048 m gratuit pour qui joue à 512 m.
- [ ] **Moyen terme** — élimination des chunks cachés par graphe de visibilité (à la manière de Sodium : connectivité des faces de chaque chunk au maillage, parcours en largeur depuis la caméra sur le tore ; les chunks cachés gardent leurs ombres) : reportée le 2026-11-28 par l'auteur. Sans grottes, presque tout reste atteignable en surface ; utile surtout pour les galeries creusées par les joueurs.
- [ ] **Textures** — état : branche fusionnée dans `main` (602a932, 2026-11-18), usage de **test visuel** seulement ; 20 blocs sur 25 environ sont texturés par les images de l'auteur (`textures_temp/blocks`, hors dépôt, option `--textures`). Reste :
  - [ ] textures manquantes : les minerais de `config/deposits.toml` et les écorces et feuillages de huit essences (liste dans `docs/textures.md`). `ice` et les huit roches magmatiques et métamorphiques sont faites (2026-11-27) ; `snow_layer` garde les images de `snow`, définitivement ;
  - [ ] licences des textures : non vérifiées. Les images servent aux essais locaux seulement et restent hors du dépôt. Seules `granulite` et `peridotite` sont faites par l'auteur. Avant toute diffusion, il faudra vérifier les licences ou remplacer les images, puis les inscrire dans `ASSETS.md`.
  - [x] `docs/textures.md` coché (2026-11-19).
  - [x] point d'arrivée sans sol : disparu (confirmé par l'auteur le 2026-11-19).
- [ ] **Température de l'eau** (noté le 2026-11-30 par l'auteur, L27) : sous l'eau, le panneau ne donne que la profondeur et la pression (1 bar tous les 10 m) ; il faudra calculer la température de l'eau selon le climat (température de surface de la cellule, saison) et la profondeur (thermocline, eau profonde froide), à proposer à l'auteur, idéalement dans `nascio-core` pour que le serveur s'en serve aussi.
- [ ] **Vagues des côtes** (L28), plan accepté le 2026-11-30 : (1) champ de rivage autour de la caméra, distance signée et profondeur, avec vues de débogage — fait le 2026-11-30 ; (2) train de vagues côtier aux crêtes parallèles au rivage (dispersion `ω² = g k tanh(k d)`, levage) et ligne de déferlement (H > 0,78 d) — fait le 2026-11-30 ; (3) bandes d'écume qui avancent vers la plage — fait le 2026-11-30 ; (4) jet de rive sur le sable (film d'eau, sable mouillé) — fait le 2026-11-30 ; (5) lacs et baies abrités (fetch) — fait le 2026-11-30.
- [ ] **Mer d'au-dessus, suite** (L28) : ~~vent du climat à la date envoyé au client (version du protocole), puis la météo~~ (fait le 2026-12-02 : vent de la météo à la caméra) ; mer plus calme sur les lacs et près des côtes (fetch) ; transition douce quand la direction du vent change (deux jeux d'ondes en fondu) ; mêmes ondes pour la surface vue d'en dessous ; FFT si le Gerstner ne suffit pas.
- [ ] Tuiles d'horizon invalidées par région éditée, si de grands chantiers des joueurs doivent se voir de loin (L1).

---
Ensuite vient la **Phase « Serveur et réseau »**, suivie dans sa propre feuille de route, `roadmap-serveur.md` (jalons C0 à S7, puis les chantiers ; chantier 5, mouvement autoritaire, clos le 2026-11-19).
