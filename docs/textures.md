# Textures à faire

> Cases cochées : une image de test existe (dossier `textures_temp/blocks` de l'auteur, hors dépôt, copié par `scripts/sync-textures.ps1` dans `target/<profil>/textures`, que lit l'exécutable). Elles ne sont ni libres de droits ni dans `ASSETS.md` : à remplacer (voir `roadmap.md`).

## Règle de nommage (validée le 2026-11-19)
Un fichier PNG de 32×32 par texture, dans le dossier des textures, nommé d'après le bloc :
- `bloc.png` : toutes les faces ;
- `bloc_side.png` : les 4 côtés ;
- `bloc_top.png` : le dessus seul ; `bloc_bottom.png` : le dessous seul ;
- `bloc_end.png` : le dessus et le dessous (troncs, colonnes).

Priorité pour une face : `_top` ou `_bottom`, puis `_end`, puis `_side`, puis `bloc.png`. Les côtés prennent `_side`, sinon `bloc.png`. Exceptions déclarées dans `config/blocks.toml` (`bottom`, `texture`) : le dessous de `grass` et de `podzol` est `dirt`, `snow_layer` prend `snow`. Au maillage, le côté d'un bloc `grass` qui domine d'un seul bloc un autre `grass` prend la texture du dessus (terrasses vertes).

Atelier : les blocs propres à l'atelier (`config/atelier/blocks.toml`) suivent la même règle, ou nomment leurs fichiers par face ; ils quittent ce fichier quand le jeu les reprend (les arbres de l'étape 5 de la végétation l'ont fait à l'étape 6). T relit les textures à chaud.

Remplacement : un bloc sans aucune image à lui prend celles d'un autre bloc (`texture = "..."` dans `config/blocks.toml`), avec la même règle de nommage et sa propre teinte ; ses images l'emportent dès qu'elles existent, sans changer le code. Les feuillages sont des images grises ramenées en moyenne à la teinte fixe du bloc (`tint = { fixed = [...] }`), dans le client comme dans l'atelier.

Transparence : seuls les blocs de feuillage (`render = "cutout"` ou `"translucent"`, dans le jeu comme dans l'atelier) gardent l'alpha de leur image ; un pixel d'alpha inférieur à 0,5 est découpé. Les autres blocs sont opaques (leurs pixels transparents prennent la couleur moyenne de l'image).

Les blocs ont pour l'instant une couleur unie (`color` du registre). Cette liste recense les blocs qui attendent une texture. On la complète à chaque nouveau bloc. Chaque texture tierce va dans `ASSETS.md`, avec sa source et sa licence (CC0 de préférence).

## Surface et sols
- [x] `grass` : herbe (dessus), terre et herbe (côtés) ; texture en niveaux de gris, teintée selon le climat (couleur par sommet)
- [x] `moss` : mousse et lichens de toundra
- [x] `podzol` : litière d'aiguilles de la forêt boréale
- [x] `dirt` : terre
- [x] `red_soil` : sol rouge tropical
- [x] `mud` : vase (mangrove, marais, fonds de lac)
- [x] `sand` : sable de quartz
- [x] `gravel` : gravier

## Glace et neige
- [x] `ice` : glace (glaciers, banquise)
- [x] `snow` : neige
- [x] `snow_layer` : surcouche de neige (1/8 de bloc) (prend `snow`, définitivement : décision du 2026-11-27)

## Altérites et roches
- [x] `regolith`, `laterite`
- [x] `sandstone`, `clay`, `limestone`, `gypsum`
- [x] `granite`, `gneiss`, `schist`, `basalt`, `gabbro`, `andesite`, `granulite`, `peridotite` (`granulite` et `peridotite` faites par l'auteur)

## Végétation
Troncs : `<essence>_log` (côtés) et `<essence>_log_end` (dessus et dessous). Feuillages : `<essence>_leaves`, en niveaux de gris, avec transparence (alpha < 0,5 : pixel découpé, près de la caméra seulement), teintés de la couleur fixe de l'essence.
- [x] `spruce_log`, `spruce_leaves` : épicéa
- [x] `birch_log`, `birch_leaves` : bouleau
- [x] `oak_log`, `oak_leaves` : chêne
- [ ] `pine_log`, `pine_leaves` : pin sylvestre (remplacés par ceux du chêne ; vert de l'épicéa)
- [ ] `stone_pine_log`, `stone_pine_leaves` : pin parasol (chêne ; vert de l'épicéa)
- [ ] `olive_log`, `olive_leaves` : olivier (chêne ; vert-gris)
- [ ] `palm_log`, `palm_leaves` : palmier (écorce du chêne, feuilles du bouleau ; vert vif)
- [ ] `acacia_log`, `acacia_leaves` : acacia (écorce du chêne, feuilles du bouleau ; vert-jaune)
- [ ] `baobab_log`, `baobab_leaves` : baobab (écorce de l'épicéa, feuilles du chêne ; vert sombre)
- [ ] `kapok_log`, `kapok_leaves` : fromager (chêne ; vert profond)
- [ ] `willow_log`, `willow_leaves` : saule (écorce du chêne, feuilles du bouleau ; vert tendre)
- [x] `cactus`

## Fluides et divers
- [x] `water` : eau (teinte selon la profondeur, voir M6)
- [x] `magma`

## Minerais
- [ ] les blocs du catalogue des gisements (`config/deposits.toml`)
