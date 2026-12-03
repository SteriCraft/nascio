# Vérifications à l'écran

Ce que l'auteur doit encore regarder lui-même, à l'écran, parce que ni les tests ni les captures automatiques ne le couvrent. La liste s'allonge à chaque étape ; on coche une ligne une fois vue, et on note ce qui ne va pas dans `limites.md` ou la feuille de route.

## Préparer l'essai
- Serveur sur le monde de référence, à un point fixe : `cargo run -p nascio-server --release -- out/m2/world-42 --data out/server/data --open-registration --spawn-xz 58200,38600` (forêt de l'étape 0 du lointain).
- De jour : dans la console du serveur, `time 22` (l'heure d'origine, à λ = 0 ; à l'arrêt) donne midi à la forêt du point d'apparition (x = 58 200, λ ≈ 210°, environ 14 h d'avance ; `time 12` y donnerait la nuit). `time real` revient au temps réel.
- Pour voler : `god <nom> on`, puis `fly <nom> on` ; `teleport <nom> <x> <z> [y]` pour se placer.
- Client : `cargo run -p nascio-viewer --release -- --connect 127.0.0.1:7777`, distance de vue 2 048 m (Paramètres). F3 montre les colonnes, les quads et le temps d'image.

## Lointain réduit envoyé par le serveur (étape 1, 2026-11-29)
- [x] **Traversée d'un anneau en vol**, à 1 024 m (colonnes complètes ↔ cellules de 4) puis à 2 048 m : voler en ligne droite quelques kilomètres, à basse altitude (50 à 100 m) puis plus haut. Attendu : pas de trou qui s'ouvre puis se referme, pas de colonne qui clignote ; un changement de niveau visible au plus comme un léger saut de détail, à 64 m près (hystérésis).
- [x] **Va-et-vient sur la limite** : faire des allers-retours de 50 m de part et d'autre d'une limite d'anneau. Attendu : rien ne change (la colonne garde son niveau dans la marge).
- [x] **Limite des 1 024 m de près** (L22) : se poser sur un relief marqué (falaise, rive, lisière) à environ 1 000 m d'un point, et regarder la jonction entre colonnes complètes et cellules de 4. Attendu : au plus une marche de 4 m, sans fente ni face manquante (les jupes cachent les fentes).
- [x] **Côte et lac au loin** : une côte ou un grand lac entre 1 et 2 km. Attendu : l'eau ne recule ni n'avance de façon gênante par rapport aux colonnes complètes, sa teinte reste continue (la profondeur d'une cellule est maintenant la plus grande de ses colonnes).
- [ ] **Édition vue de loin** : avec un second client (ou un bot) à plus de 1 km, construire un mur visible. Attendu : le mur apparaît grossi chez l'observateur, quelques secondes après, sans trou autour de la colonne.
- [x] **Arrivée** : à la connexion, le sol autour du joueur puis tout le lointain apparaissent en quelques secondes, et les colonnes complètes s'affinent ensuite du plus proche au plus loin (13 s au budget de 1 Mio/s en forêt).
- [ ] **Vol libre local** (`cargo run -p nascio-viewer --release -- out/m2/world-42 --fly`) : même image qu'avant l'étape (les chunks grossis sont produits sans remplissage, au résultat identique).

## Mémoire du client (étape 2, 2026-11-29)
- [ ] **Éditions variées dans un même chunk** : en mode dieu, poser à la suite une dizaine de sortes de blocs différentes (la barre en compte 10) dans un petit volume, en casser, en reposer. Attendu : chaque bloc s'affiche tel que posé, rien ne change ailleurs dans le chunk (les chunks sont maintenant gardés emballés, et une nouvelle sorte de bloc élargit leurs indices).
- [ ] **Creuser et marcher** : creuser un puits de quelques chunks de profondeur et marcher dans les galeries. Attendu : collisions et affichage comme avant.
- [ ] **Mémoire** : F3 n'affiche pas la mémoire ; avec le moniteur système, le client à 2 048 m en forêt doit tenir vers 1,2 Go (1,75 Go avant).

## Régions regroupées (étape 3, 2026-11-29)
- [ ] **Vol au-delà de 512 m** : voler quelques kilomètres en vol local (`--fly`) puis connecté, vue de 2 048 m. Attendu : aucun trou, aucun carré de 160 m qui disparaît ou s'affiche en double (le regroupement et le dégroupement doivent être invisibles) ; au plus un changement de détail par carré de 160 m d'un coup, au passage d'un niveau de détail.
- [ ] **Bord de la vue** : regarder le bord des chunks contre l'horizon en avançant. Attendu : pas de trou ni de superposition plus marqués qu'avant.
- [ ] **Édition lointaine** : avec un second client à plus de 512 m d'un mur construit, le mur apparaît chez l'observateur (sa région est fusionnée à nouveau), sans trou passager.
- [x] **Téléportation** : se téléporter loin, puis revenir. Attendu : le lointain se recharge proprement, rien ne reste en l'air.
- [ ] **Désactivation** : avec un fichier `--render-config` contenant `[render]` et `region_from_m = 0.0`, même image qu'avec les régions.

## Horizon et vue de 4 096 m (étape 4, 2026-11-29)
- [ ] **Vue de 4 096 m connectée** : régler « Distance de vue » au maximum (4 096 m). Attendu : l'horizon se reconstruit (bref changement), puis le lointain arrive jusqu'à 4 km en moins d'une minute, sans trou entre les chunks et l'horizon.
- [ ] **Passage du seuil de 2 048 m** : faire glisser la distance de vue de part et d'autre de 2 048 m. Attendu : l'horizon change de pas (16 → 32 m au premier niveau) sans rester vide ni laisser de trou.
- [ ] **Raccord horizon–chunks à 4 km** : en hauteur (300 à 500 m), regarder le bord des chunks. Attendu : pas de marche ni de fente plus visible qu'à 2 km.
- [ ] **Fluidité** : voler une minute à 4 096 m connecté et noter le temps d'image (F3), à comparer avec 2 048 m.

## Cache disque des colonnes (étape 6, 2026-11-29)
- [ ] **Retour au même endroit** : se connecter, attendre que tout soit là, quitter, se reconnecter. Attendu : le sol et le lointain reviennent en moins d'une seconde ou deux (le temps du maillage), au lieu d'une douzaine de secondes ; dans la console du serveur, `stats` compte des colonnes « kept by clients ».
- [ ] **Édition entre deux visites** : se connecter, construire un mur, quitter ; se reconnecter avec un autre compte ou après un redémarrage du serveur. Attendu : le mur est là, sans trou autour.
- [ ] **Édition par un autre pendant l'absence** : avec un second client, construire pendant que le premier est déconnecté, puis reconnecter le premier. Attendu : la construction est visible, de près comme de loin.
- [ ] **Deux clients depuis le même dossier** : lancer deux fois le même exécutable. Attendu : les deux se connectent ; le second recharge tout du serveur (le cache est réservé au premier).
- [ ] **Taille** : `client-cache/g…/columns-…/` pèse une douzaine de Mo à 2 048 m, une vingtaine à 4 096 m ; `column_cache_mb = 0` dans `client-settings.toml` coupe le cache.

## Écran de chargement (2026-11-30)
- [x] **Blocage pendant le chargement** (vu par l'auteur le 2026-11-30) : ni les touches ni la souris ne déplacent le joueur ou la caméra.
- [x] **Fin du voile à 512 m** (changé le 2026-11-30 à la demande de l'auteur) : le voile part dès que les colonnes à moins de 512 m sont affichées (toutes, avec une vue plus courte) ; le lointain et l'horizon continuent d'arriver ensuite.
- [x] **Saisie au clavier** : dans Paramètres, taper 2048 dans la case de « Distance de vue » donne bien 2 048 (la valeur s'applique à la validation ; avant, la frappe donnait 1 920).
- [x] **Commandes du chat** : `/help` liste les commandes (`/help` seule pour un joueur ; avec `/teleport (tp) …` pour un administrateur) ; `/tp <x> <z>` téléporte comme `/teleport` ; `tp <nom> <x> <z>` marche dans la console du serveur.
- [x] **Panneau F3** (changé le 2026-11-30) : la deuxième ligne affiche `lat` et `lon` ; plus de bloc de sol ni de section ciel et téléportation sous l'horizon.
- [x] **`/god`** : en administrateur, `/god` bascule le mode dieu, `/god on` et `/god off` le forcent ; `/help` le liste ; G ne fait plus rien en jeu connecté. Un `admin <nom> on` en console permet `/god` sans reconnexion.
- [x] **Lumière ambiante** : la case des Paramètres (cochée par défaut) éteint et rallume le plancher de lumière la nuit ; le choix reste après un redémarrage du client.
- [ ] **Première connexion** (cache de colonnes vide, ou `column_cache_mb = 0`) : un voile gris transparent couvre le monde, avec « Chargement » au centre et une icône qui tourne, jusqu'à ce que toutes les colonnes à portée et l'horizon soient là (une douzaine de secondes en forêt à 2 048 m) ; il disparaît d'un coup, sans revenir quand on se déplace ensuite.
- [ ] **Seconde connexion** au même endroit : le voile ne reste qu'un instant.
- [ ] **Échap pendant le chargement** : le menu de pause remplace le texte (le voile du menu reste) ; en reprenant, le voile de chargement revient s'il n'est pas fini.
- [ ] **Vol local** (`--fly`) : le même voile pendant les premières secondes.

## Cache des colonnes du serveur (étape 7, 2026-11-30)
- [ ] **Redémarrage du serveur** : se connecter (cache du client coupé, `column_cache_mb = 0`), noter le temps de remplissage, arrêter et relancer le serveur, se reconnecter. Attendu : le remplissage est presque immédiat ; dans `stats`, « read from the disk » compte les colonnes et « columns built » reste à 0.
- [ ] **Construction avant et après un redémarrage** : construire un mur, arrêter et relancer le serveur, revenir. Attendu : le mur est là, de près comme de loin.
- [ ] **Démarrage d'un monde neuf** : la console écrit « spawn sites ready » après quelques minutes ; un joueur qui arrive ensuite voit son sol proche apparaître sans attente.
- [ ] **Boîte de démarrage** : section « Caches et génération anticipée », grisée tant que « Régler ici » n'est pas coché ; cocher, changer une valeur (par exemple le disque à 0), démarrer : `stats` affiche « on disk none » ; au démarrage suivant, la boîte a gardé les valeurs.
- [ ] **Vol rapide** (administrateur, `fly`) : traverser quelques kilomètres à pleine vitesse. Attendu : le sol devant arrive au moins aussi vite qu'avant ; « prefetched » augmente dans `stats`.

## Pleine résolution, ombres et transparence (2026-11-30)
- [ ] **Vue de 4 096 m** : le temps d'image (F3) doit être nettement plus bas qu'avant (environ 20 ms au lieu de 35 sur le portable en vol local). Au-delà de 512 m, le relief passe en cellules de 2 : regarder s'il se voit, de près comme en hauteur.
- [ ] **Paramètres** : « Distance des ombres » s'arrête à 1 024 m, « Distance de transparence » à 512 m ; une valeur plus grande gardée dans `client-settings.toml` est ramenée à ces bornes.
- [ ] **Transparence à 512 m** : le feuillage ajouré va jusqu'à 512 m, puis devient opaque sans saut gênant (là où commencent les cellules de 2).

## Chargement dans la direction du joueur (2026-11-30)
- [ ] **Arrivée** (cache du client vide) : regarder dans une direction pendant le chargement. Attendu : le sol et le lointain se remplissent d'abord devant, puis sur les côtés, puis derrière.
- [ ] **Demi-tour** en vol avec une vue de 2 048 m, ou un saut par `/tp` : ce qui manque devant arrive d'abord.
- [ ] **Vol rapide** : aucun trou nouveau sur les côtés ni derrière (ils arrivent un peu après ceux de devant).

- [x] **Mode dieu gardé** : en vol en mode dieu, quitter puis se reconnecter. Attendu : toujours en mode dieu et en vol.
- [x] **Sol proche après un `/tp`** (anneaux du 2026-11-30 : complètes jusqu'à 512 m, cellules de 2 jusqu'à 1 024 m) : les chunks proches apparaissent aussitôt, tout le sol à moins de 512 m en quelques secondes, sans anneau vide ; entre 512 et 1 024 m, le relief est le même qu'avant.
- [ ] **Reprise de session** : fermer le client brutalement (tuer le processus) puis le relancer aussitôt. Attendu : connexion immédiate, à la même place, dans le même mode.
- [ ] **Construction vue entre 512 et 1 024 m** : avec un second client à 600–900 m d'un mur construit, le mur apparaît chez lui.
- [x] **Téléportation à 4 096 m** : après un `/tp` lointain, les chunks remplacent les tuiles d'horizon en quelques secondes (22 s avant le 2026-11-30).

## Vue sous l'eau (2026-11-30)
- [ ] **Plongée** (connecté ou `--fly`, de jour) : entrer dans la mer. Attendu : le champ de vision se resserre d'un coup quand les yeux passent sous la surface, et se rouvre d'un coup en sortant ; rien ne change tant que seuls les pieds sont dans l'eau.
- [ ] **Couleur et distance** : à quelques mètres de profondeur, regarder à l'horizontale puis vers le fond. Attendu : bleu-vert, le rouge disparaît vite, le relief s'efface vers 40 m ; plus on descend, plus tout s'assombrit ; le fond vu de haut (une quinzaine de mètres) reste à peine visible.
- [ ] **Vers le haut** : le ciel n'apparaît que dans un cône d'environ 48° autour de la verticale (fenêtre de Snell), bleui ; au-delà, la surface est d'un bleu sombre (réflexion totale). Une rive proche vue d'en dessous apparaît dans la fenêtre.
- [ ] **Nuit et nuages** : de nuit l'eau est presque noire, par temps couvert plus sombre qu'au soleil.
- [ ] **Lac et rivière** : même effet dans un lac en altitude et dans une rivière peu profonde (surface au-dessus de l'œil, pas au niveau de la mer).
- [ ] **Surface animée** (de jour, à quelques mètres sous la mer, regarder vers le haut puis à 20–30° au-dessus de l'horizontale) : la surface ondule sans à-coup et sans motif qui se répète, le bord de la fenêtre de Snell tremble, le soleil se brise en reflets qui scintillent ; au loin la surface reste calme, sans fourmillement.
- [ ] **Rayons de soleil** : des faisceaux descendent de la surface, convergent vers le soleil et bougent avec les vagues ; plus marqués en fin d'après-midi ; aucun la nuit ni par temps très couvert. Noter si la fine trame diagonale se voit en jeu, et si la tache claire dans l'axe du soleil gêne.
- [ ] **Pression** : en haut à droite, sous l'eau, « under water » donne la profondeur des yeux et la pression augmente de 1 000 hPa tous les 10 m (environ 1 413 hPa à 4 m) ; en sortant, la température et l'humidité de l'air reviennent.
- [ ] **Coût** : F3, sous l'eau puis juste au-dessus, à la même place : écart du temps GPU (environ 1 ms sur la RTX 3050 du portable ; attendu nettement moins sur la RTX 5060).

## Mer vue d'au-dessus (2026-11-30)
Panneau F3 ouvert : la fenêtre « Mer (vent forcé) » règle le vent (vitesse, direction vers laquelle il souffle) et affiche Beaufort, hauteur significative et part d'écume. En `--fly`, `--wind 8,60` le fixe au lancement. Une mer ouverte proche du point de départ de `world-42` : `--pos 40256,25,46016`.
- [ ] **Calme** (0 à 2 m/s) : l'eau ondule doucement, presque un miroir ; aucune écume. Noter si le moiré régulier du reflet du soleil, vu de haut, gêne (L28).
- [ ] **Brise** (5 à 8 m/s) : vagues orientées par le vent, rares moutons ; face au soleil bas, une traînée de reflets scintillants (essai : `--hour 16.8 --yaw 245`).
- [ ] **Vent fort** (12 à 20 m/s) : houle plus longue et plus marquée, écume en plaques sur les crêtes, de plus en plus fréquente ; au loin la mer blanchit un peu, sans fourmillement.
- [ ] **Animation** : les vagues avancent dans la direction du vent sans à-coup ; déplacer le curseur de vitesse ne fait pas sauter le motif (la direction, elle, le brouille : L28).
- [ ] **Lac et rivière** : même mer pour l'instant (L28) ; noter si c'est gênant sur un petit lac.
- [ ] **Coût** : F3, temps GPU face à la mer, vent 8 m/s, puis avec `enabled = false` dans `[render.sea]` d'un fichier `--render-config` (environ 1,5 ms d'écart sur la RTX 3050 du portable).

## Champ de rivage (2026-11-30, vagues des côtes, étape 1)
Panneau F3, fenêtre « Mer » : liste « rivage (débogage) », ou `--shore-debug distance|depth|direction` au lancement. Une côte de `world-42` avec plage et pointes : `--fly --pos 50080,450,8050 --pitch -89.9 --hour 11` (vue de dessus), ou un serveur lancé avec `--spawn-xz 49900,8000` (sur la plage). Depuis l'étape 2, la fenêtre fait 2 000 m (fiable à environ 740 m), la distance va jusqu'à 256 m et la profondeur affichée est lissée.
- [ ] **Distance** : ligne rouge exactement sur le bord entre l'eau et la terre ; lignes tous les 4 m, parallèles au rivage, qui s'arrondissent en s'éloignant ; aucune cassure aux bords des chunks ; magenta seulement au-delà d'environ 435 m (hors de la fenêtre fiable) ou sur les colonnes pas encore reçues.
- [ ] **Profondeur** : bandes alternées, une par mètre de profondeur (paliers des blocs) ; elles suivent la pente du fond vue dans `topview`.
- [ ] **Direction** : couleur uniforme par secteur, rouge vers l'est et bleu vers le sud, en éventails autour des pointes (normal pour une distance au plus proche) ; une ligne noire sur le rivage.
- [ ] **Déplacement** : en volant le long de la côte, la fenêtre suit sans saut visible ni image figée (recalcul toutes les 128 m).

## Vagues des côtes (2026-11-30, étape 2)
Même baie de `world-42`, face à la plage : `--fly --pos 50260,35,8050 --yaw 270 --pitch -18 --hour 11` (de dessus : `--pos 50080,350,8050 --pitch -89.9`). Vent vers 270° : vers la plage ; vers 90° : vent de terre.
- [ ] **Vent de mer 8 m/s** (`--wind 8,270`) : des rouleaux parallèles à la plage arrivent vers le bord, se resserrent en approchant ; fines lignes d'écume là où ils déferlent.
- [ ] **Tempête 14 m/s** (`--wind 14,270`) : toute la baie déferle, bandes d'écume larges ; crêtes continues, sans dents de scie ni coupure nette là où deux fronts se croisent (crêtes arrondies) ; l'écume apparaît progressivement au large de la ligne de déferlement.
- [ ] **Vent de terre** (`--wind 5,90`) : plage presque calme, pas de ligne de brisants.
- [ ] **Animation** : les crêtes avancent vers la plage, jamais vers le large ; pas de couture entre les vagues du large et les vagues côtières.
- [ ] **Vue « direction du large »** du débogage : maintenant la direction d'où viennent les vagues côtières (gradient du temps de parcours), en éventails autour des pointes.
- [ ] **Coût** : environ 1,6 ms de GPU de plus que sans la mer sur la vue face à la plage (RTX 3050 du portable), à peine plus que la mer seule.

## Écume des côtes (2026-11-30, étape 3)
Même baie ; vue de biais sur les rouleaux : `--fly --pos 50267,100.8,7967 --yaw 9 --pitch -38 --hour 11 --wind 8,270`.
- [ ] Chaque rouleau a un front d'écume net côté plage et une traînée qui s'effiloche en plaques côté large ; plus longue là où la vague a complètement déferlé.
- [ ] En mouvement, les plaques avancent avec la vague vers la plage (elles ne restent pas fixes pendant que la crête passe) et ne sautent jamais.
- [ ] Par tempête (`--wind 14,270`), grands champs d'écume déchirés ; par vent faible ou de terre, presque rien.
- [ ] Vu de loin, l'écume se fond en une teinte moyenne sans fourmillement.

## Jet de rive (2026-11-30, étape 4)
Ligne d'eau de la même baie, de dessus : `--fly --pos 50092,30,8020 --pitch -89.9 --hour 11`, ou de biais : `--pos 50140,6,8030 --yaw 290 --pitch -20`.
- [ ] À chaque vague, une nappe d'eau monte vite sur le sable puis redescend lentement, plus ou moins loin d'une vague à l'autre, pas en même temps tout le long de la plage.
- [ ] Une dentelle d'écume sur le front de la nappe en montant, de fines bulles en redescendant ; sable mouillé plus sombre jusqu'où vont les vagues.
- [ ] Plus loin et plus haut par vent de mer fort (`--wind 14,270`), presque rien par vent de terre (`--wind 5,90`) ; jamais sur les blocs nettement plus hauts que l'eau.
- [ ] Connecté au serveur, sur une plage : même jet de rive (le niveau de l'eau vient alors des colonnes reçues ; vérifié seulement sans erreur, de nuit).

## Eau libre au vent (2026-11-30, étape 5)
Un lac de `world-42` d'environ 1,2 km, au niveau 38 m : `--fly --pos 9150,70,8700 --yaw 90 --pitch -20 --hour 11`. Vue de débogage « eau libre au vent » (`--shore-debug fetch`) : jaune près des rives au vent, de plus en plus bleu sous le vent, lignes à 10 m, 100 m, 1 km…
- [ ] **Lac** par vent fort (`--wind 14,90`) : clapot court, pas de houle ni de bandes d'écume ; un peu plus formé côté sous le vent.
- [ ] **Vent de terre** sur la baie (`--pos 50200,60,8050 --yaw 90 --pitch -30 --wind 8,90`) : mer presque lisse près de la côte, qui se forme en s'éloignant ; vent de mer (`--wind 8,270`) : mer formée jusqu'au bord.
- [ ] En tournant le vent (panneau F3), les cartes se refont en une fraction de seconde, sans saut visible au bord de la fenêtre (vers 740 m).

## Érosion plus rapide, cônes de dépôt tous les 5 pas (2026-12-01)
Monde 42 à l'échelle 1 : avant dans `out/erosion-baseline-42/`, après dans `out/erosion-new-42/` (mêmes noms d'aperçus, plus `compare_shelf_south.png` : avant à gauche, après au milieu, dépôt unique à la fin à droite ; `compare_diff_seafloor.png` : écarts du fond marin, rouge plus haut, bleu plus bas, saturé à ±50 m).
- [x] `elevation.png`, `sediment_thickness.png` et `river_order.png` avant et après : mêmes côtes, mêmes rivières, plateaux continentaux de même allure.
- [ ] Un monde neuf (`generator_version` 26) au serveur : les deltas d'un monde 25 se chargent avec un avertissement, rien d'anormal sur le plateau près d'un delta.

## Qualité de l'horizon (2026-12-01)
Monde 42 à l'échelle 1 (`out/world-42`). Captures dans `out/horizon-q/` : `near-<qualité>.png` (versant à 2 200 m, `--fly --pos 58500,27500 --yaw 300 --pitch -10 --hour 10 --day 172 --clouds 0 --view-distance 512 --horizon-quality low|high|ultra`), `<qualité>.png` (plaine, chaîne à 15–20 km : `--pos 70600,31400 --yaw 285 --pitch -4`) ; l'Élevée à texture dans `near-ultra2.png` et `ultra2.png` ; `compare-near2.png` et `compare-mountain2.png` (Basse, Haute, Élevée de haut en bas).
- [ ] « Paramètres » : liste « Qualité de l'horizon » (Basse, Haute, Élevée) sous « Horizon lointain », grisée sans horizon ; le changement reconstruit l'horizon (court trou pendant le calcul), et le choix est gardé à la relance.
- [ ] Près de la vue (1 à 5 km), Haute puis Élevée prolongent les strates de roche des chunks au lieu des taches de la Basse ; l'Élevée les montre les plus nettes.
- [ ] Loin (15 à 20 km), l'Élevée montre strates et névés à l'échelle du pixel (texels de 32 m) : à juger en mouvement, scintillement ou non.
- [ ] Élevée et Haute : même nombre de triangles (2,7 M au F3) ; aucune différence de relief, seulement de couleurs.
- [ ] Chargement en vol local sur le versant : une dizaine de secondes en Élevée (1 min 40 avant la correction de `far_ground`).
- [ ] Connecté au serveur, en Élevée et dans un lieu jamais vu : temps d'arrivée de l'horizon (environ 7 500 tuiles, 9 Mo) ; les chunks proches s'affichent sans l'attendre.

## Anticrénelage (2026-12-01)
Même versant : `--anti-aliasing off|fxaa|smaa|msaa2|msaa4|msaa8` ; captures `out/horizon-q/aa-<mode>.png` (MSAA 4x : `near-low.png`), détail dans `compare-aa.png`.
- [ ] « Paramètres » : liste « Anticrénelage » sous « Synchronisation verticale » (Désactivé, FXAA, SMAA, MSAA 2x, 4x, 8x ; MSAA 4x par défaut) ; le changement s'applique tout de suite et est gardé à la relance.
- [ ] Chaque mode, y compris sous l'eau et avec les aurores : rien de cassé (bords d'eau, ombres, feuillage ajouré).
- [ ] Coût de chaque mode sur ta carte (F3, GPU), à comparer.

## Premier horizon progressif (2026-12-01)
Connecté à un serveur local, avec un `client-cache/` vide (le mettre de côté), en Élevée : `--connect 127.0.0.1 --horizon-quality ultra`.
- [ ] À l'arrivée, l'horizon apparaît du plus loin au plus près en quelques secondes (silhouette des montagnes lointaines en moins d'une seconde), d'abord en couleurs de sommets, puis les textures de l'Élevée s'y posent, du plus loin au plus près.
- [ ] Pendant ce remplissage, aucun trou durable ni chevauchement visible entre les chunks et le niveau 0 ; une fois fini, l'image est la même qu'avant (déplacements de 512 m sans saut).
- [ ] Changer la qualité ou la distance de vue en jeu : même remplissage progressif.

## À-coups en mouvement, première passe (2026-12-01)
Connecté, en marchant ou en volant en ligne droite (F3 pour le temps d'image).
- [ ] Tous les 512 m (recalage de l'horizon), plus de gel d'une demi-seconde : au pire un léger à-coup ; l'horizon change d'un coup, sans niveau manquant ni trou un instant.
- [ ] Près d'une côte ou d'un lac : les vagues côtières restent justes en avançant (pas de vagues sur la terre, pas de rivage en retard) ; loin de l'eau, plus de saccade périodique.
- [ ] Au changement de chunk (point C, 2026-12-01) : au plus un ou deux à-coups légers ; les colonnes nouvelles apparaissent au bord de la vue sur quelques images, sans trou visible près du joueur.
- [ ] Serveur arrêté en jeu : la fenêtre « Déconnecté » apparaît avec le curseur libre, le bouton « Menu principal » se clique ; de même pour la mort et tout autre dialogue.

## Rivières : largeur et méandres (2026-12-01)
Monde 42 (`out/world-42`) ; vues de dessus avant et après dans `out/rivers-before/` et `out/rivers-after/` (mêmes sites), grandes vues de 2 km dans `out/rivers-wide/`. Vol local : `cargo run -p nascio-viewer --release -- out/world-42 --fly --pos 74600,31000`, puis `--pos 63800,91400` (forêt de plaine) et `--pos 47000,30000` (steppe en pente).
- [ ] Plus aucun ruisseau : la plus petite rivière fait au moins 3 blocs d'eau, même en diagonale ; les grandes se traversent à la nage ou en bateau.
- [ ] En plaine humide, les grandes rivières font de larges boucles de tailles inégales, certaines en Ω, penchées vers l'aval ; des tronçons plus calmes alternent avec des tronçons tortueux.
- [ ] En pente, en steppe sèche ou en climat froid, les rivières serpentent peu ; les torrents ondulent à peine, sans ligne droite parfaite.
- [ ] Aucune rivière ne se recoupe, deux rivières ne se chevauchent pas hors des confluences ; aux confluences, l'affluent arrive sans long segment droit.
- [ ] Au sol, sur une boucle qui remonte la vallée : l'eau ne monte jamais vers l'aval (pas de marche d'eau à contre-pente), les berges et la vallée restent propres.

## Rivières : confluences, embouchures, ripisylve, plages de galets (2026-12-01)
Vues de dessus avant et après sur 7 sites fixes, numérotés pareil dans `out/rivers-before/` et `out/rivers-after/` : 0 petite embouchure sur une plage, 1 embouchure d'un fleuve (delta), 2 confluence qui entrait à contre-courant, 3 affluent qui traversait le cours principal, 4 méandres de plaine, 5 steppe, 6 rivière de plateau. Commande (même ordre des sites) : `cargo run -p nascio-tools --release --bin topview -- out/world-42 --out out/rivers-after --sites 0 --side 16 --at 74176,12192 --at 63200,91100 --at 62784,91392 --at 97590,7540 --at 74592,30976 --at 46300,30000 --at 80384,16576`. Vol local : `--fly --pos` aux mêmes coordonnées.
- [ ] Embouchures (sites 0 et 1) : l'eau de la rivière rejoint la mer sans bande de sable sèche, en s'évasant ; plus de dernière boucle sur la plage ; les berges restent en herbe ou en gravier jusqu'à quelques dizaines de mètres de la mer, puis passent au sable par une lisière effilochée.
- [ ] Fleuve (site 1) : deux bras qui atteignent tous deux la mer, une île basse entre eux ; rien de choquant au sol (marches d'eau, îles à l'eau).
- [ ] Confluences (sites 2 et 3) : chaque affluent arrive en biais vers l'aval, de son côté, sans traverser le cours principal ni le longer en double chenal.
- [ ] Ripisylve (sites 4 et 5) : une bande d'arbres plus dense le long de l'eau, qui s'éclaircit vers l'intérieur sur 25 m ; des saules dans les climats tempérés et froids, même en steppe ; rien en désert chaud.
- [ ] Plages de galets : de temps en temps (une tous les 700 m environ en plaine), un croissant de gravier à l'intérieur d'une boucle serrée, qui descend sous l'eau côté chenal, sans arbre. Exemple : `--pos 74500,33000`.

## Rivières : ripisylve dense, plages de galets visibles, deltas continus (2026-12-01, suite)
Mêmes 7 sites et même commande que la section précédente ; `out/rivers-before/` est l'état du commit précédent, `out/rivers-after/` celui-ci.
- [ ] Le long des rivières, une bande d'arbres dense et continue sur une dizaine de mètres, qui s'éclaircit jusqu'à 30 m ; nettement plus dense que la forêt voisine (site 2), et bien visible en plaine et en steppe (sites 4 et 5, saules).
- [ ] Quelques arbres sur la berge et, au bord même de l'eau, un tronc dans la rivière : l'eau ne traverse pas le tronc (pas d'eau dans sa colonne), et l'on peut le contourner à la nage.
- [ ] Plages de galets : larges croissants de gravier dans les boucles serrées, qui sortent de l'eau d'un bloc à l'arrière ; aucun arbre dessus, ni dans l'eau de leur côté, ni juste derrière. Exemples : `--pos 74500,33000` et `--pos 62610,91190`.
- [ ] Deltas (site 1, et `--pos 75900,31000`) : l'eau de chaque bras rejoint la mer sans bande de sable en travers ; le fond passe d'un coup du gravier au sable près de la mer, sans mouchetis.

## Météo : modèle et animations (2026-12-01)
Commandes : `cargo run -p nascio-tools --release --bin weather -- animate out/world-nascio_dev_2026 --day 100 --days 4 --step-hours 2 --out out/weather` (printemps nord) et `--day 15 --out out/weather-winter` (hiver nord). Chaque image : à gauche la vue « satellite » (nuages bas, moyens et hauts, nuit assombrie), à droite les précipitations (bleu, vert, jaune, rouge de 0,5 à 100 mm par jour ; violet pour la neige) avec les isobares tous les 4 hPa (blanches sous 1 013 hPa). `out/weather/weather.gif`, `frames/`, `sheet.png` ; `climatology.png` pour les moyennes d'un an (`weather climatology`).
- [ ] Les dépressions naissent, avancent vers l'est d'environ 7 km par jour de jeu dans les vents d'ouest et meurent en 1,5 à 3 jours ; aucun saut d'une image à l'autre.
- [ ] Le motif des nuages bouge avec le vent, sans écailles ni grille visibles.
- [ ] Sous les tropiques, des averses en cellules, plus nombreuses l'après-midi sur terre ; les déserts presque toujours dégagés ; la bande polaire toujours couverte, avec de la neige.
- [ ] En hiver nord, de la neige sur les terres du nord ; rien ne se voit à la couture (bords haut et bas, gauche et droite).
- [ ] L'aspect général vous convient (taille des systèmes, part du ciel couvert, fréquence de la pluie) : c'est le moment de régler `[weather]` avant le rendu 3D.

## Météo : transmission et HUD (2026-12-02)
- [ ] En vol libre (`cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly`), le journal dit « weather calibrated in … s » (environ une seconde) ; sous l'horloge, après la pression : le vent (m/s et direction d'où il vient), les nuages (bas, puis moyens et hauts) et les précipitations (« none », ou pluie, neige fondue, neige en mm/jour).
- [ ] Les valeurs changent doucement en se déplaçant ou en laissant passer le temps (`--hour` absent), sans saut ; sous une dépression, la pression baisse de quelques hPa et le vent tourne autour.
- [ ] Connecté au serveur (`cargo run -p nascio-server --release`), le serveur annonce « sky, far ground and weather ready » ; au second démarrage, c'est plus court (calibration en cache dans `server/weather-calibration.bin`). Deux clients au même endroit affichent la même météo.
- [ ] Un client de l'ancienne version est refusé (protocole 24).

## Météo : couches nuageuses et ombres (2026-12-02)
Commande : `cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly` (`--clouds 0.5` force une couverture partout ; `--hour 12`, `--hour 19` pour le jour et le coucher).
- [ ] Le ciel montre des nuages blancs et des trous bleus là où la couverture est partielle, un ciel gris uni sous une dépression, une bande toujours couverte près de la couture ; plus de gris uniforme qui ne dépend que de la caméra.
- [ ] Les nuages défilent lentement avec le vent ; aucun saut toutes les quelques secondes (rafraîchissement de la carte), aucune couture en traversant le bord du monde.
- [ ] Les ombres des nuages courent au sol et sur l'eau, décalées selon le soleil ; sous un ciel couvert, le relief est terne ; au loin, des éclaircies et des zones couvertes se distinguent.
- [ ] Au coucher, les bases des nuages rosissent ; la nuit, les nuages sont noirs et cachent les étoiles, la Lune et les aurores là où ils passent.
- [ ] En montant au-dessus de 2 000 m, la mer de nuages se voit d'en haut, blanche, avec le sol dans ses trous ; plus haut, les cirrus restent au-dessus jusqu'à 8 000 m.
- [ ] Le coût reste acceptable (F3) : la carte est calculée en tâche de fond ; mesuré à environ 0,7 ms de GPU sur la RTX 5060.
- [ ] Captures de référence dans `out/clouds/` (midi, coucher vers l'est et l'ouest, nuit, couvert, ombres, vue d'en haut) : l'aspect vous convient. Dans ce monde de 100 km, l'heure locale change vite avec x : à 30 km à l'est il est déjà le soir, d'où des nuages roses et une bande sombre à l'horizon est en plein midi.

## Météo : pluie, neige, sol mouillé, vent de la mer (2026-12-02)
Commandes : `cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly --pos 33500,37500 --hour 12 --day 100` (forte pluie le jour 100 de l'année de jeu 22 ; l'année change toutes les deux semaines réelles environ), `--pos 32500,5500` (neige), `--pos 33500,400,47000 --pitch -3` (averse vue de loin), ou n'importe où avec `--rain 20` (`--snow 1` pour de la neige). Captures dans `out/rain/`.
- [x] Sous la pluie (validé le 2026-12-02) : des traînées fines inclinées par le vent, qui ne « nagent » pas quand on se déplace ou tourne la tête et ne scintillent pas au loin ; le ciel est gris sombre et la vue raccourcie (quelques km sous une forte pluie).
- [x] Sous la neige : des flocons lents qui ondulent ; en forte neige, la vue tombe sous le kilomètre (validé le 2026-12-02).
- [ ] Par grand vent, la neige tombe à 60° de la verticale au plus (corrigé le 2026-12-02 : elle tombait presque à l'horizontale).
- [ ] Sous un toit ou sous l'eau, plus de particules (en sortant, elles reviennent en un tiers de seconde).
- [x] Vues de loin (validé le 2026-12-02), les averses font des rideaux gris sous les nuages, qui rejoignent leur base ; quelques bords verticaux légers peuvent rester (L32).
- [ ] Après la pluie, le sol reste plus sombre quelques heures de jeu, puis sèche ; la neige n'est pas « mouillée ».
- [ ] Le sol mouillé n'a plus l'air de plastique (2026-12-03) : il reste mat tant qu'il est juste humide ; seul le dessus plat d'un sol trempé reflète un peu le ciel, surtout en regardant au loin (`wet_gloss = 0.2`, l'ancien reflet valait 0.8 ; capture `out/wet/after.png`).
- [ ] La fenêtre « Mer » (F3) coche « vent de la météo » : la mer suit le vent du HUD, sa direction par pas de 15° ; décochée, les curseurs forcent le vent.
- [ ] L'interrupteur « Précipitations » des Paramètres retire les particules, pas le ciel sombre ni le sol mouillé.
- [ ] Le coût vous convient (banc `bench/rain.toml`, avec `--rain 40` puis `--rain 0`) : sur la RTX 3050 du portable, 0,6 à 0,8 ms de GPU de plus sous une forte pluie, p95 de 13,5 ms.

## Météo : nuages en volume (2026-12-03)
Commande : `cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly --day 100 --hour 12` (forte pluie vers 33 500, 37 500 ; nuages épars vers 26 000, 40 000 ; `--cloud-quality low|medium|high`).
- [x] Les nuages en volume vous conviennent : formes, dessous gradués, nuages côté nuit, ombre de la planète sur l'air (validé le 2026-12-02, « C'est parfait »).
- [x] Les ombres au sol ont la forme des nuages en volume, décalées selon le soleil (le soir, à l'opposé du soleil) ; leurs bords sont doux, sans marches. Elles suivent la caméra sans saut ni couture, y compris en traversant le bord du monde. (validé le 2026-12-03)
- [x] Au-delà d'environ 13 km de la caméra, les ombres redeviennent celles des couches 2D (formes différentes, fondu entre 13 et 16 km) : gênant ou non vu d'avion ? (validé le 2026-12-03)
- [x] Sous une averse, les gouttes tombent ; en montant jusqu'à la base des nuages, elles se raréfient, et il n'y en a plus au-dessus ni dans le nuage. Les rideaux de pluie partent de la base des nuages, et les nuages vus à travers la pluie sont voilés. (validé le 2026-12-03)
- [x] « Qualité des nuages » (Paramètres) : Basse remet les couches 2D et leurs ombres, Moyenne et Haute les nuages en volume ; le changement s'applique tout de suite, sans relancer. (validé le 2026-12-03)
- [x] Le coût vous convient (banc `bench/clouds.toml`, `--cloud-quality high|medium|low`) : sur la RTX 3050 du portable, 6,86 ms de GPU en Haute, 5,96 en Moyenne, 5,98 en Basse. (validé le 2026-12-03)
- [ ] À revoir : un pavé gris aux bords verticaux sous le grand nuage, vu de 2 600 m vers le nord depuis 24 000, 40 000 à 16 h 30 (`out/shadow/b1-on.png`) ; il était déjà là avant les ombres en volume (rideau de pluie sur les texels de 390 m de la carte, L32 ?).

## Vol libre : téléportation dans F3 (2026-12-03)
Commande : `cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly`.
- [x] Le panneau F3 montre, sous la vitesse, deux champs x et z et un bouton « Teleport » : la caméra saute à 60 m au-dessus du sol (ou de la mer) du point donné, et le paysage s'y recharge. Une valeur hors du monde est ramenée sur le tore (−10 donne 99 990) ; un champ qui n'est pas un nombre ne fait rien. (validé le 2026-12-03, « Impeccable »)
- [x] Pendant la saisie dans un champ, ZQSD, Espace et Maj ne déplacent pas la caméra. (validé le 2026-12-03, « Impeccable »)
- [x] Connecté à un serveur, ces champs n'apparaissent pas. (validé le 2026-12-03, « Impeccable »)

## Vol libre : souris capturée (2026-12-03)
Commande : `cargo run -p nascio-viewer --release -- out/world-nascio_dev_2026 --fly`.
- [ ] Dès la fin du chargement, la souris est capturée : on regarde autour sans bouton, le curseur est caché.
- [ ] Échap ouvre le menu et libère la souris : les champs de téléportation du panneau F3 et la fenêtre « Mer » sont alors cliquables. En fermant le menu, la souris est de nouveau capturée ; de même avec le chat et les dialogues.
- [ ] En mode dieu, rien ne change : Échap quitte le mode dieu, la souris reste capturée.

## Vérifications plus anciennes encore ouvertes
- [ ] Chantier 4 (`roadmap-serveur.md`, « Reste à faire ») : en `--fly` puis en réseau, horizon identique à l'ancien et sans couture, ciel en 125², sol lointain ; un client lancé hors du dépôt (`.exe` copié ailleurs) se connecte sans dossier de monde.
