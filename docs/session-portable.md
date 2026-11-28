# Session de travail sur le portable (2026-11-28)

Ce fichier sert de consigne à une session Claude Code ouverte sur le portable Linux de l'auteur. Lis-le en entier, puis `CLAUDE.md`, avant de commencer. Supprime-le dans le dernier commit de la session, quand tout est fait.

## Règles de travail de l'auteur
Ces règles viennent de la mémoire de la session Windows, absente ici.
- Toutes les réponses, plans, questions et rapports à l'auteur en **français** ; code, identifiants et messages de commit en anglais.
- **Une étape à la fois**, puis arrêt avec un rapport court en texte (sans image) ; l'auteur vérifie avant l'étape suivante. Pour chaque étape : `cargo fmt`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace` ; les vérifications profondes à la fin.
- Notes concises : seulement l'état courant, sans historique. `docs/decisions.md` est classé par thème (sections `## …`, un tableau chacune) : pour une décision, chercher la section avec Grep, lire quelques lignes autour, puis éditer ; une décision qui en change une ancienne réécrit sa ligne. Lire les documents par Grep ou par plages de lignes, jamais en entier.
- Limites connues dans `docs/limites.md` (L…, numéros jamais réutilisés) : une limite levée est retirée et sa levée notée dans `decisions.md`. Travaux restants : cases à cocher de `docs/roadmap.md`, « Reste à faire ».
- Vérifier une fenêtre de Nascio uniquement avec la capture interne de Bevy (`--screenshot` du visualiseur, `shot` des fichiers de banc) ; **jamais** de capture du bureau.
- Pas de son (bip) sauf demande.
- Les tâches mécaniques sans décision (renommages, corrections clippy, documentation après une décision) peuvent aller à l'agent `executant` (`.claude/agents/executant.md`) ; toujours relire son travail.
- Commits sur `main` et push autorisés par l'auteur pour ce travail, un commit par étape validée.
- Textures de l'auteur : hors dépôt, déjà copiées dans `target/release/textures/` ; ne jamais commiter d'images. En profil debug, les copier aussi dans `target/debug/textures/` si besoin.

## Environnement
Portable de référence : Ryzen 5 5600H, RTX 3050 Laptop **4 Go**, Xubuntu 24.04, pilote NVIDIA 595.99. `CLAUDE.md` décrit l'environnement Windows et PowerShell : ici, c'est **bash**. Les scripts `scripts/*.ps1` ne servent pas.

Au début de la session, vérifier (et faire installer à l'auteur ce qui manque) :
- `rustup`, `cargo`, la chaîne stable à jour ; `cargo build --release --workspace` passe ;
- dépendances de Bevy : `libasound2-dev libudev-dev libwayland-dev libxkbcommon-dev`, et `time` (pour `/usr/bin/time -v`) ;
- monde du banc : `out/m2/world-42` (sinon `cargo run -p nascio-worldgen --release -- generate --seed 42 --scale 1 --out out/m2/world-42`, environ 100 s ; empreinte attendue `4d728565d8fd28cfa7c566ece8eebaebb7810fc9ecd8cfb33abf3d5eb862820d`) ;
- `cargo test --workspace` passe.

## Bancs
Mode d'emploi dans `bench/README.md` ; résultats de référence (Windows et portable) dans `docs/reports/banc-2026-11.md`.
- Un banc : `target/release/nascio-viewer out/m2/world-42 --fullscreen --bench bench/<trajet>.toml --bench-out out/laptop/<nom>.csv [options]`, environ 2 min 30. Le résumé (`.summary.txt`) donne adaptateur, résolution (doit valoir 1920x1080), réglages, temps d'image, CPU, GPU.
- Relever la mémoire vidéo en parallèle : `nvidia-smi --query-gpu=timestamp,clocks.gr,memory.used --format=csv -l 1 > out/laptop/gpu-<nom>.csv`.
- La fenêtre du banc ne doit être recouverte par rien : prévenir l'auteur avant de lancer, et ne rien lancer de lourd en même temps (pas de compilation).
- Série complète : `bench/run-all.sh out/laptop 2` (environ une heure).
- La fréquence du GPU peut être fixée par l'auteur (`sudo nvidia-smi -lgc 1400,1400`) pour des mesures comparables ; elle revient d'elle-même au redémarrage.

État de départ (2026-11-28) : à 1 024 m de vue, le trajet `default` passe tout juste (p95 15,8 ms), les bancs `forest` plantent faute de mémoire vidéo (L19), les aurores coûtent +1,1 ms de GPU en moyenne et +3,2 ms au p95.

## Le travail, dans l'ordre
Chaque étape : plan court proposé à l'auteur si un choix reste ouvert, implémentation, vérification (captures et bancs indiqués), rapport, arrêt. Les décisions prises vont dans `decisions.md`, les limites dans `limites.md`, l'avancement dans `roadmap.md`, les mesures dans `docs/reports/banc-2026-11.md`.

### A1. Aurores animées et synchronisées
Fichiers : `crates/viewer/src/sky.wesl` (fonction `aurora`), `crates/viewer/src/sky.rs` (uniformes du ciel, `time: Vec4::new(…, time.elapsed_secs_wrapped(), …)`).
- **Vitesse des plis doublée**, décision de l'auteur : `let tt = sky.time.z * 0.03;` passe à `0.06` (les plis de 1 250 m avancent d'environ 75 à 80 m/s ; le second motif double aussi). Pas d'autre ondulation ni pulsation : l'auteur juge que cela suffira.
- **Temps du jeu au lieu de l'horloge locale** : l'animation dérive de `WorldInfo::now()` (`crates/viewer/src/fly.rs`), c'est-à-dire de l'heure du serveur quand le client est connecté. Tous les joueurs voient la même aurore. Garder la précision `f32` sans saut : calculer les phases en `f64` sur le CPU, modulo la période des bruits (`noise(…, 80.0)` et `noise(…, 500.0)` sont périodiques en x de 80 et 500 cellules), et les passer au shader (par exemple dans `sky.time.z` et `sky.aurora.w`, inutilisé). Avec la vitesse 0,06, le temps peut aussi être pris modulo 100 000 / 3 s, période commune exacte des deux motifs.
- Vérification : captures `out/aurora-north.png` et `out/aurora-east.png` (banc `aurora`) ; mouvement visible en vol libre (`target/release/nascio-viewer out/m2/world-42 --fly --pos 20000,4000 --hour 0 --clouds 0 --pitch 15`), et en réseau (serveur et deux clients) même motif au même instant.

### A2. Aurores pleines, dessinées en basse résolution
Le grain vient du décalage aléatoire par pixel des 10 couches d'altitude (`jitter` dans `aurora`). Plan validé par l'auteur :
- dessiner les aurores seules dans une image à **1/4 de la résolution** sur chaque axe (seconde caméra Bevy, `order` négatif, même position et même projection que la caméra principale, mise à jour chaque image et au redimensionnement ; format `Rgba16Float`) ;
- le shader du ciel ne calcule plus les aurores : il lit cette image avec un filtrage bilinéaire et un léger flou (4 à 9 échantillons) et l'ajoute comme aujourd'hui (`col += aurora * clear * …`) ;
- le décalage aléatoire peut rester dans la petite image : le flou le fond.
- Vérification : les deux captures montrent des rideaux lisses, sans points ; bancs `aurora` et `night` sur le portable : l'écart de GPU au p95 doit tomber sous 0,5 ms (aujourd'hui 3,2 ms).

### C1. Indices `u16` et sommets compacts (L19)
Constat : un quad de chunk occupe 248 octets (sommets de 56 octets : `positions [f32;3]`, `normals [f32;3]`, `colors [f32;4]`, `material [f32;2]`, `uv [f32;2]` ; indices `u32`), voir `MeshData` dans `crates/chunk/src/mesh.rs` et `to_bevy_mesh` dans `crates/viewer/src/fly.rs`. En forêt à 1 024 m, 11,8 millions de quads font 2,9 Go.
- **Indices `u16`** quand un maillage a au plus 65 535 sommets (cas courant : une forêt en a environ 19 000 par chunk), `u32` sinon.
- **Format de sommet compact**, environ 12 octets (3 × `u32`) : position locale au chunk en entiers (0 à 32 par axe), normale en index (6 directions), type de matériau, couleur en octets (sRGB 8 bits, reconvertie en linéaire dans le shader), couche de texture en entier ; coordonnées de texture déduites de la position et de la normale. Vérifier d'abord ce que portent exactement `colors` (occlusion ambiante, teinte, alpha) et `uv` aujourd'hui, et le garder à l'identique.
- On reste dans le pipeline de Bevy (`ExtendedMaterial<StandardMaterial, Curvature>`, `crates/viewer/src/curvature.rs`) : attributs de sommet personnalisés (`MeshVertexAttribute`), disposition fixée dans `MaterialExtension::specialize`, et les deux shaders `curvature.wesl` et `curvature_prepass.wesl` lisent leur propre structure de sommet au lieu de `bevy_pbr::forward_io::Vertex`. Les boîtes englobantes sont déjà posées à la main (`NoAutoAabb`).
- Utilisateurs de `MeshData` à adapter : `crates/viewer/src/fly.rs` et `remote.rs` (chunks), `crates/viewer/src/horizon.rs` (l'horizon peut garder un format flottant à part), `crates/atelier/src/render.rs` (rendu dupliqué de l'atelier : même format, son shader suit), `crates/server/tests/mesh.rs` (maillage réseau = maillage local), `crates/tools/src/bin/chunkbench.rs`.
- Ni la génération (`generator_version`) ni le protocole ne changent. Ajouter un test d'aller-retour du codage des sommets.
- Vérification : captures avant et après identiques à l'œil (coutures, textures, occlusion, teinte de l'herbe, eau, feuillage ajouré) ; série `bench/run-all.sh` : les bancs `forest` doivent passer ; noter la mémoire vidéo, les temps GPU et les octets par quad. Lever L19 si la forêt à 1 024 m tient, et mesurer enfin L17 (rayons 4, 3 et sans ajouré).

### C2. Tri des faces par direction
Chaque chunk découpé en 6 sous-maillages par direction de normale ; on cache ceux qui tournent le dos à la caméra (règle conservatrice par la boîte du chunk, écarts calculés avec `nascio_core::torus`, jamais de soustraction brute).
- **Piège des ombres** : une entité cachée ne projette plus d'ombre. Vérifier les ombres (soleil bas, derrière la caméra) ; une piste est de dessiner les faces des deux côtés dans la passe d'ombre. Si les ombres se dégradent sans correction simple, s'arrêter et en parler à l'auteur.
- Mesurer : temps GPU gagné contre coût CPU des entités six fois plus nombreuses. Ne garder que si le banc gagne.

### C3. Élimination des chunks cachés (graphe de visibilité)
À la manière de Sodium : au maillage, calculer pour chaque chunk quelles faces de sa boîte communiquent entre elles par des cellules non opaques (15 bits) ; chaque image, parcours en largeur depuis le chunk de la caméra, en ne traversant que des faces connectées et en s'éloignant de la caméra ; cacher les chunks non atteints (surtout les grottes et le sous-sol). Coordonnées sur le tore. Vérifier qu'aucun chunk visible ne disparaît (captures en vol, en surface, en grotte, à travers les coutures), puis mesurer.

### C4. Anneau de niveaux de détail
Au-delà d'environ 256 m, chunks remplacés par des versions simplifiées (cellules de 2 m, puis 4 m), maillées par le client à partir des colonnes reçues (permis par l'invariant 5 : ce n'est pas de la génération). Le serveur continue d'envoyer les colonnes complètes. À traiter : choix du bloc représentant une cellule (surface d'abord), feuillage opaque et plein au loin, échelle des textures, jupes contre les fissures entre niveaux et avec les tuiles d'horizon, choix du niveau par colonne et remaillage en se déplaçant, réglages en TOML. C'est le plus gros chantier : proposer un plan détaillé à l'auteur avant d'écrire du code. Vérification : pas de fissure ni de saut visible aux transitions (captures), bancs complets.

Ne pas faire : la version « une face = 8 octets » (vertex pulling), écartée par l'auteur.

## Fin de session
Bancs complets à jour dans `docs/reports/banc-2026-11.md`, limites et feuille de route à jour, ce fichier supprimé, tout commité et poussé.
