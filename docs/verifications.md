# Vérifications à l'écran

Ce que l'auteur doit encore regarder lui-même, à l'écran, parce que ni les tests ni les captures automatiques ne le couvrent. La liste s'allonge à chaque étape ; on coche une ligne une fois vue, et on note ce qui ne va pas dans `limites.md` ou la feuille de route.

## Préparer l'essai
- Serveur sur le monde de référence, à un point fixe : `cargo run -p nascio-server --release -- out/m2/world-42 --data out/server/data --open-registration --spawn-xz 58200,38600` (forêt de l'étape 0 du lointain).
- De jour : dans la console du serveur, `time 12` (midi à λ = 0, à l'arrêt) ; le midi local se trouve vers x = 0. `time real` revient au temps réel.
- Pour voler : `god <nom> on`, puis `fly <nom> on` ; `teleport <nom> <x> <z> [y]` pour se placer.
- Client : `cargo run -p nascio-viewer --release -- --connect 127.0.0.1:7777`, distance de vue 2 048 m (Paramètres). F3 montre les colonnes, les quads et le temps d'image.

## Lointain réduit envoyé par le serveur (étape 1, 2026-11-29)
- [ ] **Traversée d'un anneau en vol**, à 1 024 m (colonnes complètes ↔ cellules de 4) puis à 2 048 m : voler en ligne droite quelques kilomètres, à basse altitude (50 à 100 m) puis plus haut. Attendu : pas de trou qui s'ouvre puis se referme, pas de colonne qui clignote ; un changement de niveau visible au plus comme un léger saut de détail, à 64 m près (hystérésis).
- [ ] **Va-et-vient sur la limite** : faire des allers-retours de 50 m de part et d'autre d'une limite d'anneau. Attendu : rien ne change (la colonne garde son niveau dans la marge).
- [ ] **Limite des 1 024 m de près** (L22) : se poser sur un relief marqué (falaise, rive, lisière) à environ 1 000 m d'un point, et regarder la jonction entre colonnes complètes et cellules de 4. Attendu : au plus une marche de 4 m, sans fente ni face manquante (les jupes cachent les fentes).
- [ ] **Côte et lac au loin** : une côte ou un grand lac entre 1 et 2 km. Attendu : l'eau ne recule ni n'avance de façon gênante par rapport aux colonnes complètes, sa teinte reste continue (la profondeur d'une cellule est maintenant la plus grande de ses colonnes).
- [ ] **Édition vue de loin** : avec un second client (ou un bot) à plus de 1 km, construire un mur visible. Attendu : le mur apparaît grossi chez l'observateur, quelques secondes après, sans trou autour de la colonne.
- [ ] **Arrivée** : à la connexion, le sol autour du joueur puis tout le lointain apparaissent en quelques secondes, et les colonnes complètes s'affinent ensuite du plus proche au plus loin (13 s au budget de 1 Mio/s en forêt).
- [ ] **Vol libre local** (`cargo run -p nascio-viewer --release -- out/m2/world-42 --fly`) : même image qu'avant l'étape (les chunks grossis sont produits sans remplissage, au résultat identique).

## Mémoire du client (étape 2, 2026-11-29)
- [ ] **Éditions variées dans un même chunk** : en mode dieu, poser à la suite une dizaine de sortes de blocs différentes (la barre en compte 10) dans un petit volume, en casser, en reposer. Attendu : chaque bloc s'affiche tel que posé, rien ne change ailleurs dans le chunk (les chunks sont maintenant gardés emballés, et une nouvelle sorte de bloc élargit leurs indices).
- [ ] **Creuser et marcher** : creuser un puits de quelques chunks de profondeur et marcher dans les galeries. Attendu : collisions et affichage comme avant.
- [ ] **Mémoire** : F3 n'affiche pas la mémoire ; avec le moniteur système, le client à 2 048 m en forêt doit tenir vers 1,2 Go (1,75 Go avant).

## Vérifications plus anciennes encore ouvertes
- [ ] Chantier 4 (`roadmap-serveur.md`, « Reste à faire ») : en `--fly` puis en réseau, horizon identique à l'ancien et sans couture, ciel en 125², sol lointain ; un client lancé hors du dépôt (`.exe` copié ailleurs) se connecte sans dossier de monde.
