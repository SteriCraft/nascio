# Feuille de route — Phase « Serveur et réseau »

Plan présenté le 2026-11-18 ; travail de nuit autonome demandé par l'auteur le même jour (étapes dans l'ordre, un rapport et un commit par étape dans `docs/reports/`, pas de push, spec inchangée : texte proposé dans `docs/reports/spec-proposee.md`).

Hypothèses de travail (questions du plan restées ouvertes, à confirmer par l'auteur) :
- hébergement Linux, une machine de 8 à 16 cœurs, 1 Gbit/s en sortie (100 Mbit/s garantis au moins) ;
- fenêtre de perte des éditions : un tick (50 ms) ;
- cible de charge : 500 joueurs dans un rayon de 200 m, 2 000 inscrits ;
- horizon servi en tuiles précalculées par le serveur (le client ne génère rien) ;
- client construit à partir du visualiseur, rendu partagé dans une bibliothèque.

## C0 — Correction de la compaction
Le fichier de région est synchronisé (`fsync`) avant le renommage, le dossier après (Unix), et le journal n'est supprimé qu'ensuite. **Validation** : tests verts, ordre des opérations testé.

## S0 — Mesures
Tailles et vitesses des codecs de chunks sur le monde de référence (v1, plages varint, palette compactée par bits, avec ou sans compression générique) ; coût du `fsync` seul ou groupé ; modèle de débit d'une bataille ; texte proposé pour la spec §7 « Réseau ». **Validation** : rapport chiffré, décisions consignées.

## S1 — Durabilité des deltas
Journal global en ajout seul (WAL) générique, validation groupée (un `fsync` par intervalle), LSN et CRC par enregistrement, points de reprise synchronisés dans les fichiers de région, segments du journal supprimés une fois couverts. Tests de crash (troncature, enregistrement déchiré, arrêt brutal). **Validation** : aucune perte au-delà d'un intervalle ; débit d'éditions mesuré.

## S2 — Protocole
Crate `nascio-protocol` : codec de chunks v2, messages, poignée de main (version, `generator_version`, empreinte, table des blocs, heure UTC), tests d'aller-retour `proptest`. **Validation** : tailles conformes à S0, tests verts.

## S3 — Serveur minimal
Crate `nascio-server` : QUIC, tick de 20 Hz, cache des chunks encodés partagé, diffusion par intérêt avec budget, éditions avec autorité et journal. **Validation** : un client et un bot voient la même édition.

## S4 — Client
Rendu extrait du visualiseur, client réseau, tuiles d'horizon, cache disque. **Validation** : même rendu que le visualiseur.

## S5 — Entités
États répliqués (priorité, quantification, différences), prédiction et interpolation, collision minimale. **Validation** : mouvement fluide jusqu'à 150 ms de latence.

## S6 — Charge
Bin `swarm` : 500 bots dans un rayon de 200 m. **Validation** : p99 du tick < 50 ms, débit par client ≤ budget.

## S7 — Comptes et sécurité
Comptes (argon2), limites de débit, contrôles de portée et de vitesse, console d'administration. **Validation** : abus refusés et journalisés.

## Chantiers après S7

### Chantier 5 — Mouvement autoritaire — **clos (2026-11-19)**
Le serveur simule les joueurs (crate `nascio-physics` partagée), le client prédit et réconcilie, le visualiseur connecté marche, nage, court, vole (administrateurs) et meurt ; spec §8.4bis. Rapport : `docs/reports/chantier-5.md`.
- Commits : 27080e1 (5.1 physique), 31b7f47 (5.2 protocole v9), bc14176 (5.3 serveur, v10), 40679c5 (5.3bis dernière position, expulsion, point obstrué), e58749b et 7530464 (5.4 prédiction, v11, renumérotation), 9c502f8 (5.5 visualiseur), b461e05 (vol par double Espace, v12), 0083c5a (5.6 tests de bout en bout), 88cef5e (spec), 3ce27eb (mesure à 500 bots).
- **Validation** : tests `movement`, `rules`, `arrival`, `prediction` et `journey` verts (marche sans correction, saut de 1,21 m, portée de 5 m, mort et réapparition, nouveau tirage d'un point obstrué) ; 460 joueurs avec de vraies commandes depuis une seconde machine : mouvement p99 < 3 ms, tick p99 ≈ 8 ms, 0,5 à 0,8 % de pas sans commandes.

### Téléportation — fait (2026-11-26)
Commande `teleport` (console, chat des administrateurs `/teleport [nom] <x> <z> [y]`, glisser d'un joueur sur la carte de la fenêtre), protocole 16 ; spec §8.4bis. **Validation** : tests `teleport` (arguments, surface) et `rules` (refus, chat, nom, console, couture), `a_teleportation_snaps_and_ignores_older_states` (client) ; essai de l'auteur.

## Reste à faire
Les limites détaillées sont dans `docs/limites.md` (numéros L…). Cocher ou retirer une ligne quand elle est faite.

**Essais de l'auteur** (reportés après le chantier 5) :
- [ ] Chantier 4 : à l'écran, en `--fly` puis en réseau, horizon identique à l'ancien et sans couture, ciel en 125², sol lointain ; un client lancé hors du dépôt (`.exe` copié ailleurs) se connecte sans dossier de monde. Le cache disque est déjà vérifié par un test.
- [x] Chantier « Interfaces » : fenêtre du serveur (carte, console, graphiques, joueurs, bannis), boîte de démarrage, menu du client, scan du réseau local, chat, paramètres et menu en jeu. Validé par l'auteur le 2026-11-19 : suffisant en l'état.

**Avant un serveur public** :
- [ ] Mesurer et corriger les échecs de connexion pendant une arrivée en masse (L11).
- [ ] Remplacer la confiance au premier usage du certificat (L14).
- [ ] Confirmer les hypothèses de travail du début de ce fichier (hébergement, fenêtre de perte, cible de charge).
- [ ] Déployer avec `--bind 0.0.0.0:7777 --server-id <nom>` (le serveur refuse `dev` hors adresse locale) ; mesurer toujours avec les bots sur une autre machine.
- [ ] Connexion par jetons émis par le site (décision du 2026-11-18, à faire avant toute ouverture) : le mot de passe en clair de `client-settings.toml` ne restera que pour les administrateurs (L15).
- [ ] Horizon invalidé par région éditée, si les chantiers des joueurs doivent se voir de loin (L1, voir `roadmap.md`).

**Débit des colonnes et lointain** (pistes notées le 2026-11-28, après le passage de la vue à 2 048 m ; non chiffrées sauf mention ; dans cet ordre) :
- [x] Mesurer l'état de départ avec `netbot` à 2 048 m (fait le 2026-11-29, `reports/lointain-mesures.md`) : 0,4 à 3,2 Ko par colonne selon le biome (forêt : 38,7 Mo pour le disque) ; remplissage en 36 s, limité par le budget ; sans budget, 10 s, limité par la génération (7 à 9 ms par colonne, quel que soit son contenu) ; 2,7 Go de mémoire pour le miroir décodé d'un client.
- [x] **Dictionnaire zstd** pour les colonnes — mesuré le 2026-11-29 (`netbench dict`, `reports/lointain-mesures.md`, étape 5) : 2 % sur les colonnes complètes, 8 à 18 % sur les lointaines, loin des 30 à 50 % attendus (le codec v2 laisse peu de redondance). Reporté par l'auteur aux optimisations potentielles (ci-dessous).
- [x] Niveau zstd plus élevé — fait le 2026-11-29 (à valider) : niveau 19 (colonnes complètes −12 %, +0,5 ms de construction payée une fois) ; forêt à 2 048 m 13,2 → 11,8 Mo.
- [x] Colonnes déjà vues par le client non renvoyées — fait le 2026-11-29 (à valider ; protocole 20 ; `reports/lointain-mesures.md`, étape 6) : cache disque des colonnes chez le client, version par colonne, annonce (`Have`) et colonnes citées au lieu d'envoyées (`Kept`) ; seconde connexion en forêt en 0,4 s au lieu de 12,1 à 2 048 m, 0,7 s au lieu de 27,9 à 4 096 m, sans octet de colonne ni génération (L16).
- [x] **Lointain réduit** (étape « Prochaine étape » de `roadmap.md`) — fait à 2 048 m (2026-11-29, à valider ; protocole 19 ; `reports/lointain-mesures.md`) : colonnes complètes jusqu'à 1 024 m, colonnes lointaines en cellules de 4 m jusqu'à 2 048 m et de 8 m au-delà, dans un cache à part, produites sans remplir les chunks ; en forêt, 13,2 Mo au lieu de 38,7, remplissage en 13 s au lieu de 36 au budget de 1 Mio/s, 7,2 s au lieu de 10,1 sans budget, miroir du client 0,7 Go au lieu de 2,7 (L22).
- [x] Cache disque des colonnes compressées sur le serveur, clé (colonne, version), et génération anticipée — fait le 2026-11-30 (à valider ; `reports/lointain-mesures.md`, étape 7) : après un redémarrage, remplissage de 2 048 m en 0,5 s au lieu de 8,2 s, sans génération ; 1 024 m autour des sites d'apparition construits au démarrage (première arrivée 4,7 s au lieu de 8,8), colonnes complètes devant les joueurs rapides (L25).
- [x] Taille du cache comptée en octets, selon le nombre de joueurs — fait le 2026-11-30 (`cache_mb_per_player`, entre `cache_mb` et `cache_max_mb`).
- [x] **Revoir le budget par client** — fait le 2026-11-30 (`reports/lointain-mesures.md`, étape 9) : gardé à 1 Mo/s par l'auteur. À reprendre avant un serveur public : une sortie totale du serveur partagée entre les clients, une fois la capacité du lien connue.

**Améliorations repérées** :
- [x] Statut d'administrateur pris en compte sans reconnexion (L9) — fait le 2026-11-30 : commande `/god`, statut vérifié à chaque commande.
- [ ] `swarm` avec la physique des joueurs, pour expliquer les pas manquants (L12, L13).
- [x] Cache disque des colonnes dans le client (fait le 2026-11-29, étape 6 du lointain ; angles morts : L16).
- [x] Libérer plus vite le compte d'un client qui a planté (L10) — fait le 2026-11-30 : reprise de session.

**Optimisations potentielles (pour plus tard)** :
- [ ] **Dictionnaires zstd** pour les lots de colonnes (décision de l'auteur, 2026-11-29) : un dictionnaire pour les colonnes complètes, un pour les colonnes lointaines (64 Kio chacun), entraînés sur un échantillon déterministe de colonnes du monde (tiré de la graine, tous biomes, couture comprise) et propres à un `generator_version` ; identifiant dans le `ServerHello`, téléchargés une fois et gardés dans `client-cache/` comme le ciel. Gain mesuré avec le niveau 19 : −2 % sur les colonnes complètes, −14 % sur les lointaines (environ 0,4 Mo sur 11,8 en forêt à 2 048 m, environ 1 Mo sur 22 à 4 096 m). Mesure et outil : `netbench dict`, `reports/lointain-mesures.md`, étape 5.
