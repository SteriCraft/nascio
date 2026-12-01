# Rivières : coût de génération et de rendu (2026-12-01)

Chantier des rivières, commits `f236d62` et `2ca8084` (fusionnés dans `main`), comparé à l'état d'avant, `84f5083`. Le chantier change :
- la génération : construction des tracés au chargement du terrain, recherche de la rivière pour chaque colonne, placement des arbres ;
- le rendu : la ripisylve ajoute beaucoup d'arbres le long des rivières.

Monde 42 à l'échelle 1, généré en version 26 (`out/world-42`). Les deux binaires lisent les mêmes fichiers de monde : seule la configuration `[voxel]` change.

## Portable (Ryzen 5 5600H, 12 fils ; RTX 3050 Laptop, Vulkan)

### Génération des chunks (`chunkbench`)

Sept sites de rivière (ceux des photos `out/rivers-*`), carrés de 8 × 8 colonnes (448 colonnes), deux passages par version :

| | avant (`84f5083`) | après | écart |
|---|---|---|---|
| Chargement du terrain | 2,29 s | 3,00 s | +0,7 s |
| Colonnes/s, 1 fil | 192 | 159 | −17 % |
| Colonnes/s, 12 fils | 1 310 | 1 085 | −17 % |
| CPU par colonne (1 fil) | 2,69 ms | 3,14 ms | +17 % |
| Maillage par chunk (1 fil) | 1,27 ms | 1,64 ms | +29 % |
| Quads par chunk | 3 620 | 4 868 | +34 % |
| Octets par colonne envoyée | 1 113 | 1 363 | +22 % |

Huit sites tirés au hasard (`--seed 1`, souvent loin des rivières) : 306 → 301 colonnes/s sur 1 fil, 2 096 → 2 080 sur 12, rien d'autre ne bouge. Le surcoût se concentre donc le long des rivières : arbres de la ripisylve (maillage, octets) et recherche de la rivière par colonne.

### Rendu (`bench/river.toml`, un passage chacun)

Vol à 25 m au-dessus d'une rivière de savane sur 1 km, vue de 1 024 m, ombres, 1920×1080 :

| | avant (`84f5083`) | après |
|---|---|---|
| Temps d'image moyen / p95 / p99 | 6,24 / 8,99 / 12,13 ms | 6,93 / 9,68 / 13,17 ms |
| i/s moyen, 1 % low | 160, 60 | 144, 55 |
| Images au-delà de 16,7 ms | 17 (0,19 %) | 23 (0,29 %) |
| GPU (passes mesurées), moyenne | 2,96 ms | 4,23 ms |
| Quads affichés (moyenne) | 382 k | 654 k |
| Verdict | PASS | PASS |

La ripisylve fait passer de 382 k à 654 k quads sur ce trajet (+71 %) et le GPU de 3,0 à 4,2 ms. Le p95 reste nettement sous 16,7 ms.

## À faire sur le PC fixe (Windows, RTX 5060)

Les mêmes mesures, pour savoir si le surcoût compte sur la machine de jeu. Compter 10 minutes environ. Commandes PowerShell, depuis le dossier du dépôt :

```powershell
git switch main
git pull

# Monde de référence en version 26 (déjà là si out/world-42 existe ; sinon environ 2 min) :
cargo run -p nascio-worldgen --release -- generate --seed 42 --scale 1 --out out/world-42

# Binaires « avant » (84f5083, avant les rivières), compilés dans un worktree qui partage le dossier target :
git worktree add --detach ..\nascio-main 84f5083
$env:CARGO_TARGET_DIR = "$PWD\target"
cargo build --manifest-path ..\nascio-main\Cargo.toml -p nascio-tools -p nascio-viewer --release
Remove-Item Env:CARGO_TARGET_DIR
Copy-Item target\release\chunkbench.exe out\chunkbench-before.exe

# 1. Génération avant (le visualiseur d'avant est dans target\release) :
$sites = "--at","74176,12192","--at","63200,91100","--at","62784,91392","--at","97590,7540","--at","74592,30976","--at","46300,30000","--at","80384,16576"
out\chunkbench-before.exe out/world-42 --side 8 --threads 1,12 @sites
out\chunkbench-before.exe out/world-42 --side 8 --threads 1,12
# 2. Rendu avant (rien ne doit recouvrir la fenêtre) :
target\release\nascio-viewer.exe out/world-42 --bench bench/river.toml --bench-out out/river-before.csv --fullscreen

# Binaires « après » (main) :
git worktree remove ..\nascio-main
cargo build -p nascio-tools -p nascio-viewer --release
Start-Sleep 10
target\release\chunkbench.exe out/world-42 --side 8 --threads 1,12 @sites
target\release\chunkbench.exe out/world-42 --side 8 --threads 1,12
target\release\nascio-viewer.exe out/world-42 --bench bench/river.toml --bench-out out/river-after.csv --fullscreen
```

`bench/river.toml` n'existe pas dans `84f5083` : le visualiseur d'avant le lit quand même depuis le dossier du dépôt (le format des trajets n'a pas changé).

À relever et à ajouter à ce rapport, dans une section « PC fixe » : pour chaque `chunkbench`, les colonnes/s sur 1 et 12 fils (et le nombre de fils réel), le temps de maillage par chunk, les quads par chunk, les octets par colonne et le temps de chargement du terrain ; pour chaque banc de rendu, le résumé affiché à la fin (temps d'image moyen, p95, p99, i/s et 1 % low, temps GPU, quads, verdict). Vérifier aussi `out/river-start.png` : la caméra doit être au-dessus de la rivière, au milieu des arbres.
