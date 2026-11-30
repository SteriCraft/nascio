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

## Vérifications plus anciennes encore ouvertes
- [ ] Chantier 4 (`roadmap-serveur.md`, « Reste à faire ») : en `--fly` puis en réseau, horizon identique à l'ancien et sans couture, ciel en 125², sol lointain ; un client lancé hors du dépôt (`.exe` copié ailleurs) se connecte sans dossier de monde.
