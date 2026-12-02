# CLAUDE.md — Nascio

Ce fichier est lu automatiquement par Claude Code à chaque session. Il rassemble les conventions et les invariants du projet.

## Le projet en bref
Nascio est un jeu multijoueur en voxels de 1 m, sur un monde **torique** de 100 km × 100 km. Le monde est généré de façon procédurale à partir d'une simulation tectonique, d'érosion et de climat. La phase actuelle porte **uniquement sur la création du monde** : génération, géologie, climat, ciel et visualiseur. Le gameplay, le serveur réseau et le site web viendront plus tard.

Documents de référence, à lire avant toute tâche importante :
- `docs/vision.md` : l'intention du projet ;
- `docs/world-spec.md` : la spécification technique du monde, **qui fait autorité** ;
- `docs/roadmap.md` : les jalons et leurs critères de validation ;
- `docs/decisions.md` : le journal des décisions, à compléter à chaque décision structurante ;
- `docs/limites.md` : les limites connues (numérotées L…), auxquelles renvoient les sections « Reste à faire » de `roadmap.md` et `roadmap-serveur.md`.
- `docs/verifications.md` : ce que l'auteur doit encore vérifier à l'écran, liste cumulative à compléter à la fin de chaque étape.

## Langues
- Code, identifiants, noms de crates, messages de commit : **anglais**.
- Documentation (`docs/`), commentaires de conception, échanges avec l'auteur : **français**.
- Les commentaires de code courts peuvent être en anglais.

## Environnement
- Windows 11, PowerShell, VS Code. Carte graphique RTX 5060 (wgpu passe par Vulkan ou DX12).
- Rust stable avec rustup et la chaîne d'outils MSVC (Visual Studio Build Tools, charge de travail « Développement Desktop en C++ »).
- Les commandes du shell doivent être compatibles PowerShell.

## Architecture (workspace Cargo)
```
crates/
  core/       nascio-core      maths du tore, coordonnées, constantes, temps et astronomie
  weather/    nascio-weather   météo : fonction pure du climat réduit, d'une clé et du temps (§4.7)
  world/      nascio-world     données d'un monde lues par la génération des chunks : config,
                               grilles, bruit, fichiers, blocs, codes des couches, gisements
  worldgen/   nascio-worldgen  simulation macro (tectonique, érosion, climat, géologie) + CLI
  chunk/      nascio-chunk     types de chunk sans génération : table des blocs, chunks 32³,
                               teinte, maillage (ce que le client lit)
  physics/    nascio-physics   physique du joueur (boîte, gravité, collisions, nage, vol), partagée par le serveur et le client
  voxel/      nascio-voxel     génération de chunks (terrain, géologie, végétation), deltas
  protocol/   nascio-protocol  messages, codec de colonnes v2, trames, entités (sans réseau)
  server/     nascio-server    serveur QUIC : simulation 20 Hz, colonnes, éditions, comptes ;
                               fenêtre d'administration (carte, console, mesures, joueurs)
  client/     nascio-client    connexion au serveur, miroir des colonnes, entités
  tools/      nascio-tools     outils de développement : chunkbench, topview, geology, coupes
  viewer/     nascio-viewer    client Bevy : menu, connexion, vue 3D, chat ; vol libre local
  atelier/    nascio-atelier   atelier de structures (outil de développement) : éditeur visuel
                               des essences (config/species.toml) et des structures (structures/)
config/       blocks.toml, species.toml, deposits.toml, atelier/ (blocs et réglages de l'atelier)
structures/   structures faites main, un fichier TOML par structure (spec §5.1)
docs/
out/          sorties générées (PNG, mondes de test), ignorées par git
```
Plus tard : `web`.

Sens des dépendances : `core` ← `weather` (aucune génération : le client pourra s'en servir) ; `core` ← `chunk` ← `world` ← `worldgen` et `voxel`, `world` dépendant aussi de `weather` ; `physics` dépend de `core` et `chunk` (elle ne contient aucune génération) ; `protocol` et `client` ne dépendent que de `core`, `chunk`, `physics` et `weather` ; `server` dépend de `voxel` et `protocol` (et, pour sa fenêtre, fonctionnalité `gui` active par défaut, de `worldgen`, Bevy et bevy_egui) ; `tools` et `viewer` dépendent de tout ; `atelier` dépend de `core`, `chunk`, `world`, `voxel`, Bevy et bevy_egui (son rendu simple est dupliqué de celui du client, qu'il ne touche pas). `voxel` ne dépend pas de `worldgen` (sauf pour ses tests). **`core` ne dépend d'aucun moteur graphique.** **`client` ne dépend d'aucune crate de génération** (`world`, `worldgen`, `voxel`), ce que vérifie `crates/client/tests/no_generation.rs`.

## Invariants à ne jamais violer
1. **Le tore partout.** Les coordonnées horizontales (x, z) sont périodiques, de période `WORLD_SIZE = 100_000`. Toute différence, distance, voisinage ou interpolation passe par les fonctions de `nascio-core::torus` (`wrap`, `delta`, `distance`…). On ne soustrait **jamais** deux coordonnées brutes. Les tests doivent couvrir les cas qui traversent la couture.
2. **Des coordonnées entières pour les blocs** (`i32`). Les positions continues sont soit un bloc plus un décalage local `f32`, soit des `f64` de monde. Le rendu se fait toujours **relativement à la caméra**.
3. **Le déterminisme.** Une même graine avec la même configuration produit exactement le même monde. On utilise un RNG explicite (`rand_chacha`) dérivé de la graine et d'une étiquette par étape. Interdit : l'itération sur un `HashMap` qui influence un résultat, et le parallélisme dont l'ordre change le résultat.
4. **Bruit périodique.** Tout bruit procédural doit boucler sur 100 000 m : une période de réseau qui divise `WORLD_SIZE`, avec un hachage des nœuds modulo la période.
5. **Le serveur est la seule source de génération.** Le client ne générera jamais de terrain : il dépend de `nascio-chunk` et jamais des crates de génération. Le visualiseur génère localement, mais uniquement en tant qu'outil de développement.
6. **Le temps du jeu est dérivé de l'heure UTC réelle** (voir la spec). Il n'existe aucune horloge interne qui dérive.

## Méthode de travail
- Avancer **jalon par jalon** (`docs/roadmap.md`). S'arrêter à la fin de chaque jalon pour une revue avec l'auteur.
- Pour toute tâche non triviale : proposer d'abord un plan court, puis implémenter.
- **Vérifier visuellement.** Chaque étape de génération exporte des PNG dans `out/`, à basse résolution pour aller vite. Ouvre-les et regarde-les (tu peux lire des images) avant de déclarer une étape terminée. Décris ce que tu vois et ce qui est incohérent.
- Les tests unitaires sont obligatoires pour `core` (tore, temps, astronomie). On ajoute aussi des tests de propriétés (`proptest`) pour la couture et un test de déterminisme qui compare les hachages d'un petit monde généré deux fois.
- Avant de rendre la main : `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` (comme la CI : le code des tests est aussi vérifié), `cargo test --workspace`.
- Toute décision structurante va dans `docs/decisions.md` (date, décision, raison). Si la spec doit changer, propose la modification à l'auteur au lieu de diverger en silence.
- Garde tous les paramètres ajustables (tailles de bandes, constantes climatiques…) dans des structures de configuration sérialisables (TOML), plutôt qu'en dur dans le code.

## Commandes usuelles
```powershell
cargo build --workspace
cargo test --workspace
cargo run -p nascio-worldgen --release -- generate --seed nascio_dev_2026 --out out/world-nascio_dev_2026
cargo run -p nascio-server --release            # boîte de démarrage : monde existant ou nouveau, options
cargo run -p nascio-server --release -- out/world-nascio_dev_2026 --data out/server/data --open-registration --nogui
cargo run -p nascio-viewer --release
cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly
cargo run -p nascio-atelier --release           # atelier : essences et structures
cargo run -p nascio-tools --release --bin weather -- animate out/world-nascio_dev_2026   # météo : GIF dans out/weather
```
Le serveur ouvre sa fenêtre sur la boîte de démarrage (`--nogui` pour s'en passer, avec le dossier du monde) ; le client ouvre son menu et ne lit aucun monde : ciel, climat réduit et horizon viennent du serveur, gardés dans `client-cache/` (`--fly` : vol libre sur un monde local, sans serveur).

## Profils de compilation (Bevy)
- `[profile.dev] opt-level = 1` et `[profile.dev.package."*"] opt-level = 3, debug = false` (les dépendances n'ont pas d'informations de débogage, pour limiter la taille de `target/`).
- La fonctionnalité `bevy/dynamic_linking` est activée en développement uniquement, pour accélérer la compilation.
- La version de Bevy et des crates associées (`bevy_egui`…) est **figée** (`=x.y.z`). Une mise à jour est une décision explicite, consignée dans `docs/decisions.md`.

## Licences
- Le code est sous la licence du fichier `LICENSE`.
- Chaque ressource tierce (textures, sons) est listée dans `ASSETS.md` avec sa source et sa licence. On privilégie CC0.
