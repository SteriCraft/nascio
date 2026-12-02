# Consigne pour la session du portable : météo, étape 6

Ce fichier est la consigne d'une session Claude Code sur le portable Linux de l'auteur (RTX 3050 Laptop, 4 Go, plancher de performance du projet). Supprime-le dans le commit qui termine le travail.

## Avant tout
1. `git pull` : le jalon « Météo et nuages » a avancé sur le PC fixe jusqu'à l'étape 5 (commit « feat(weather) … »).
2. Lis `CLAUDE.md`, puis `docs/world-spec.md` §4.7 (météo, et son paragraphe « Rendu des nuages, premier temps »), le jalon « Météo et nuages » de `docs/roadmap.md`, les entrées météo de `docs/decisions.md` (thème « Climat et biomes »), L28, L30 et L31 dans `docs/limites.md`, et les sections météo de `docs/verifications.md`.
3. Le monde de développement se régénère à l'identique (déterminisme) : `cargo run -p nascio-worldgen --release -- generate --seed nascio_dev_2026 --out out/world-nascio_dev_2026`.
4. Le portable est sous Linux : commandes bash, pas PowerShell.

## Où en est la météo
- `nascio-weather` : la météo est une fonction pure de la clé, du climat réduit, des réglages `[weather]` et du temps, déterministe entre machines (`DetMath`, test d'empreinte). Pour un point : `WeatherModel::point` ; pour beaucoup de points au même instant : `state_at_days`, puis `sample`.
- Le serveur l'envoie dans `WorldSky` (protocole 24), et le client la recalcule lui-même. En vol libre (`--fly`), le visualiseur la calibre à l'ouverture du monde local.
- Rendu (étape 5, `crates/viewer/src/weather.rs` et `clouds.wesl`) :
  - `WeatherMap` : carte de 256² de tout le monde (RGBA : nuages bas, moyens, hauts, précipitations sur 20 mm/jour), recalculée en tâche de fond ; elle donne aussi `here`, la météo à la caméra, et `drift`, le déplacement du détail des nuages ;
  - deux couches minces à 2 000 et 8 000 m, avec leurs ombres ;
  - un filtrage du détail selon la taille du pixel. Le MSAA ne lisse que le bord des triangles ; tout motif dessiné par un shader doit être filtré de cette façon.
- Le HUD (`fly.rs`, `weather_lines`) affiche le vent, les nuages et les précipitations.

## Le travail : étape 6, « Rendu (b) »
Le texte de la roadmap : pluie et neige autour de la caméra, ciel assombri, sol mouillé ; vent de la mer pris dans la météo (L28). Visuel uniquement, sans effet sur le jeu.

Pistes, à confirmer avec l'auteur dans ton plan :
- **Précipitations** : des particules ou des traînées dans un volume qui suit la caméra. Leur densité vient de `here.precip_mm_day`, ou de la carte pour les variations proches ; le partage pluie / neige vient de `snow_share`. Elles tombent inclinées par le vent `here.wind`. Rien sous un toit ni sous l'eau : regarde comment `underwater.rs` détecte l'immersion.
- **Ciel assombri** : sous la pluie, une couche basse plus sombre (`thick` et `w.a` dans `cloud_colour`), une lumière diffuse plus faible et une visibilité réduite, c'est-à-dire une brume plus dense dans `air_haze` selon la pluie au point vu ou à la caméra.
- **Sol mouillé** : dans `curvature.wesl`, un albédo plus sombre et un reflet du ciel plus fort quand il a plu récemment au point. La météo étant sans état, « récemment » doit se calculer, par exemple en échantillonnant la pluie quelques heures de jeu en arrière dans la carte, ou dans une seconde carte décalée dans le temps.
- **Vent de la mer** (L28) : `sea.rs` prend aujourd'hui un vent forcé (fenêtre « Mer » du panneau F3, `--wind`). Il faut le tirer de `here.wind`, en gardant le forçage manuel comme option de débogage.
- Les réglages ajustables vont dans une configuration TOML (`[weather]`, ou la configuration de rendu du visualiseur), pas en dur dans le code.

## Contraintes
- Le portable est le plancher : mesure le coût (panneau F3, ou les bancs de `docs/reports/`). Au besoin, prévois un réglage de qualité ou un interrupteur dans les Paramètres.
- Invariants de `CLAUDE.md` :
  - tore partout : toute différence de coordonnées passe par `nascio_core::torus` ;
  - bruit périodique : une période de réseau qui divise 100 000 m ;
  - déterminisme ;
  - le client ne dépend d'aucune crate de génération.
- Le rendu des particules peut être local à chaque client et non déterministe. La météo elle-même doit rester celle du modèle.

## Méthode
1. Propose d'abord un plan court à l'auteur, et attends son accord.
2. Vérifie visuellement avec `--screenshot` :
   - exemple : `cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly --pos x,z --hour 12 --day 100 --pitch 10 --screenshot out/rain/a.png` ;
   - la capture attend au moins 600 images, le temps de compiler les shaders ;
   - pour trouver de la pluie : `cargo run -p nascio-tools --release --bin weather -- animate out/world-nascio_dev_2026 …`, ou la carte de la météo ;
   - `--clouds` force la couverture, mais pas les précipitations : ajoute un forçage `--rain` si c'est utile.
   - Ouvre les captures, décris ce que tu vois, et range-les dans `out/` (ignoré par git).
3. Les shaders WESL ne se valident qu'au lancement. Un petit programme qui concatène les modules (en retirant les `import`) et les passe à `naga::front::wgsl::parse_str`, puis au validateur, détecte les erreurs avant de lancer le visualiseur (naga 30.0.2, comme dans `Cargo.lock`).
4. Avant de rendre la main : `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
5. Mets à jour les documents : la spec §4.7 (rendu), l'étape 6 de `roadmap.md`, `decisions.md`, `limites.md` (L28, L31 et les nouvelles limites), puis une section dans `verifications.md`.
6. Arrête-toi à la fin de l'étape 6 pour la revue de l'auteur. L'étape 7, les nuages volumétriques, est pour plus tard : ne la commence pas sans son accord.
7. Commite en anglais, sans pousser si l'auteur ne l'a pas demandé.
