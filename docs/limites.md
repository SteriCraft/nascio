# Limites connues

Ce que le code fait mal ou ne fait pas encore, et que l'on a choisi de garder pour l'instant. Une entrée par limite : ce qu'on observe, d'où elle vient, ce qu'il faudrait pour la lever. Les travaux à faire sont dans les feuilles de route (`roadmap.md`, `roadmap-serveur.md`), qui renvoient ici par numéro.

Quand une limite est levée, on retire son entrée et on note la levée dans `decisions.md`. Les numéros ne sont pas réutilisés.

## Monde et génération

**L1. L'horizon ignore les éditions des joueurs.** Les tuiles d'horizon et le sol lointain montrent le monde généré : une montagne rasée reste visible au loin jusqu'au chargement de ses chunks. Les tuiles sont statiques, calculées une fois et gardées dans le cache disque du client. Pour la lever : invalider les tuiles par région éditée. Source : `decisions.md` (2026-11-18), spec §7.

**L2. Les porphyres de la graine 42 sont aux trois quarts sous la mer** (arcs insulaires). Depuis la version 20, leurs chapeaux de cuivre et l'uranium en front d'oxydation ne restent qu'à terre (contexte `land`), mais le cuivre profond reste rare à terre. C'est un trait de la tectonique de cette graine, pas un défaut de code. Source : `reports/gisements-surface.md`.

## Visualiseur et rendu

**L4. `DeviceLost` (Vulkan)** : vu une fois sur quatre lancements du visualiseur connecté, puis dans l'atelier (2026-11-21), suivi d'une panique de wgpu (swapchain, tampons). Relancer suffit. Cause non établie (pilote ou GPU) ; essai possible sous DX12 (`$env:WGPU_BACKEND = 'dx12'`). Source : `reports/chantier-5.md` §5.5.

**L5. Le panneau F3 n'a pas la souris pendant le jeu connecté**, puisque la souris est capturée. Échap la libère.

**L6. La vitesse de vol affichée (molette) n'est pas plafonnée** à `fly_max_speed` ; la physique, elle, la plafonne à 120 m/s.

## Réseau et serveur

**L9. Le statut d'administrateur n'était lu qu'à la connexion** — levée le 2026-11-30 : le mode dieu se demande par `/god`, dont le serveur vérifie le statut à chaque commande ; un `admin` donné en console vaut tout de suite (le client ne lit plus `ServerHello.admin`).

**L10. Un client qui plantait gardait son compte 30 s** — levée le 2026-11-30 : une connexion avec le bon secret prend la place de la session encore ouverte (l'ancienne reçoit `Kick` « connected elsewhere », son joueur est sauvé, puis la nouvelle entre). Sans reconnexion, le corps reste jusqu'au délai d'inactivité de QUIC (30 s), jugé acceptable par l'auteur.

**L11. Des connexions échouent pendant une arrivée en masse.** À 500 bots, 8 % des connexions dépassent les 10 s d'attente du `ServerHello`, même à 10 arrivées/s avec des comptes existants ; les échecs commencent vers 220 joueurs. Hypothèse non vérifiée : le hachage Argon2id de la connexion (au plus la moitié des cœurs) passe après la génération des colonnes. À mesurer avant un serveur public. Source : `reports/chantier-5.md`, mesure à 500 bots.

**L12. Avec `swarm`, le serveur n'applique qu'environ 85 % des pas** (235 000 par 10 s pour 276 000 attendus à 460 joueurs), alors que les bots envoient bien 60 commandes/s. Hypothèse : des commandes attendent une colonne que le serveur n'a pas encore chargée (bots à 4 m/s vers du terrain neuf). Les tests avec un vrai client (`prediction`, `journey`) ne montrent aucun écart. Source : idem.

**L13. `swarm` calcule sa position sans physique.** Quand le serveur arrête un bot contre le relief, les deux positions divergent, et une partie de ses éditions est refusée pour portée (5 à 9 m des yeux). C'est un défaut de l'outil, pas du serveur.

**L14. Le certificat est accepté au premier usage.** Le client épingle le certificat de la première connexion à une adresse (`known_servers.toml`). C'est suffisant en réseau local, pas pour un serveur public : il faudra par exemple une empreinte publiée par le site. Source : spec §8.7.

**L15. Le mot de passe est en clair dans `client-settings.toml`**, à côté de l'exécutable du client, enregistré après une connexion réussie. Les joueurs passeront par les jetons du site ; le secret reste surtout pour les administrateurs. Source : `reports/chantier-interfaces.md`.

**L16. Le cache disque des colonnes du client a des angles morts** (étape 6 du lointain, 2026-11-29). Une édition fait renvoyer ses 3 × 3 colonnes, même celles dont les blocs n'ont pas changé. Une sauvegarde de `deltas/` restaurée garde son identifiant d'historique alors que ses numéros d'édition reprennent plus bas : un client pourrait garder une colonne périmée (supprimer `deltas/history-id` en restaurant). Un second client lancé depuis le même dossier se passe du cache de colonnes (verrou). La liste `Kept` coûte environ 12 octets par colonne citée. Source : `reports/lointain-mesures.md`, étape 6.

**L17. Le feuillage ajouré coûte surtout dans les ombres.** Mesuré sur le portable à fréquence fixe (1 400 MHz), forêt à 1 024 m avec les niveaux de détail : rayon de découpe 4 colonnes +1,1 ms de GPU en moyenne et +3,1 ms au p95 par rapport au feuillage opaque, rayon 3 +0,9 et +2,5 ms ; p95 du temps d'image 12,6, 11,5 et 8,5 ms, tous sous le seuil de 16,7 ms. Pour la lever : réduire le rayon (`[render] foliage_cutout_chunks`), ou projeter les ombres du feuillage sans découpe. Source : `reports/banc-2026-11.md`.

**L18. Une édition remaille des colonnes entières**, pas seulement le chunk 32³ touché (et ses voisins de bord). Mesuré sur world-42 : 0,37 ms par chunk, 1 à 3 ms par colonne sur un cœur ; le gain ne valait pas de ranger les maillages d'une colonne par chunk et de fusionner les requêtes qui se remplacent. Pour la lever : `Slot::Ready` par `cy`, et des requêtes de remaillage qui portent leurs `cy`. Source : `decisions.md` (2026-11-19).

**L21. Le lointain est grossi.** Au-delà de max(256 m, vue / 3), les chunks sont maillés en cellules de 2 blocs, au-delà de max(512 m, 2 × vue / 3) de 4 (`decisions.md`) : les couronnes y sont un peu plus clairsemées (la règle de la moitié), les troncs isolés et les couches de neige disparaissent, le relief marche par 2 ou 4 m, et la limite d'une cellule voisine est estimée sur le seul bloc de bordure du chunk. Les éditions des joueurs se voient grossies au loin. Pour l'atténuer : des distances plus grandes (`[render] lod_distances_m`), ou une règle de solidité propre au feuillage.

**L22. Le lointain envoyé par le serveur est approché à ses bords.** Une colonne complète voisine d'une colonne lointaine prend sa bordure dans les cellules de celle-ci : exacte en cellules là où le chunk voisin a été envoyé, de la bonne matière (solide, fluide, air) mais d'un autre bloc ailleurs ; ses faces vers la colonne lointaine suivent donc le relief grossi : une marche de 2 m peut se voir à la limite des 512 m (cellules de 2 depuis le 2026-11-30), de 4 m à celle des 1 024 m. Une édition lointaine arrive grossie, et après les colonnes proches qui manquent. Les cellules de 8 m ne servent pas tant que la vue s'arrête à 2 048 m, et la vue à 4 096 m attend le regroupement des chunks par région. Pour l'atténuer : un anneau de colonnes complètes plus large (`[[rings]]`), au prix des octets et de la mémoire. Source : `decisions.md` (2026-11-29), `reports/lointain-mesures.md`.

**L23. Les régions regroupées coûtent un peu de GPU et quelques à-coups.** Au-delà de 512 m, les chunks sont dessinés par régions de 160 m (`decisions.md`, 2026-11-29) : leurs boîtes englobantes écartent moins finement ce qui est hors du champ et des ombres (+0,4 ms de GPU au banc en forêt), et les images où arrivent des fusions de régions coûtent plus au fil principal (p95 12,6 → 15,8 ms). Une colonne regroupée prend le niveau de détail du centre de sa région : la limite d'un niveau de détail suit les régions, en marches de 160 m. En vol local (`--fly`), une région qui change se fusionne en régénérant ses 25 colonnes. Pour l'atténuer : limiter les fusions reçues par image, des boîtes par chunk pour les ombres, ou `[render] region_from_m` plus grand. Source : `reports/lointain-mesures.md`, étape 3.

**L24. La vue de 4 096 m coûte cher en vol local.** À 4 096 m, le vol local (`--fly`) dessinait 23 M de quads ; depuis la pleine résolution plafonnée à 512 m (2026-11-30), 9,8 M et 19,6 ms par image sur le portable (35 avant). Les passes d'ombre ne sont pas comptées dans le temps GPU du banc ; le chargement des 51 000 colonnes générées sur place prend environ une minute. En réseau, les cellules de 8 m du serveur divisent les quads par deux. Chaque changement de colonne de la caméra repasse toutes les colonnes (p95 du fil principal 37 ms). Pour l'atténuer : des cellules de 16 m au loin, le tracé indirect multiple, des passages complets étalés sur plusieurs images. Source : `reports/lointain-mesures.md`, étape 4.

## À savoir pour lire les mesures et déployer

- Les p50 et p99 des lignes du serveur portent sur les **60 dernières secondes** (1 200 ticks), pas sur 10 s : une mesure doit laisser au moins 60 s de régime établi après l'arrivée des joueurs (`swarm --ramp 10 --duration 90`).
- La mémoire résidente du visualiseur varie de plusieurs centaines de Mo d'un essai à l'autre selon l'ordre d'arrivée des colonnes (serveur neuf ou cache chaud) et ce que l'allocateur garde : comparer dans les mêmes conditions (serveur neuf à chaque essai), et répéter.
- `swarm` et le serveur sur la même machine se gênent : les bots manquent de CPU, et le serveur fabrique lui-même la plupart des pas. Mesurer avec les bots sur une autre machine.
- Le serveur écoute par défaut sur `127.0.0.1:7777` et refuse `server_id = "dev"` (ou vide) hors adresse locale : un serveur public doit passer `--bind 0.0.0.0:7777 --server-id <nom>`.

**L25. Le cache disque du serveur a un seul verrou.** Les fils de génération écrivent leurs colonnes l'une après l'autre : le premier passage coûte environ 7 % de plus (86 s de fil au lieu de 80 pour le disque de 2 048 m). La génération anticipée ne couvre que les colonnes complètes autour des sites (`prefetch_spawn_m`), et celle devant les joueurs rapides n'est pas mesurée. Une colonne gardée par un client peut porter une édition perdue par le serveur (coupure de courant avant la synchronisation du journal, 50 ms au plus) ; le cache du serveur, lui, n'écrit une colonne que si sa version n'a pas bougé pendant sa lecture. Pour l'atténuer : un verrou par paquet, un rayon anticipé plus grand. Source : `reports/lointain-mesures.md`, étape 7.
