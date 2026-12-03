# Spécification technique du monde — Nascio

Ce document fait autorité. Toute modification se fait avec l'accord de l'auteur et est consignée dans `docs/decisions.md`.
Les valeurs numériques marquées *(config)* sont des valeurs par défaut, modifiables dans la configuration TOML du monde.

---

## 1. Repère et topologie

### 1.1 Axes
- **x** : vers l'est.
- **y** : vers le haut (vertical, non périodique). Le niveau de la mer est à `y = 0`.
- **z** : vers le **sud**. Le nord correspond donc à −z. Ce choix suit la convention de Bevy (y vers le haut, repère direct).
- `WORLD_SIZE = 100_000` blocs (1 bloc = 1 m). x et z appartiennent à `[0, 100 000)` et sont **périodiques**.

### 1.2 Mathématiques du tore (`nascio-core::torus`)
- `wrap(v) = v.rem_euclid(WORLD_SIZE)`.
- `delta(a, b)` : la différence signée la plus courte de a vers b. On calcule `d = (b − a).rem_euclid(S)`, puis on retranche S si `d > S/2`.
- `distance`, voisinage et interpolation passent tous par ces fonctions.
- Les versions entières (`i32`) et flottantes (`f64`) sont toutes deux disponibles.

### 1.3 Chunks
- Chunks **cubiques de 32³**. `ChunkPos { cx, cy, cz }` avec `cx, cz ∈ [0, 3125)` (périodiques) et `cy: i32` sans limite.
- 100 000 = 32 × 3 125 : le monde boucle sur un nombre entier de chunks.
- Positions de bloc : `i32`. Position locale dans le chunk : `u8` (0..32).

### 1.4 Grilles macro (alignées sur les chunks)
| Grille | Taille de cellule | Résolution | Usage |
|---|---|---|---|
| Tectonique | 160 m (5 chunks) | 625 × 625 | plaques, croûte, relief initial |
| Hydrologie / relief fin | 32 m (1 chunk) | 3 125 × 3 125 | érosion, rivières, lacs, altitude finale |
| Climat | 160 m | 625 × 625 | température, précipitations, vents, courants |

Toutes les grilles sont périodiques sur les deux axes. L'échantillonnage à une position quelconque se fait par interpolation **bicubique périodique**, ou bilinéaire quand c'est suffisant.
Pour itérer vite, le CLI doit pouvoir générer à **résolution réduite** avec les mêmes paramètres physiques. Les facteurs de réduction doivent diviser 625 pour que les grilles restent alignées sur les chunks : **1/5** (125² pour la tectonique et le climat, 625² pour l'hydrologie) et **1/25** (25², 125²) pour les tests rapides.

---

## 2. Latitude, longitude, temps

### 2.1 Latitude (répartition équivalente à une sphère)
- `d(z) = (50 000 − z) / 50 000`, compris dans [−1, 1]. `z = 0` (≡ 100 000) est la **ligne des pôles** (« la couture »), et `z = 50 000` est l'équateur.
- **`φ = asin(d)`**. φ > 0 dans l'hémisphère nord (z < 50 000) et φ < 0 dans l'hémisphère sud.
- La **distance à la couture** vaut `s = min(z, 100 000 − z)`, d'où `|d| = 1 − s/50 000`.
- Repères : cercle polaire (66,56°) à s ≈ 4 125 m ; tropiques (23,44°) à environ 19 890 m de l'équateur. Les tropiques couvrent environ 40 % du monde, comme sur Terre.
- Traverser la couture fait passer φ de +90° à −90°. Toutes les grandeurs physiques doivent rester **continues** à cet endroit, comme expliqué ci-dessous.

### 2.2 Longitude
- `λ = 360° · x / 100 000`. Une heure de décalage solaire correspond à environ 4 167 m.

### 2.3 Temps du jeu (déterministe, lié à l'horloge réelle)
- `GAME_EPOCH` : un instant UTC fixé dans la configuration du monde. `t` est le nombre de secondes réelles écoulées depuis `GAME_EPOCH`.
- **1 jour = 3 600 s réelles. 1 an = 365 jours** (environ 15,2 jours réels).
- `day_index = floor(t / 3600)`, `day_frac = (t mod 3600) / 3600`.
- `year = floor(day_index / 365)`, `N = (day_index mod 365) + day_frac`. N est le jour de l'année, **continu**, dans [0, 365).
- « L'heure du jeu » de référence est l'heure solaire de la longitude 0 (x = 0).
- Heure solaire locale : `local_frac = fract(day_frac + λ/360)`. Angle horaire : `H = 2π · local_frac − π` (midi local quand H = 0).
- **Temps réglé par le serveur** (`TimeFlow`) : l'administrateur peut remplacer le temps réel par un instant ancré sur l'UTC, `t = t₀ + (u − u₀) · r`, où `u` est l'UTC du serveur, `t₀` le temps du jeu choisi à l'instant `u₀` et `r` la vitesse (0 : figé, 1 : normale, 3 600 : un jour par seconde). Le temps reste une fonction de l'UTC : aucune horloge interne. Ce réglage n'est pas sauvegardé (temps réel à chaque démarrage). Le serveur l'envoie dans son hello et à chaque changement ; tous les joueurs voient le même instant, et le client ne peut pas le modifier.

### 2.4 Astronomie
- Obliquité **ε = 23,44°**, fixe pour tous les mondes.
- Déclinaison : `δ(N) = −ε · cos(2π (N + 10) / 365)`.
- **Déclinaison effective**, qui annule les saisons près de la couture :
  `δ_eff = δ · w(s)`, avec `w(s) = smoothstep(0, S_FADE, s)` et `S_FADE = 3 000 m` *(config)*, soit φ ≈ 70°.
  Sur la couture, c'est un équinoxe permanent, ce qui rend la hauteur du soleil continue d'un hémisphère à l'autre.
- Hauteur géométrique du soleil : `sin e = sin φ · sin δ_eff + cos φ · cos δ_eff · cos H`.
- Azimut : formule standard. Le soleil se lève à l'est (+x) dans les deux hémisphères.

### 2.5 Bande crépusculaire de la couture (rendu uniquement)
La **direction** du soleil ne peut pas être continue à travers la couture. Au nord, le soleil de midi est au sud. Après la traversée, il est au nord, puisqu'on continue de marcher vers le nord. On cache donc le soleil sous l'horizon autour de la couture.
- Hauteur visible : `e_vis = e − r(s) · (E_max(s) + 4°)`, avec :
  - `r(s) = 1 − smoothstep(S_DARK, S_LIGHT, s)`, `S_DARK = 1 000 m`, `S_LIGHT = 2 000 m` *(config)* ;
  - `E_max(s) = 90° − |φ(s)| + ε · w(s)`, qui majore la hauteur de midi.
- Garanties, à vérifier par des tests :
  - pour `s ≤ S_DARK`, `e_vis ≤ −4°` à tout instant ;
  - pour `s ≥ S_LIGHT`, `e_vis = e` ;
  - `e_vis` est continue en s et en t.
- Éclairage :
  - l'intensité de la lumière directionnelle est une fonction continue de `e_vis`, nulle pour `e_vis ≤ 0` (fondu entre 0 et +10°). **Elle est donc nulle dans la bande : aucune ombre** ;
  - la couleur du ciel et la lumière ambiante sont des fonctions continues de `e_vis` (crépuscule civil, nautique, nuit) ; la lumière du ciel monte de −6° à +10° ;
  - la hauteur du soleil est calculée **par pixel** (position du fragment), et non une fois pour toute la scène à la caméra ;
  - la bande ne sert qu'à cacher le retournement de la **direction** du soleil (ombres, reflets, disque), visible près de la caméra ; la hauteur `e` y est continue (équinoxe permanent). Elle s'efface donc avec la distance sur le relief (entre la moitié de la distance où le relief commence à se fondre dans le sol lointain et cette distance), et le sol lointain ne l'a pas : vue de loin, elle ferait un trait sombre ;
  - les aurores ne sont plus calculées ici : voir §2.7.
- Le **climat** utilise `e` et `δ_eff` (insolation physique), pas `e_vis`. Près de la couture, l'insolation tend de toute façon vers 0.

### 2.6 Insolation journalière moyenne (climat)
`Q = (S0/π) · (h0 · sin φ · sin δ_eff + cos φ · cos δ_eff · sin h0)`, avec `h0 = arccos(clamp(−tan φ · tan δ_eff, −1, 1))` et `S0 = 1361 W/m²`.

### 2.7 Bande nuageuse polaire et aurores
La couture est cachée sous un **couvert nuageux permanent**. Ni le soleil, ni la Lune, ni les étoiles n'y sont visibles, ce qui évite la discontinuité de la voûte céleste.
- **Couverture minimale** : `c_min(s) = 1 − smoothstep(S_LIGHT, S_CLEAR, s)`, avec `S_CLEAR = 3 000 m` *(config)*. Le couvert est opaque (`c = 1`) pour `s ≤ S_LIGHT`, c'est-à-dire partout où `e_vis ≠ e`.
- **Couverture rendue** : `c = max(c_min, c_météo)`. La météo locale peut ajouter des nuages, mais jamais en retirer dans la bande.
- `e_vis` (§2.5) est conservé : la lumière diffuse sous les nuages reste une fonction continue de `e_vis` (jour gris, nuit noire).
- **Aurores** : rideaux lumineux situés géographiquement sur un anneau au bord de la bande, à haute altitude, et visibles de loin à l'horizon. Les repérer indique qu'on approche du pôle.
  - Intensité en un point de l'anneau : `a(s) = smoothstep(S_CLEAR, S_AUR, s) · (1 − smoothstep(S_AUR, S_AUR_OUT, s))`, avec `S_AUR = 3 500 m` et `S_AUR_OUT = 5 000 m` *(config)*.
  - Elles ne sont visibles que de nuit : `× (1 − smoothstep(−12°, −6°, e_vis))`.
  - Sous le couvert, elles sont masquées comme le reste du ciel.

### 2.8 Étoiles et Lune (rendu uniquement)
- **Étoiles** : catalogue réel, en coordonnées équatoriales. Orientation locale par φ et par l'angle horaire sidéral `H★ = H + λ_☉`, avec `λ_☉ = 2π(N + 10)/365 − π/2` la longitude écliptique du soleil (déjà implicite dans δ, puisque `δ = ε · sin λ_☉`). Cela donne 366 rotations sidérales par an de 365 jours, et l'équinoxe de mars (N ≈ 81,25) correspond à λ_☉ = 0, comme sur Terre. On utilise λ_☉ à la place de l'ascension droite du soleil : on néglige ainsi l'équation du temps, soit au plus environ 2,5° d'écart.
- **Lune** :
  - lunaison de **29,53 jours de jeu** ;
  - longitude écliptique `λ_☾ = λ_☉ + 360° · (N_total / 29,53) + λ0`, où `N_total = day_index + day_frac` et `λ0` est réglé pour que l'époque tombe à une phase choisie *(config)* ;
  - inclinaison de 5,14° sur l'écliptique, avec des nœuds fixes (pas de précession) ;
  - phase et éclairement déduits de l'angle entre la Lune et le soleil.
- Les étoiles et la Lune sont pondérées par `(1 − c)` : elles sont invisibles dans la bande.
- Ni la Lune ni les étoiles n'éclairent l'intérieur de la bande.

---

## 3. Échelle verticale (cibles)
Le monde est environ 400 fois plus petit que la Terre à l'horizontale. Les profondeurs de croûte sont donc réduites d'environ 1/10, tandis que le relief garde des valeurs crédibles.

| Grandeur | Cible |
|---|---|
| Niveau de la mer | y = 0 |
| Plus hauts sommets | ~ +3 000 m |
| Dorsales océaniques | ~ −900 m |
| Plaines abyssales | ~ −1 800 m (de −1 500 à −2 000 m) |
| Fosses de subduction | jusqu'à ~ −2 500 m |
| Talus continental | de −150 m à l'abysse sur ~5 km, pente ≤ 0,35 |
| Moho sous l'océan | ~ 700 m sous le plancher |
| Moho sous un continent | ~ 3 500 m sous la surface |
| Moho sous une chaîne de montagnes | jusqu'à ~ 6 000 m sous la surface |
| Au-delà du Moho | **magme du manteau**, infini et mortel |
| Pression atmosphérique | profil terrestre (atmosphère standard) comprimé ×2 : 1 013 hPa au niveau de la mer, ~795 hPa à 1 km, ~472 hPa à 3 km, ~0,8 hPa à 25 km, **nulle à 50 km** (ligne de Kármán) *(config `[atmosphere]`)* |
| Gradient thermique vertical | −6,5 °C/km, **non comprimé** ; plancher de la tropopause à −56,5 °C *(config)* |

**Écart assumé à l'hypsométrie terrestre** (revue de M4) : l'océan est moins profond qu'une mise à l'échelle de la Terre (abysse à −1 800 m au lieu de −3 000 m), et les bassins, larges de 20 à 40 km seulement, sont dominés par les talus : environ 17 % du monde sous −1 500 m, 39 % entre −1 500 et −200 m, 15 % entre −200 et 0 m, contre une majorité d'abysse sur Terre. Seules les terres restent calées sur l'hypsométrie terrestre.

L'isostasie (modèle d'Airy) guide la relation entre l'épaisseur de la croûte et l'altitude, mais avec des paramètres **ajustés** pour atteindre ces cibles. On ne cherche pas l'exactitude physique.

---

## 4. Pipeline de génération macro (`nascio-worldgen`)
Ordre : **tectonique → érosion → climat → hydrologie finale → biomes → géologie**.
Chaque étape lit les couches précédentes et écrit les siennes. Chaque couche peut être exportée en PNG.

### 4.1 Tectonique (grille de 625², pas de temps fixes)
Référence : Cortial et al., *Procedural Tectonic Planets* (2019), adaptée à une grille torique.
- **Plaques** : de 8 à 12 *(config)*. On les initialise par un Voronoï périodique déformé par du bruit. Chaque plaque reçoit une vitesse de translation constante. Elle se déplace par cellules entières, à partir d'une translation cumulée exactement. La rotation est reportée.
- **Croûte continentale** : ≈ 35 % de croûte continentale *(config)*, regroupée en quelques masses ; le reste est océanique. Cette fraction est la fraction *finale* : la fraction initiale est calée en relançant la simulation, car les collisions consomment de la croûte. Le plateau continental en noyant une partie, on vise ainsi environ 29 % de terres émergées.
- **État par cellule** : id de plaque, type de croûte (océanique ou continentale), épaisseur, âge de la croûte océanique, altitude, drapeaux d'histoire (orogenèse, arc volcanique, rift, point chaud, ophiolite).
- **À chaque pas** : advection semi-lagrangienne des plaques (périodique), puis traitement des frontières :
  - **divergence** : création de croûte océanique d'âge 0 (dorsale). Sur un continent, création d'un rift ;
  - **subduction océan → continent** : la croûte océanique est consommée, une fosse se forme, et un **arc volcanique** apparaît sur la plaque chevauchante ;
  - **subduction océan → océan** : arc insulaire ;
  - **collision continent ↔ continent** : épaississement de la croûte et soulèvement (orogenèse), avec suture possible d'ophiolites. La collision freine les plaques : après `collision_shortening_m` *(config, 5 km)* de convergence, les deux plaques sont soudées et prennent une vitesse commune (moyenne pondérée par leur nombre de cellules), ce qui borne le raccourcissement ;
  - **frontière transformante** : simple cisaillement.
- **Subsidence océanique** : la profondeur croît comme `√âge`.
- **Points chauds** : de 2 à 5 *(config)*, fixes dans le repère du manteau. La plaque qui défile au-dessus reçoit une suite d'édifices volcaniques dont l'âge augmente avec la distance, ce qui donne des **archipels de type Hawaï**. Ils peuvent aussi tomber sous un continent (trapps, plateaux).
- Le nombre de pas suffit à faire émerger des continents de formes variées. On n'a pas besoin de cycles de Wilson complets.
- **Marges et hypsométrie** : plateau de 0 à −150 m sur les marges passives (plateau minimal sur les marges actives), puis, sur **toutes** les marges, un talus vers l'océan profond sur `slope_width_m` *(config, 5 km)* ; sur une marge active, la fosse commence au pied du talus. Les petites inclusions océaniques (rifts) deviennent des eaux intérieures. Les altitudes des terres sont calées par rang sur l'hypsométrie terrestre ramenée aux cibles du §3 *(config)* ; le fond océanique suit directement la loi profondeur–âge (l'étalonnage par rang, `calibrate_deep`, est désactivé : il transformait les collines abyssales en centaines de mètres de relief).
- **Pente maximale du fond marin** : le fond est relevé là où il descend plus vite que `max_seafloor_slope` *(config, 0,35)* depuis la côte (comptée à 0 m) ou une cellule marine moins profonde. Les chaînes qui plongent dans la mer continuent sous l'eau à cette pente au plus. Le fond ne fait que monter et reste sous le niveau de la mer. À terre, symétriquement, une terre ne dépasse pas `max_coastal_slope` *(config, 0,8)* fois sa distance à la mer : les chaînes ne tombent plus dans la mer en parois, et les sommets éloignés de la côte gardent leur altitude.
- **Sorties** : `plate_id`, `crust_type`, `crust_thickness` (épaisseur de la surface au Moho, m), `crust_age`, `elevation_tectonic` (altitude après marges et calage hypsométrique, m), `moho_depth` (profondeur du Moho sous le niveau de la mer, m, positive vers le bas), `history_flags`, `hotspot_track`.

### 4.2 Érosion (grille de 3 125²)
- Suréchantillonnage de l'altitude tectonique vers la grille de 32 m, avec du bruit périodique de détail.
- Érosion fluviale de type **stream power** (`E = K · A^m · S^n`), plus de la diffusion sur les pentes. Les précipitations sont d'abord estimées grossièrement (zonales et orographiques), car le climat n'est pas encore connu.
- Écoulement **D8 ou MFD périodique**. Les dépressions sont traitées par *priority-flood* (comblement ou lacs).
- **Soulèvement tectonique** pendant l'érosion : un taux de soulèvement tiré des vitesses de convergence actuelles des plaques (§4.1) est appliqué à chaque pas sur les terres proches des frontières convergentes (orogènes de collision, arcs volcaniques). Les plaques soudées, de vitesse commune, ne soulèvent plus.
- **Sédiments côtiers** : le volume érodé en amont de chaque embouchure construit un cône de dépôt sous la mer (pente et profondeur maximale *(config)*), au lieu d'une diffusion marine. Les sédiments attendent à leur embouchure et les cônes sont construits tous les `deposit_interval_steps` pas d'érosion (5) et après le dernier *(config)*. Les cônes de dépôt ne montent jamais au-dessus d'un plateau qui s'approfondit vers le large : `−1 m − 2 % × distance à la côte` *(config)*. Les cônes voisins forment ainsi une plateforme en pente, de −1 m au rivage jusqu'à −20 m environ à 1 km, et non un plat à −1 m. La masse est conservée et le cône ne crée jamais de terre. Après l'érosion, la pente maximale du fond marin (§4.1) est appliquée à nouveau sur la grille fine : le front des cônes devient un tablier au lieu d'un mur (ce remblai ajoute du volume).
- **Lacs** : une dépression d'au moins 2 m de profondeur et 20 000 m² devient un lac *(config)* ; les autres sont comblées. Densité de référence : 70 à 115 lacs par monde.
- Durée de 1 Ma *(config)* ; génération complète en pleine résolution en 50 à 60 s environ.

### 4.3 Climat (grille de 625²)
On simule une année type sur 24 à 48 pas, puis on **projette chaque grandeur sur des harmoniques annuelles** :
`X(N) = X0 + A1·cos(2π(N − p1)/365) + A2·cos(4π(N − p2)/365)`.
On stocke `(X0, A1, p1, A2, p2)` par cellule. L'évaluation à n'importe quel instant est **continue par construction**, ce qui garantit des transitions fluides entre les mois.
- **Température** : bilan radiatif simplifié à partir de Q, puis :
  - inertie thermique : déphasage d'environ 1 mois sur terre et 1,5 à 2 mois en mer, amplitude réduite en mer, continentalité selon la distance à la côte : la température de la mer (saison amortie, `sea_amplitude` *(config)*) se mélange à celle de la terre avec un poids `exp(−d / 20 km)` *(config)* ;
  - gradient vertical de −6,5 °C/km ;
  - anomalies dues aux courants océaniques ;
  - la surface de la mer ne descend pas sous le point de congélation de l'eau de mer (−1,8 °C *(config)*), sauf sur la **banquise pérenne** : quand le mois le plus chaud de la mer passe sous ce point, la surface est de la glace et suit l'air, avec un fondu continu sur 5 °C *(config)* ;
  - calibration pour obtenir des moyennes zonales plausibles (≈ 26 °C à l'équateur, ≈ −20 °C en moyenne près de la couture), avec des moyennes tempérées douces : environ 15 °C en juillet sur les côtes vers 45–60° et pas de mer gelée en dessous d'environ 60°.
- **Vents dominants** : trois cellules par hémisphère, définies **en latitude φ** (alizés pour 0–30°, vents d'ouest pour 30–60°, vents polaires d'est pour 60–90°). Les bandes se déplacent avec δ_eff selon la saison. La couture est un anticyclone polaire : les deux côtés divergent, ce qui est cohérent.
- **Courants océaniques** : gyres simplifiés entraînés par les vents et déviés par les côtes. On advecte des anomalies chaudes et froides : courants chauds sur les bords ouest des bassins, remontées froides sur les bords est en zone subtropicale.
- **Humidité et précipitations** : l'air transporte un rapport de mélange de vapeur d'eau (g/kg), advecté par le vent. Sur l'océan, il se recharge vers une humidité relative de 90 % *(config)* à la température et à la pression locales. Sur terre, il s'assèche lentement. **Au-delà de la saturation** `w_s(T, P)` (formule de Magnus, pression du profil ci-dessus), l'excès condense et tombe en pluie. Ainsi, l'air qui monte un relief se refroidit et se détend : pluies orographiques au vent, sécheresse à l'abri. L'air poussé sur une terre plus froide se comporte de même (neige côtière d'hiver). En mer, un air refroidi par le dessous (courants froids) donne du brouillard, sans pluie. L'humidité est advectée relativement à la référence marine de sa latitude : un simple déplacement méridien ne fait pas pleuvoir, car le profil zonal (ZCIT qui suit δ_eff, ceintures sèches vers 30°) porte déjà ces pluies, modulées par l'humidité de l'air.
- **Bande polaire** : couverture nuageuse forcée (`c ≥ c_min(s)`, §2.7) et précipitations renforcées dans la bande, avec un impact réel sur le climat (albédo, neige ou glace permanente). Le facteur de précipitations est en *(config)*.
- **Cycle diurne** (à l'exécution) : son amplitude dépend de l'humidité et de la continentalité. Le maximum est vers 14–15 h solaires locales. Il s'estompe sur les 1 000 premiers mètres au-dessus du sol *(config)*.
- **Air en un point** (à l'exécution, `nascio-core::atmosphere`) : la température vient de la cellule, ramenée à l'altitude par le gradient vertical, plus le cycle diurne. La pression suit le profil comprimé. L'humidité relative découle du rapport de mélange de surface à cette température et à cette pression.
- **Sorties** : harmoniques de `temperature`, `precipitation`, `humidity` (rapport de mélange de l'air de surface, g/kg), `wind` (vecteur), `snow_fraction` (**part du sol couverte de neige**, et non part neigeuse des précipitations), `cloud_cover` (couverture nuageuse, jamais sous `c_min(s)`) ; champ `ocean_current` ; amplitude diurne `diurnal_range`. Chaque grandeur harmonique est stockée en cinq couches (`<nom>_x0`, `_a1`, `_p1`, `_a2`, `_p2`, phases en jours).

### 4.4 Hydrologie finale (grille de 3 125²)
On recalcule les débits avec les précipitations du climat, puis on détermine les rivières (seuil d'accumulation, largeur et profondeur selon le débit), les lacs et les deltas. Une légère passe d'érosion de finition est possible.

### 4.5 Biomes
Classification à partir des harmoniques de température et de précipitations, de type **Köppen** simplifié, ou Whittaker en premier jet. On ajoute des cas particuliers : glaciers et calottes (température moyenne annuelle et altitude), mangroves, marais.

### 4.6 Géologie et ressources
**Contextes géologiques** (étape `geology`, grille de 160 m) : chaque cellule reçoit un poids entre 0 et 1 pour chacun des contextes connus du code. Ces poids viennent du type et de l'âge de la croûte, de l'historique tectonique (`history_flags`), de l'épaisseur des sédiments, du climat et de l'hydrologie :

| Contexte | Définition |
|---|---|
| `ocean`, `ridge`, `trench` | croûte océanique, dorsale, fosse |
| `arc`, `orogen`, `rift`, `hotspot`, `ophiolite` | marques de l'historique tectonique |
| `ultramafic` | ophiolites, et dans une moindre mesure les basaltes des points chauds |
| `craton`, `platform` | croûte continentale ancienne ou plus jeune, hors orogène et hors arc |
| `basin` | couverture sédimentaire épaisse : bassin continental, plateau marin ou marge passive |
| `marine_shelf` | plateau continental (croûte continentale) sous une mer peu profonde |
| `passive_margin` | croûte océanique à moins de 6 km d'un continent et à plus de 5 km d'une fosse ou d'un arc *(config)* |
| `humid`, `arid` | climat actuel, faute de paléoclimat |
| `laterite` | climat tropical humide sur une pente faible |
| `tropical` | climat tropical humide, quelle que soit la pente |
| `river_source` | lit de rivière à l'aval d'un orogène ou d'un arc |
| `coast` | plages et rivages |
| `land` | part de terre ferme de la cellule (génération 20) : gisements qui se forment à l'air libre |

Sorties : `geo_context` (contexte dominant), `sediment_thickness` (m), `weathering_depth` (m) et `laterite` (0 à 1).

**Colonne verticale** (de haut en bas) :
1. **Sol** de 0 à 3 m, selon le biome et la pente. On trouve du **sable de quartz** sur les plages, les déserts chauds et les fonds marins peu profonds, et du **gravier** sur le lit des rivières. Chaque biome a un bloc de surface posé sur un bloc de sol, sur une épaisseur donnée *(config `[[voxel.soils]]`)* : herbe sur terre (forêt tempérée, méditerranéen, steppe), herbe sur sol rouge (savane, forêt tropicale), mousse (toundra), podzol (forêt boréale), vase (mangrove, marais, fonds de lac), gravier (désert froid), sable (désert chaud, bandes côtières). L'épaisseur diminue avec la pente jusqu'à la roche nue. L'herbe est un seul bloc partout : sa couleur suit le climat (précipitations et température moyenne annuelles, en dégradé continu), dans les chunks comme dans l'horizon.
2. **Altérites** : régolithe, ou latérite en climat tropical humide. Épaisseur `weathering_depth` *(config)*, nulle sur les fortes pentes ; dans les chunks, elle s'amincit avec la pente du bloc (`weathering_slope`, 0,4 à 1) et avec l'altitude (`weathering_alt_m`, de 2 200 à 3 200 m, jusqu'au quart), puis l'arrondi au bloc est tramé par un hachage de la colonne (frange irrégulière au lieu d'un isocontour de la couche) ; sous climat tropical, le régolithe (saprolite) tient sur des pentes plus fortes.
3. **Couverture sédimentaire**, d'épaisseur `sediment_thickness`, **jusqu'à environ 500 m** *(config)* :
   - épaisse dans les bassins (plaines continentales basses), les rifts, les deltas et cônes de dépôt (dépôts de l'érosion), et sur les plateaux ;
   - sur les marges passives, un coin sédimentaire qui s'amincit vers le large : 45 % de l'épaisseur maximale au pied du continent, 40 % de cela au bord de la marge *(config `margin_fill`)* ;
   - mince sur les cratons et quasi nulle sur les orogènes ;
   - sur l'océan, les sédiments pélagiques s'épaississent avec l'âge de la croûte.

   Les bancs alternent **grès, argile, calcaire, craie et évaporites (gypse)** selon le contexte : calcaire, craie et argile en milieu marin, grès et argile sur les continents (avec du calcaire, et de la craie sur les plates-formes), gypse en climat aride. Leur épaisseur va de quelques mètres à environ 30 m. Ils suivent une altitude absolue légèrement ondulée, comme des strates horizontales.
4. **Socle** :
   - continental : granite et gneiss, ou schistes et roches métamorphiques dans les orogènes ;
   - océanique : basalte en surface, puis gabbro ;
   - arcs et points chauds : andésite et basalte ;
   - ophiolites : basalte, gabbro et péridotite ;
   - rifts : coulées de basalte sur le socle.
5. **Croûte inférieure** (dernier tiers environ avant le Moho) : granulite ou gabbro ;
6. **Moho**, à profondeur variable (§3, tectonique), puis **magme**, infini et mortel. Les chunks lissent la profondeur du Moho de la grille tectonique (trois flous de 2 cellules, environ 1 km) : le passage d'une cellule océanique à une cellule continentale ne fait ni marche verticale de 3 km ni aiguille de magme sous une enclave océanique isolée.

Les limites entre contextes sont déformées par un bruit périodique : elles ne suivent pas les cellules de 160 m.

**Température du sous-sol** (`nascio-core::geotherm`, config `[geotherm]`). La courbe est douce près de la surface et raide près du Moho :

`T(d) = T_s + (T_moho − T_s) · (e^(k·u) − 1) / (e^k − 1)`, avec `u = d / D`.

- `d` est la profondeur sous la surface rocheuse et `D` l'épaisseur de la croûte (de la surface rocheuse au Moho).
- `T_moho = 1 200 °C` et `k = 2,7` *(config)*.
- Sous un continent (`D` = 3 500 m, `T_s` ≈ 10 °C), cela donne environ 50 °C à 500 m, 250 °C à mi-croûte et un gradient d'environ 1 °C/m juste au-dessus du Moho. On peut donc miner sans danger les premières centaines de mètres ; la chaleur ne devient mortelle qu'à l'approche du Moho.
- `T_s` est la température moyenne annuelle de l'air sur les terres. Au fond des mers, c'est la température de l'eau de fond : 2 °C sous plus de 200 m d'eau *(config)*, en raccord avec la surface au-dessus.
- Pour une même profondeur, le gradient est plus fort sous les océans (croûte mince) et plus faible sous les orogènes (croûte épaisse).

**Gisements** : le **catalogue** est un fichier, `config/deposits.toml`. Les types n'y sont pas codés en dur : le code ne connaît que les **contextes** ci-dessus et les **formes**.

Chaque type de gisement décrit :
- le bloc et ses proportions (un mélange est possible, ainsi qu'un « toit » d'un autre bloc pour les couches) ;
- les contextes et leurs poids, et les contextes requis (multiplicatifs ; `"a|b"` prend le plus grand des deux) ;
- facultativement, les roches hôtes (`host_rock`, noms de blocs) : le corps ne remplace que ces roches, par exemple le silex dans le calcaire et la craie ;
- facultativement, pour un manteau, `replaces_soil` : le corps remplace aussi le sol, sauf le bloc de surface (le fer des marais juste sous le gazon) ;
- facultativement, un type parent (`above`, un type placé plus haut dans le catalogue, avec des blocs) et une probabilité (`probability`, dans ]0, 1]) : au lieu d'être tirés par tuile (pas d'`abundance`), les corps sont posés sur ceux du parent, un au plus par corps parent, avec la probabilité `probability` × le poids des contextes du type à sa position, centrés sur lui (même `x`, `z`) ; chaque corps parent a son propre RNG (`deposits/<nom>/above/<rang>`). Exemple : le chapeau de cuivre oxydé au-dessus d'un porphyre. Un type placé au-dessus d'un autre n'est ni un placer ni une carte seule, et ne peut pas servir de parent. Là où ses corps chevauchent d'autres corps, ils minéralisent le bloc en premier (le chapeau recouvre le sommet du porphyre) ;
- la forme, la plage de profondeur, la taille, la teneur et la rareté ;
- une température maximale facultative (`max_temperature_c`) : la plage de profondeur d'un corps se resserre au-dessus de cet isotherme de sa colonne (même tirage aléatoire, sans effet sur le déterminisme). Elle sert de fenêtre à huile : 120 °C pour le pétrole, 200 °C pour le gaz ;
- à titre indicatif, les éléments obtenus après raffinage.

Le catalogue est **copié dans le monde** à la génération et son hachage entre dans l'empreinte : modifier le fichier ne change jamais un monde existant. Les blocs sont désignés **par leur nom**. Leurs identifiants `u16` sont attribués à la génération et enregistrés avec le monde (`blocks.toml`), en attendant le format de sauvegarde des blocs.

Formes, toutes déterministes et continues à travers la couture :

| Forme | Description | Hôte |
|---|---|---|
| `vein` (filon) | plaque mince et inclinée | le socle |
| `stock` (amas porphyrique) | ellipsoïde ; la teneur décroît du cœur vers le bord | le socle |
| `lens` (lentille) | petit ellipsoïde massif | le socle |
| `layer` (couche) | nappe horizontale à contour irrégulier, éventuellement avec un toit d'un autre bloc | les sédiments, ou le socle pour le fer rubané |
| `blanket` (manteau d'altération) | bande parallèle à la surface | les altérites |
| `placer` | bande allongée sous le lit d'une rivière ou sous une plage | sable et gravier |
| `trap` (piège) | carte seulement, sans bloc | — |

Placement : le monde est découpé en **tuiles de 2 km** (2 km divise 100 km). Chaque tuile a son propre RNG, dérivé de la graine, de l'étiquette `deposits` et de l'indice de la tuile. Ce RNG tire les corps selon les poids de contexte de la tuile.
- Un bloc de minerai ne remplace que de la roche (ou sable et gravier pour les placers), jamais l'air, l'eau, le sol ou le magma.
- Un corps qui recoupe la surface **affleure**.
- Les tailles restent à l'échelle du jeu (non divisées par 10).
- Rareté visée : environ 0,1 % du volume de roche des 500 premiers mètres sous un continent. Les métaux précieux sont environ dix fois plus rares que le fer, le charbon ou le sel.

Sorties : `deposits.bin` (les corps), couches `deposits` (gisement dominant) et `traps` (provinces et pièges des types « carte seulement », pétrole et gaz pour l'instant, au plus quatre types). `traps` est un champ de bits (province `1 << 2k`, piège `1 << (2k + 1)` du k-ième type) : les provinces de plusieurs types se superposent, la carte les montre en hachures alternées.

Le contexte dominant (`geo_context`) suit l'ordre ophiolite, point chaud, **orogène, puis arc** (un arc pris dans une collision est un orogène), rift, puis les contextes océaniques (dorsale, fosse, **marge passive**, océan) ou continentaux. Les abondances du catalogue sont calées sur la mesure : 0,11 % de blocs de minerai dans les 500 premiers mètres sous les continents de la graine 42.

**Profondeur et température** : aucun type ne doit se trouver exclusivement dans une roche à plus de 60 °C. L'outil `geology depths <monde>` mesure, pour chaque type, la profondeur du sommet et de la base des corps et la température de la roche à ces profondeurs, avec la croûte et la température de surface réelles de chaque colonne. Il signale les types dont la majorité des corps commencent au-delà de 60 °C.

Première liste (à affiner avec le gameplay) :

| Contexte tectonique ou climatique | Minerais (sous-produits) |
|---|---|
| Arc volcanique au-dessus d'une subduction | cuivre porphyrique (chalcopyrite), molybdène (molybdénite), or ; or filonien |
| Vieux cratons continentaux | fer rubané (magnétite, hématite) |
| Orogène de collision, granites | étain (cassitérite), tungstène (wolframite), or filonien |
| Ophiolites, roches ultrabasiques | chromite, nickel (pentlandite, avec cobalt), platine (avec palladium) |
| Bassins sédimentaires (à terre, sur les plateaux et sur les marges passives) | plomb-zinc (galène avec argent, sphalérite), charbon, sel gemme (avec potasse en toit), **pétrole et gaz (carte seulement)** |
| Plateaux marins et marges passives | manganèse (couche), phosphate (couche) |
| Latérites tropicales | bauxite (aluminium), nickel latéritique (garniérite, avec cobalt) sur les ophiolites ou les basaltes des points chauds |
| Rivières en aval des massifs riches | placers d'or et d'étain |
| Plages | placers côtiers d'ilménite (titane) |
| Points chauds, basaltes | soufre, obsidienne |

### 4.7 Météo (à l'exécution) *(validée le 2026-12-01)*
La météo module le climat moyen (§4.3) dans le temps. Elle est **visuelle** pour cette phase : aucun effet sur le jeu.

**Principe** : une **fonction pure** `météo(clé, climat réduit, x, z, t)`, sans état ni historique. Le temps étant une fonction de l'UTC, que l'administrateur peut figer, accélérer ou déplacer (§2.3), la météo ne peut pas être simulée pas à pas : elle se calcule directement à n'importe quel instant. Tous les clients et le serveur obtiennent donc **exactement** la même météo au même instant.

**Entrées** (identiques des deux côtés, toutes dans `WorldSky`) :
- le **climat réduit** (125² cellules de 800 m), auquel s'ajoutent les harmoniques des **précipitations** et du **vent** (`wind_u`, `wind_v`) ;
- la **clé météo** : `blake3(graine, "weather")`, qui ne permet pas de remonter à la graine (`no_geology.rs` reste valable) ;
- les réglages `[weather]` *(config)* ;
- la **table de calibration** (ci-dessous).

**Déterminisme entre machines** : la fonction n'utilise que les opérations IEEE exactes (+ − × ÷ √) et les fonctions de `nascio_core::fmath` (portage Rust de la `libm` de musl, mêmes bits partout). Elle n'appelle jamais les fonctions mathématiques de la plateforme, dont les résultats peuvent différer au dernier bit entre Windows et Linux. Un test compare le hachage d'une grille de météo à une valeur fixée ; il passe sous Windows comme sous Linux (CI).

**Systèmes synoptiques** (dépressions et anticyclones) :
- **Naissance** : le temps est découpé en créneaux de `slot_days` (0,25 jour) et le monde en cellules de naissance de `birth_cell_m` (12 500 m, qui divise 100 000). Chaque couple (créneau, cellule) tire par hachage de la clé une naissance éventuelle. La probabilité dépend de la latitude : forte vers 35–65° (vents d'ouest), faible sous les tropiques, presque nulle près de la couture. Le tirage fixe aussi le point de naissance, le signe (dépression ou anticyclone), l'intensité, le rayon et la durée de vie.
- **Taille et vie** : rayon de 5 à 10 km, soit 10 à 20 km de diamètre ; vie de **1,5 à 3 jours de jeu** (1,5 à 3 h réelles). L'intensité monte puis décroît selon une enveloppe polynomiale.
- **Trajectoire** : rectiligne sur le tore, à vitesse constante. C'est le vent du climat au point et à la date de naissance, multiplié par `steer_km_day_per_ms` (≈ 1,1 km par jour et par m/s, soit environ 8 km/jour dans les vents d'ouest), avec une dérive vers le pôle `poleward_km_day`. Un système parcourt ainsi un à deux diamètres pendant sa vie.
- **Profil** : anomalie de pression `ΔP · (1 − q²)³` avec `q = r / R`, nulle au-delà de `R`. Le support est compact : seuls les systèmes des cellules voisines comptent.
- **Vent** : le vent du climat à la date, plus un vent de rotation autour des systèmes, proportionnel au gradient de l'anomalie. Il tourne dans le sens cyclonique de l'hémisphère et s'annule à l'équateur.

**Détail** : un bruit périodique (réseaux de 6 250, 3 125 et 1 250 m, §5) advecté par le vent du climat en **deux phases** décalées d'une demi-période `advect_days` (1 jour), mêlées par un fondu. Une phase n'est jamais transportée plus d'une période, ce qui évite de cisailler le motif entre latitudes. Chaque phase tire son propre motif et décale son réseau au hasard : les nœuds, où le bruit s'annule, ne reviennent pas aux mêmes endroits (sinon ils marquent les moyennes d'une grille).

**Indice d'humidité** `I` en un point : `−ΔP / P_ref` (les dépressions font monter l'air), plus le bruit de détail, plus un **terme convectif**. Celui-ci est fort l'après-midi (maximum vers 15 h solaires), sur terre, par air chaud et humide, en cellules (bruit de réseau de 1 000 m) ; il domine sous les tropiques, où les systèmes sont rares. On lui retire sa moyenne journalière : il déplace la pluie dans la journée et entre les cellules, sans rendre un lieu convectif plus humide que son climat.

**Calibration** : la loi de `I` dépend de la latitude et de la saison. Elle est estimée par échantillonnage déterministe (instants et points fixes, parallèle par ligne, résultats rangés dans l'ordre), en un peu plus d'une seconde. Elle tient en une table de quantiles : 125 lignes × 8 saisons × 33 quantiles, de probabilités resserrées vers 0 et 1 (`smoothstep(k / 32)`), car c'est dans les extrêmes que se décident la pluie et les nuages des lieux secs. Le serveur la calcule au démarrage, la garde en cache dans son dossier de données (`server/weather-calibration.bin`, avec l'empreinte de ses entrées : réglages, clé, climat réduit) et l'envoie dans `WorldSky` ; en vol libre, le visualiseur la calcule à l'ouverture du monde local. `Q = F(I)` suit alors une loi à peu près uniforme sur [0, 1] dans chaque ligne, ce qui ramène les moyennes ci-dessous à celles du climat. Sur le monde de développement, sur un an : couverture basse à ±0,03 du climat (5e et 95e centiles), précipitations à ±20 % dans 83 % des cellules, total mondial à 0,99.

**Sorties** en un point et à un instant :
- **couverture basse** `c_bas = smoothstep(θ − w, θ + w, Q)` avec `θ = 1 − cloud_cover(climat, date)` : sa moyenne retrouve celle du climat ;
- **précipitations** : il pleut quand `Q > 1 − p_wet`, avec `p_wet = min(1 − exp(−P / P_wet), c)` ; `P` est la précipitation du climat à la date et `P_wet` vaut 10 000 mm *(config)* : il pleut environ 10 % du temps sous 1 000 mm par an, 22 % sous 2 500 mm, 3 % sous 300 mm. L'intensité vaut `P / p_wet` en moyenne, de 0 au bord de la zone de pluie au double en son cœur : la moyenne retrouve celle du climat ;
- **nature** : neige quand la température de l'air au point (`atmosphere`, cycle diurne compris) est sous `snow_c`, pluie au-dessus de `rain_c`, mélange entre les deux ;
- **couverture moyenne et haute** (visuelles, non calibrées) : altostratus autour des dépressions, cirrus en avance sur leur trajectoire, à une distance de 1,5 `R` ;
- **base des nuages bas** : niveau de condensation `125 m × (T − T_rosée)` au-dessus du sol. Leur épaisseur va de quelques centaines de mètres (stratus) à plusieurs kilomètres (cumulus convectifs, nimbostratus) ;
- **bande polaire** : `c = max(c_min(s), c)` (§2.7) ;
- anomalie de pression (pour le HUD) et vent.

Le brouillard (mer froide, vallées au petit matin), les fronts dessinés et les orages viendront plus tard.

**Rendu des nuages, premier temps (couches 2D)** : le client évalue la météo sur tout le monde dans une **carte périodique de 256²** (texels de 390 m) : couverture basse (avec `c_min` de la couture), moyenne, haute, et précipitations. Il la recalcule en tâche de fond chaque fois que le temps du jeu a avancé de 0,001 jour (3,6 s réelles ; les systèmes ont bougé d'une dizaine de mètres), et tout de suite après un saut de temps. Les shaders lisent cette carte **au point vu**, et non plus la seule couverture à la caméra :
- deux **couches minces**, à 2 000 m (nuages bas, et moyens pour 85 %) et à 8 000 m (cirrus, étirés d'est en ouest), abaissées par la courbure d'affichage comme le relief. Un bruit de valeurs périodique (cellules de 2 500, 1 000 et 400 m pour les nuages bas, divisant 100 km) découpe les nuages selon la couverture : rares cumulus vers 0,2, ciel couvert au-delà de 0,9. Le détail dérive au vent de la caméra, au pas des systèmes (`steer_km_day_per_ms`). Il est **filtré selon la taille du pixel** sur la couche (distance et angle rasant) : une octave plus fine qu'environ deux pixels s'efface et les bords s'élargissent à un pixel au moins, sans quoi ils crénèlent (le MSAA ne lisse que le bord des triangles, pas ce que dessine le shader) ; les ombres sont filtrées de même selon la taille du pixel au sol. Les couches s'effacent vers 45 km ;
- **couleur** : blanche au soleil, base grise à sombre quand la couverture est forte ou qu'il pleut, dorée au coucher, noire la nuit ; le soleil et la brume sont ceux du point du nuage. En altitude, le soleil se couche plus tard qu'au sol (2,5° de plus pour la couche basse, 5° pour les cirrus) : les bases restent éclairées par le côté après la nuit au sol ;
- le **dôme** les pose sur le ciel et le sol lointain ; le soleil, la Lune et les aurores ne passent qu'à travers leurs trous ; les **étoiles** sont masquées pixel par pixel. Le **relief** les voit entre la caméra et lui, et reçoit leurs **ombres** là où le rayon vers son soleil traverse les couches (85 % de la lumière directe arrêtée sous une couche basse pleine, 30 % sous les cirrus), avec une pénombre plus large que le bord des nuages ; la lumière du ciel grise sous la couverture du point ;
- au-dessus de 2 000 m, la caméra voit la mer de nuages d'en haut ; l'air ne grise plus qu'à couverture forte, sous la couche.
Ces couches sont la qualité « Basse » des nuages.

**Rendu des nuages, second temps (en volume)** : qualités « Moyenne » et « Haute » (réglage « Qualité des nuages », Haute par défaut ; réglages dans `[render.clouds]`). Densité, lumière et bruit sont portés de bevy-volumetric-clouds 0.2.0 (MIT), sur des tuiles de bruit qui divisent 100 km.
- **Où** : une seconde carte de 256² donne la base et le sommet des nuages bas et leur part convective ; la couverture de la première carte dit combien de la forme est gardée (amas épars à pont fermé, fermé sous la pluie) ; les nuages moyens occupent une tranche de 4 200 à 5 400 m ; les cirrus restent une couche mince à 8 000 m.
- **Marche** : à la moitié de la résolution de l'écran (au tiers en Moyenne), chaque pixel suit son rayon dans la tranche qui peut contenir des nuages, jusqu'à la profondeur de la scène et 45 km au plus (fondu dès 34 km), à grands pas dans l'air clair et petits dans les nuages ; un pas vers le soleil de quelques échantillons donne leur ombre propre, la diffusion multiple en trois octaves leurs dessous gradués. L'image précédente, reprojetée (mouvement de la caméra sur le tore et dérive au vent), en garde 90 % ; une composition selon la profondeur garde nets les bords du relief.
- **Ombres au sol** : une carte en anneau de 1 024² sur 33,3 km (divisant 100 km) garde, pour chaque lieu à la hauteur 0, la part de la lumière du soleil qui traverse les nuages (85 % au plus arrêtée, 30 % sous les cirrus) ; une bande sur quatre est redessinée à chaque image (une sur huit en Moyenne). Le relief la lit là où son rayon vers le soleil croise la hauteur 0 ; au-delà de 13 à 16 km de la caméra, les ombres des couches minces prennent le relais.
- **Pluie** : elle tombe sous la base des nuages à la caméra (200 m au-dessus, dans le nuage) ; aucune goutte au-dessus de cette base ; la pluie entre la caméra et un nuage le voile.

**Rendu de la météo, second temps (précipitations)** : visuel seulement, local à chaque client (les particules ne sont pas déterministes ; la météo l'est). Réglages dans `[render.precipitation]` de la configuration de rendu du visualiseur.
- **Pluie et neige autour de la caméra** : des particules dans une boîte de 50 m de côté (arrondi à un diviseur de 100 km) et 30 m de haut, centrée sur la caméra. Elles sont posées sur un réseau fixe dans le monde, que la chute (8 m/s pour la pluie, 1,2 m/s pour la neige) et le vent de la météo à la caméra déplacent image après image (la neige jamais à plus de 60° de la verticale : son déplacement latéral est plafonné à `chute · tan 60°`) ; chaque particule revient de l'autre côté de la boîte. Leur nombre suit `(P / 60 mm/jour)^0,6` (24 000 au plus), le partage pluie / neige suit `snow_share`. Une goutte est la traînée qu'elle fait en 35 ms, un flocon une tache ronde qui ondule. Toutes deux s'élargissent à un pixel au loin, en pâlissant d'autant, et s'effacent au bord de la boîte. Aucune sous l'eau, ni sous un toit (un bloc plein dans les 64 blocs au-dessus de la caméra) ; un interrupteur « Précipitations » des Paramètres les retire.
- **Vue raccourcie** : la pluie sous la couche basse (2 000 m, ou 200 m au-dessus de la base à la caméra avec les nuages en volume, s'effaçant sur les 600 derniers mètres, la moitié de cette hauteur au plus) éteint la lumière avec `σ = 0,65 km⁻¹ · R^0,63` (`R` en mm/h), quatre fois plus pour la neige (de 6 km de visibilité sous 1 mm/h à 1,5 km sous 10 mm/h). L'extinction est sommée le long du rayon sur 9 segments jusqu'à 21 km, avec la pluie à la caméra près d'elle et celle de la carte au-delà de 1,5 km : les averses lointaines se voient comme des rideaux gris sous les nuages. Elle s'arrête au point vu, au-dessus de la pluie ou quand elle est opaque, et elle est sautée quand la carte n'a pas de pluie à moins de 21 km. Elle s'applique au relief et au dôme, et masque aussi le soleil, la Lune et les aurores.
- **Lumière** : sous la pluie du point (carte), la lumière diffuse baisse de 45 % au plus, la directe de moitié moins ; les bases des nuages qui pleuvent sont plus sombres et forment une couche continue ; le gris de l'air à la caméra s'assombrit de même.
- **Sol mouillé** : une seconde carte de 256² donne l'humidité du sol, `max_k (1 − e^{−P_k / 3 mm/j}) · e^{−âge_k / 3 h}` sur la pluie (sans la neige) de maintenant et de 4 instants jusqu'à 8 heures de jeu en arrière, calculée en tâche de fond avec la carte de la météo. Les faces mouillées sont plus sombres (−40 %, moitié moins sur les côtés et pour le feuillage) et, sur le dessus plat d'un sol trempé (humidité au-delà de 0,5), reflètent un peu le ciel (au plus 20 % sous un angle rasant : un sol est rugueux) ; la neige les recouvre.
- **Mer** : le vent des vagues est celui de la météo à la caméra, sa vitesse par pas de 0,5 m/s, sa direction par pas de 15° (changer la direction redessine les vagues) ; la fenêtre « Mer » et `--wind` le forcent pour les vérifications.
- **Captures** : `--rain <mm/jour>` et `--snow <part>` forcent les précipitations partout.

**Coût** : une évaluation demande une dizaine de systèmes au plus, quatre lectures de bruit et une interpolation du climat, soit environ une microseconde. Le client évalue une grille autour de lui environ une fois par seconde, ou un champ entier pour la carte.

**Code** : une crate `nascio-weather` qui ne dépend que de `nascio-core`. Le serveur, le client et le visualiseur s'en servent ; elle ne contient aucune génération de terrain. Le client reconstruit le modèle depuis `WorldSky` (`WorldSky::weather_model`) ; un test vérifie qu'il donne exactement la météo du serveur.

**HUD** (sous l'horloge, à l'air libre) : la pression de l'air est multipliée par `P_météo / P_mer` ; puis le vent (vitesse et direction d'où il vient), la couverture nuageuse (basse, puis moyenne et haute) et les précipitations (pluie, neige fondue ou neige, en mm par jour de jeu), à la caméra.

---

## 5. Génération des chunks (`nascio-voxel`)

`nascio-voxel` ne dépend que de `nascio-world` : la configuration, les grilles, le bruit, les fichiers du monde, le registre de blocs, les codes des couches, le catalogue et les corps de gisements, et le bruit de détail. La simulation (`nascio-worldgen`) en dépend aussi. Le terrain exige toutes les couches d'un monde complet : un monde antérieur à M5 est refusé avec le nom de la couche manquante.
- `generate_chunk(world: &WorldMacro, pos: ChunkPos) -> Chunk` est une fonction **pure et déterministe**.
- L'altitude de surface vient de l'interpolation bicubique périodique **monotone** de la grille de 32 m (passes d'Hermite à tangentes limitées : sans dépassement des nœuds voisins, continue), plus un bruit de détail périodique dont l'amplitude dépend du contexte (rugueux en montagne, doux en plaine).
- Le contenu vertical suit la colonne géologique du §4.6. L'eau va jusqu'à y = 0 pour les océans, et jusqu'au niveau des lacs et des rivières.
- **Rivières** *(config `[voxel]`, `river_*`)* :
  - **Réseau** : ordre de Strahler calculé sur tout le réseau de drainage des terres (`flow_direction`). De l'eau à partir de l'ordre `river_min_order` (4) ; en aval d'une cellule en eau, la rivière garde de l'eau jusqu'à son lac ou à la mer. Pas d'eau sur les cellules sous glace permanente (mois le plus chaud sous `glacier_warm_c`, ou biome glace) : une rivière naît au front de son glacier.
  - **Gabarit de jeu** (`river_gauge = "game"`, par défaut) : largeur et profondeur selon l'ordre de Strahler (ordres 4 à 8 et plus : 6, 10, 16, 26 et 40 m de large, soit au moins 3 blocs d'eau même en diagonale, pas de ruisseau ; 1,5, 2, 3, 4 et 5 m de profondeur au centre). Les rivières n'ont pas à être réalistes pour le débit, mais elles doivent en avoir l'air et poser des défis (ponts, usage industriel). **Option** : le gabarit physique (`river_gauge = "physical"`) reprend la géométrie hydraulique des couches `river_width` et `river_depth` (eau à partir de `river_min_width_m`), qui donne moins de 1 m de profondeur dans un monde de 100 km.
  - **Surface** : elle part de la hauteur du sol de la cellule, ne remonte jamais vers l'aval et reste au moins au niveau du lac ou de la mer atteints ; elle est interpolée le long du tracé et arrondie au bloc (paliers sur les fortes pentes).
  - **Tracé** : des chaînes de cellules suivent le cours principal (ordre le plus élevé, puis le plus large). Les centres des cellules, lissés (`river_smooth_passes`), sont reliés par une spline de Catmull-Rom : l'axe de la vallée. Un affluent qui longe son cours principal (à 2 cellules au plus sur ses 3 dernières cellules ou plus) le rejoint là où il commence à le longer : deux chenaux côte à côte ne peuvent pas serpenter tous les deux.
  - **Méandres** *(2026-12-01)* : l'axe est découpé en boucles de longueur tirée au hasard (longueur d'onde de vallée de `river_meander_wavelength`, 12 à 30 largeurs, tirée par boucle). Chaque boucle suit une courbe « sine-generated » (Langbein) avec le terme d'asymétrie de Kinoshita (`river_meander_skew`, 0,03 au plus : boucles penchées) ; elle garde ses extrémités sur l'axe, alterne de côté et peut revenir en arrière (boucles en Ω). L'angle du cap à chaque point d'inflexion vaut `a₀ + (a₁ − a₀) · maturité · pente`, avec `river_meander_angle_deg` = [10°, 110°] ; il est varié au hasard de ±30 % par inflexion (`river_meander_jitter`) et balancé lentement sur quelques boucles de ±50 % (`river_meander_swing` : tronçons calmes et tronçons tortueux), au plus 115°. Le facteur de pente vaut 1 sous `river_meander_flat` (1,5 %) et 0 au-dessus de `river_meander_steep` (8 %) : une rivière pentue garde seulement l'errance d'une rivière jeune.
    - **Maturité** (0 à 1), produit de facteurs `[défavorable, favorable, part gardée]` lus à la cellule : surrection (`river_meander_uplift_mm_yr`, [0,15 ; 0,01 ; 0,3] : relief jeune et encaissé), âge de la croûte (`…_crust_age_ma`, [1 600 ; 2 000 ; 0,7] : vieux boucliers), épaisseur des sédiments (`…_sediment_m`, [5 ; 60 ; 0,5] : alluvions contre roche en place), précipitations (`…_precip_mm`, [250 ; 700 ; 0,35] : végétation qui tient les berges), mois le plus chaud en surface (`…_warm_c`, [0 ; 8 ; 0,4] : toundra et plaines d'épandage glaciaires), et montée des versants à `river_meander_confine_m` (96 m) de la rivière (`…_confine`, [0,2 ; 0,04 ; 0,25] : vallée encaissée contre plaine d'inondation). La taille compte aussi : les plus petites rivières gardent `river_meander_small` (0,6) de leur maturité, pleine deux ordres de Strahler au-dessus.
    - **Garde-fous** : une boucle est aplatie si elle dépasse `river_meander_max_amplitude` (10) largeurs ou 0,6 fois le rayon de courbure de l'axe, si elle passe près d'une autre partie de la même rivière (lit et berges qui se touchent), ou si elle passe près d'une autre rivière (cours déjà tracés, centres des cellules des autres), sauf autour d'une confluence. Les cours principaux sont tracés avant leurs affluents. Les méandres s'effacent sur 6 largeurs (la moitié de la plus courte longueur d'onde) avant toute fin : confluence, mer, lac.
    - **Confluences** : le tracé d'un affluent est coupé là où il arrive à portée du chenal principal (sa demi-largeur, les berges et deux largeurs d'affluent) ; une courbe d'Hermite le mène de là à l'axe du cours principal un peu en aval (environ la distance qui les sépare), en arrivant de son côté et vers l'aval, à 45° du courant principal. Un affluent ne traverse donc jamais son cours principal et n'y entre pas à contre-courant ; il garde sa largeur jusqu'au bout, et sa surface descend jusqu'à celle du cours principal.
    - **Embouchures** : le tracé s'arrête à la première cellule d'eau de la grille, mais le rivage des chunks peut être plus loin, sur un replat (cône de dépôt). Le chenal continue tout droit jusqu'à ce que le sol de la grille soit 2,5 m sous l'eau, plus deux pas (le relief fin des chunks peut le remonter d'un mètre), au plus 400 m, en s'évasant (largeur doublée toutes les 4 largeurs, au plus triplée) et en remontant jusqu'à un bloc de fond. Là où le sol est déjà sous l'eau libre, seul le chenal reste, sa surface ramenée à celle de la mer ou du lac (pas de marche de sable sec) ; berges et vallée s'arrêtent au rivage. Le couloir d'une rivière à plus de `river_estuary_m` (40 m) de la mer le long de la rivière garde son gravier et ses sols même au niveau de la mer (la règle de la plage, sable sous 0 m, ne s'y applique pas) : chenal et berges d'un coup, la vallée en lisière effilochée (tirée entre la moitié et une fois et demie de cette distance).
    - **Petits deltas** : une rivière d'au moins 26 m à la côte se partage en deux bras, d'au moins 40 m en trois, 10 largeurs avant l'eau libre ; les bras latéraux partent à 0,5 rad de la droite menant à l'embouchure principale (le bras unique du côté qui l'en éloigne), avec 0,6 de sa largeur, et sont prolongés dans la mer comme l'embouchure ; un bras qui n'atteint pas l'eau libre est abandonné. La surface d'un bras suit sa distance à la mer, comme le bras principal. Le bras principal se rétrécit à 0,7. Les berges au niveau de l'eau font des îles basses entre les bras.
    - **Plages de galets** (bancs de convexité) : sur 30 % (`river_bar_share`) des boucles dont le rayon le plus serré est sous 4,5 largeurs (`river_bar_radius`), loin des extrémités du tracé, un croissant de gravier occupe 70 % de la boucle, au milieu, sur sa rive intérieure, large au sommet d'une largeur et demie de chenal (entre 6 et 16 m, `river_bar_width_m`) : sous un bloc d'eau sur son tiers intérieur, au niveau de l'eau sur le suivant, un bloc au-dessus à l'arrière ; berges et vallée commencent après lui. Ni tronc sur la plage, ni dans l'eau de son côté, ni derrière elle à moins de la portée d'une couronne : elle reste dégagée.
    - **Ripisylve** : près d'une rivière, la densité des plantes vaut au moins `river_riparian_density` (0,55 par cellule) et `river_riparian_gain` (2) fois celle du biome, jusqu'à `river_riparian_max` (0,8), jamais moins que celle du biome ; pleine sur les 10 premiers mètres au-delà des berges, elle rejoint celle du biome à 30 m (`river_riparian_m`). Mesuré : de 0,46 à 0,58 au bord de l'eau en forêt tempérée (biome 0,17), en plaine (0,05) et en steppe (0,01). Les plantes en plus sont des arbres (ceux du biome, ou les essences de berge) ; dans les biomes de `river_riparian_biomes` (toundra, forêts boréale et tempérée, méditerranéen, steppe, désert froid, marais), les essences de `river_riparian_species` (le saule) font jusqu'à `river_riparian_share` (la moitié) des plantes au bord de l'eau. Un arbre peut se tenir sur la berge (gravier) ou dans l'eau à `river_trunk_shore_m` (1 m) au plus du rivage : son tronc remplace alors l'eau de sa colonne. Un tronc qui tombe plus loin dans l'eau prend une autre place de sa cellule (deux essais de plus). Les règles de la limite des arbres s'appliquent toujours.
    - Hors de ce tracé : les rivières en tresses et les bras morts (`limites.md`, L29).
  - **Profil** : dans le chenal, le sol est creusé selon un profil parabolique (au moins un bloc d'eau) ; les berges (`river_bank_m`, 2 m) sont au niveau de l'eau ; au-delà, le sol reste dans une pente de `river_valley_slope` (0,6) autour de ce niveau, jusqu'à `river_valley_height_m` (16 m) au-dessus ou au-dessous : ni gorge verticale, ni digue. Le lit et les berges sont en gravier.
  - **Embouchure** : le tracé s'arrête là où le sol est déjà sous la mer ou le lac.
  - Le maillage lointain (horizon) ne montre pas les rivières.
- **Végétation** : des **essences** décrites dans `[[voxel.species]]` (par défaut `config/species.toml`, écrit par l'atelier et intégré au programme à la compilation) : forme (constructeur de modèle : `conic` (épicéa de référence des tests), `column` pour le cactus, `tiered` pour l'épicéa : empattement de racines, étages de `tier_gap` blocs faits d'un verticille de bois sous une couche de touffes en croix qui retombent (`tuft_density` touffes par mètre du pourtour), haut de couronne plein sur `dense_share` de la hauteur, flèche de feuilles sur `apex_share` ; `branched` pour le bouleau : tronc terminé par un feuillu (rayon `clump_size` × rayon de couronne, hauteur `dense_share`), branches latérales en escalier partant de hauteurs aléatoires au-dessus du fût, entre `branch_min` et `branch_max` (ce maximum suit la hauteur), chacune portant un feuillu de 60 à 100 % de `branch_crown` × le feuillu central, qui peut dépasser la hauteur de l'arbre ; `variants` modèles par hauteur, choisis par le hachage de la cellule (un seul pour `conic`, `column` et `tiered`) ; `spreading` pour le chêne : tronc qui fourche à `trunk_share` de la hauteur en branches presque horizontales (entre `branch_min` et `branch_max`), sous un dôme continu de feuillus de rayon `clump_size` × rayon de couronne ; ses `variants` vont d'une couronne basse (`crown_low` de la hauteur) et large à une couronne haute ; sous 95 % de la hauteur visée, tronc plus mince et moins de bois dans les branches, à feuillage égal ; la même forme sert au pin parasol : `limb_rise` règle la montée des branches entre la fourche et le bord de la couronne, `crown_bump` la hauteur des bosses du dessus, l'acacia aussi (couronne plate et large sur 2 ou 3 branches obliques), et le baobab (fût de 3 blocs, nu sur 72 % de la hauteur, petite couronne plate sur 5 à 7 branches courtes), et le fromager (32 m, fût de 2 blocs nu sur la moitié de la hauteur, large parasol de 11 m de rayon) ; `leaf_hang_m` (saule : 6 m ; 0 : aucun) fait pendre sous la moitié extérieure de la couronne des brins de feuilles d'un bloc de large, environ une colonne sur deux, plus longs vers le bord, depuis la feuille la plus basse de la colonne et jamais sous 30 % de la hauteur de la plante ; `trunk_lean_deg` l'inclinaison maximale du tronc (tirée par modèle : valeur absolue d'une loi normale centrée sur 0, d'écart-type un quart du maximum, avec direction et courbure au hasard ; le tronc garde sa longueur, la couronne descend et se décale) ; avec `max_age` > 0 (olivier : 200 ans), les plantes ont un âge, de densité proportionnelle à (`young_loss`·e^(−a/`young_fade`) + 1 − `young_loss`)·(1 − (a/`max_age`)²) : la hauteur visée croît d'un quart à 62 % à `mature_age` (35 ans) et à 100 % au double, l'écart de taille s'y ajoute, le tronc passe à 2 blocs à `wide_age` (90 ans) et à 3 à `old_age` (175 ans) dans la limite de `trunk_width`, la couronne s'élargit et les branches s'abaissent avec l'âge ; le tirage de taille parcourt les hauteurs de la population, et les `variants` d'une hauteur ses âges ; `layered` pour le pin sylvestre : jusqu'à 50 % de la hauteur visée, tronc nu court (65 % de `trunk_share`) sous une couronne pleine et arrondie ; à partir de 90 %, fût nu de `trunk_share` (à ±15 %) puis branches presque horizontales (entre `branch_min` et `branch_max`), plus courtes vers le haut, portant chacune un plateau de feuilles mince (rayon `clump_size` × rayon de couronne, dessous plat, dessus bombé et irrégulier), et un sommet feuillu ; passage continu entre les deux ; `palm` pour le palmier : stipe nu d'un bloc de large, sans empattement, incliné (`trunk_lean_deg`, tirage comme le pin parasol) et courbé au hasard, en marches diagonales (une bûche par couche) ; au sommet, un cœur de feuilles et entre `branch_min` et `branch_max` palmes de feuilles d'un bloc de large, longues d'environ `crown_radius_m`, qui montent de `limb_rise` puis retombent, avec des folioles alternées ; les autres formes viendront avec leurs essences), sol (`soil` : arbre, `sand`), hauteur visée, écart de taille, part de tronc nu, rayon de couronne, apex du cône (`apex_share`, part de la hauteur au-dessus de la cime : pointe moins effilée), largeur du tronc, blocs du tronc et de la couronne. Une essence dont un bloc manque au registre est ignorée. Les modèles sont construits une fois par essence et par hauteur. Les essences du jeu : épicéa et pin sylvestre (forêt boréale), épicéa et bouleau (toundra), bouleau et chêne (forêt tempérée), pin parasol et olivier (méditerranéen), chêne et pin sylvestre (steppe), acacia et baobab (savane), palmier et fromager (forêt tropicale), palmier (mangrove), bouleau et saule (lacs et marais), cactus de 3 m (désert chaud). Le monde est découpé en cellules de `plant_cell_m` (8 m) ; chaque cellule porte au plus une plante, dont la position, la présence, l'essence, le **facteur de taille** (tiré dans `[1 − écart, 1 + écart]`, ±30 % par défaut, appliqué à la hauteur et à la couronne) et l'**orientation** (un quart de tour parmi quatre) sont tirés d'un hachage de la cellule et de la graine (étiquette `vegetation`) ; le biome et l'essence sont lus à la place qu'aurait un tronc d'un bloc, puis un tronc de largeur `w` se place dans `[0, c − g − w]` de sa cellule de côté `c` (`g` : `plant_trunk_gap`, 2), si bien que deux troncs gardent toujours au moins `g` blocs libres entre eux, diagonale et couture comprises ; une essence dont le tronc ne tient pas (`w + g > c`) est ignorée ; la densité (part des cellules qui portent une plante) et les essences viennent de `[[voxel.vegetation]]` par biome. La portée horizontale lue autour d'un chunk est déduite des modèles. Pas de plante dans l'eau, sur les rivières et leurs berges, sur les glaciers, sur la roche nue ni au-delà de `plant_max_slope` ; les arbres seulement sur un sol (pas sur le sable ni le gravier) et sous la limite des arbres (mois le plus chaud ≥ `tree_line_warm_c`, 10 °C). Une plante peut déborder sur les chunks voisins ; le terrain l'emporte sur les aiguilles, le tronc sur la couronne d'un voisin. Le lointain (tuiles d'horizon et sol lointain) ne tire pas les plantes : il montre leur **couverture attendue**, densité du biome × aire des modèles de hauteur visée vus de dessus ÷ aire d'une cellule (modèles du biome à parts égales), nulle là où les règles ci-dessus refusent toute plante, multipliée par `far_canopy_gain` (3, vue rasante) et bornée à 1. La couleur du sol se mêle selon cette couverture à celle des couronnes, assombrie par `far_canopy_shade` (0,5) ; les tuiles restent au niveau du sol, forêt ou non. En hiver, la neige saisonnière (rendu) couvre le dessus des aiguilles mais laisse leurs côtés presque verts.
- **Limites de biomes** : le biome d'une colonne est lu à une position déformée (déformation des contextes, plus une déformation propre de 250 m de longueur d'onde), puis décalée au hasard d'au plus `biome_dither_m` (64 m) par un hachage de la colonne : les limites forment une frange mêlée d'environ 100 m pour les sols comme pour la densité des plantes.
- **Eau** : mêmes blocs pour la mer, les lacs et les rivières ; l'opacité de la surface croît avec la profondeur de la colonne (0,4 sur un bloc, 0,97 au large) et la teinte s'assombrit de même : les rivières sont claires, la mer devient vite opaque.
- **Glace et neige permanentes** *(config `[voxel]`)*, selon la température du mois le plus chaud ramenée à la hauteur du bloc par le gradient vertical :
  - **glacier** (biome glace, ou mois le plus chaud sous 0 °C) : bloc `ice` sur 12 m à plat et 2 m à la pente de la roche nue, sous 2 m de `snow` là où le mois le plus chaud reste sous −3 °C (zone d'accumulation) ; glace à nu au-dessus (zone d'ablation) ;
  - **surcouche de neige** (`snow_layer`, 1/8 de bloc, dans la cellule d'air au-dessus du sol) hors glacier, là où le mois le plus chaud reste sous 2 °C ;
  - **banquise** : 2 m de glace au sommet de l'eau (mer, lac, rivière) dont le mois le plus chaud reste sous 0,5 °C. La température de l'eau est celle de la cellule climatique, sans le relèvement dû aux terres de la cellule ; le seuil varie de ±`water_ice_dither_c` (1,5 °C) selon un bruit de longueur d'onde `water_ice_dither_m` (300 m) : bord ondulé au lieu d'une isotherme droite de la grille climatique.
  La neige saisonnière reste un effet de rendu jusqu'à la météo.
- **Bruit périodique** : bruit de gradient sur réseau, avec un espacement de réseau qui **divise 100 000** (16, 20, 25, 32, 40, 50, 80, 100, 125, 160, 200, 250, 400, 500, 625, 800, 1 000…). Le hachage des nœuds se fait modulo `100 000 / espacement`.
- Les identifiants de bloc sont des `u16`, avec un registre de blocs (nom, couleur provisoire, propriétés physiques de base, rendu `opaque`, `cutout` ou `translucent`). Les blocs du jeu sont déclarés dans `config/blocks.toml`, intégré au programme : registre, rendu, teinte (`none`, `climate`, `color`, `fixed`, et `top_tint` pour le dessus), texture de remplacement et faces nommées ; un bloc `cutout` ou `translucent` est un feuillage pour le maillage. Les blocs sont désignés par leur nom ; les identifiants sont attribués à la génération du monde (blocs de la colonne, puis blocs du catalogue des gisements) et enregistrés dans `blocks.toml`.
- Les grottes viendront plus tard ; les structures faites main ont leur format (§5.1).
- **Modifications** : `Chunk = generate(pos) ⊕ delta(pos)` (`nascio-voxel::delta`). Un delta garde les blocs modifiés d'un chunk **en valeur absolue** (le bloc présent, pas une différence) : une modification garde son sens si le générateur change. Liste triée `(indice, bloc)` ; au-delà de `delta_palette_above` blocs (2 048), une palette (`KEEP` pour les blocs générés) sur 1, 2, 4, 8 ou 16 bits par bloc.
- **Fichiers** : `world-<seed>/deltas/r.<rx>.<rz>.bin`, une région de 25 × 25 colonnes de chunks (800 m), toutes hauteurs. En-tête : `NSCDELTA`, format (2), `generator_version`, empreinte de génération (`GenConfig::fingerprint` : `World::hash` et hachage de la config `[voxel]`, §6), **numéro de séquence (LSN) du dernier enregistrement du journal appliqué à la région**, puis les noms des blocs utilisés (les identifiants sont renumérotés au chargement). Des deltas d'un autre monde sont refusés ; ceux d'une autre version du générateur sont chargés avec un avertissement. Un fichier de format 1 (sans LSN) se lit avec un LSN nul. Écriture durable : fichier temporaire, `fsync`, renommage, `fsync` du dossier (Unix).
- **Journal** : un journal **global** en ajout seul, découpé en segments `world-<seed>/deltas/wal/w.<lsn>.log` (LSN du premier enregistrement, 16 chiffres hexadécimaux). En-tête d'un segment : `NSCWAL`, format, `generator_version`, empreinte. Enregistrement : longueur (`u32`), LSN (`u64`), type (`u8`), contenu, CRC-32C (sur LSN, type et contenu). Type 1 : édition de bloc (`x, y, z`, nom du bloc). Les autres types sont réservés aux états de jeu à venir (inventaires…), qui devront passer par le même journal pour qu'une action reste atomique.
- **Validation groupée** : une édition est écrite aussitôt dans le segment courant (le système l'a : elle survit à l'arrêt brutal du programme), puis appliquée en mémoire ; `flush` fait un seul `fsync` pour toutes les éditions depuis le précédent (elles survivent alors à une coupure de courant). Le serveur l'appelle à chaque intervalle `fsync_interval_ms` (50 ms, un tick). Après une coupure de courant, le monde revient en arrière d'au plus un intervalle, de façon cohérente (le journal est ordonné).
- **Points de reprise** : quand le journal dépasse `checkpoint_bytes` (16 Mio), un nouveau segment est ouvert, chaque région modifiée depuis le dernier point de reprise est réécrite (écriture durable, avec son LSN), puis les anciens segments sont supprimés. Une région déchargée de la mémoire alors qu'elle est modifiée est d'abord réécrite. Le visualiseur (mode dieu) appelle `flush` après chaque édition.
- **Chargement** : l'ouverture lit les en-têtes des régions et parcourt le journal une fois (index des enregistrements par région). Une région est chargée à sa première lecture : son fichier, puis ses enregistrements de LSN supérieur au sien. Un enregistrement incomplet ou de CRC faux à la fin du dernier segment est une écriture interrompue : il est retiré, avec tout ce qui le suit. Une erreur ailleurs est une corruption : l'ouverture échoue. Les anciens journaux par région (`r.<rx>.<rz>.log`) sont rejoués une fois, puis la région est réécrite et le journal supprimé.
- **Régions en mémoire** : une région illisible se lit comme non modifiée et refuse les éditions, sans toucher à ses fichiers. Chaque région a son propre verrou ; les lecteurs reçoivent un instantané par chunk, si bien qu'une édition copie au plus un chunk. Au plus `max_regions` régions (64) restent en mémoire, les moins récemment utilisées étant déchargées. Ces réglages (`DeltaConfig`) ne changent pas les chunks : ils ne font pas partie de l'empreinte.
- **Cache de colonnes** : `ColumnCache` garde au plus N `ColumnSet` (environ 100 Ko chacun avec plantes et corps minéralisés), la moins récemment utilisée étant retirée en premier.
- **Outils de mesure** (crate `nascio-tools`) : `chunkbench` mesure la génération et le maillage des chunks sur 1 et N cœurs (colonnes et chunks par seconde, temps CPU par étape) et la taille des colonnes compressées telles que le serveur les envoie, sur des sites tirés au hasard ou donnés (`--at x,z`) ; `topview` exporte des vues de dessus en PNG (un pixel par bloc : bloc le plus haut de chaque colonne, couleurs du visualiseur, eau mêlée à son lit selon la profondeur, ombrage du relief), sur des sites tirés au hasard (`--seed`), donnés (`--at x,z`) ou sur les rivières les plus profondes (`--rivers N`).


### 5.1 Structures faites main *(validée le 2026-11-25)*
Une structure (arbre fait main, rocher, ruine…) est une boîte de blocs posée par son **ancrage**. L'atelier (`nascio-atelier`) l'écrit. Les arbres du jeu restent paramétriques : une structure d'arbre sert de référence pour en régler les paramètres ; le générateur ne lit pas encore de structure (rochers, ruines… plus tard). Code du format : `nascio-world::structure` (types, lecture, écriture, rotation, validation), sans moteur graphique.
- **Fichier** : un fichier TOML texte par structure, `structures/<nom>.toml` à la racine du dépôt (commité), lisible et comparable dans git. Nom : lettres, chiffres, `_` et `-`.
- **Champs** : `name` ; `size = [sx, sy, sz]` (au plus 128 × 256 × 128) ; `anchor = [x, y, z]`, un bloc de la boîte (pour un arbre, le pied du tronc : premier bloc au-dessus du sol, coin du tronc d'indices les plus faibles) ; `[palette]` : un caractère → un nom de bloc du registre (`.` est réservé au vide) ; puis une table `[[layer]]` par couche horizontale, de bas en haut (`y = 0` à `sy − 1`), avec `rows` : `sz` chaînes (une par `z`) de `sx` caractères (un par `x`).
- **Vide** : `.` ne pose rien, le lieu garde son bloc. Une palette qui nomme `air` creuse.
- **Pose** : le bloc d'ancrage va au point de pose ; chaque bloc va à son décalage depuis l'ancrage. Les noms sont résolus dans le registre du monde ; un nom inconnu refuse la structure.
- **Rotation** : un quart de tour autour de l'axe vertical de l'ancrage, `(x, z) → (−z, x)` par quart de tour, dans le même sens que les plantes paramétriques ; la boîte est recalculée autour des blocs tournés.
- **Écriture** : palette attribuée dans l'ordre des noms triés (`a`, `b`, `c`…), toutes les couches écrites, même vides : une même structure donne toujours le même texte.

---

## 6. Format d'un monde sur disque
```
world-<seed>/
  world.toml          graine, version du générateur, paramètres, GAME_EPOCH
  layers/<nom>.bin    une couche par fichier : en-tête (largeur, hauteur, type, unité) + données brutes little-endian
  deposits.toml       copie du catalogue des gisements utilisé (§4.6)
  blocks.toml         registre des blocs : nom → identifiant u16, couleur, matière, densité, rendu
  deposits.bin        corps des gisements (forme, position, taille, orientation, teneur)
  previews/<nom>.png  aperçus
```
**Graine.** Une graine est un texte quelconque, non vide, pris tel quel : la casse et les espaces comptent, sans normalisation Unicode (les outils retirent seulement les espaces en début et en fin de saisie). Le générateur n'en lit que la valeur sur 64 bits, `blake3("nascio-seed" ‖ texte UTF-8)`, dont on garde les 8 premiers octets en little-endian. Les chiffres sont un texte comme un autre : la graine `42` est hachée elle aussi. `world.toml` garde le texte (`seed = "nascio_dev_2026"`). Le dossier par défaut est `world-<graine>`, où tout caractère autre qu'une lettre, un chiffre, `-` ou `_` devient `_`.

La version du générateur est incrémentée à chaque changement qui modifie le résultat. L'empreinte d'un monde (`hash`) couvre les couches, le catalogue, le registre des blocs et les corps des gisements.

**Empreinte de génération.** Les chunks dépendent du monde et de la configuration `[voxel]`. Cette configuration est celle du générateur (`VoxelConfig::default()`) : elle n'est pas stockée dans le monde, et la modifier incrémente `generator_version` (un test lie le hachage de la config par défaut à la version). L'empreinte de génération combine `World::hash` et le hachage de `[voxel]` ; les deltas y sont rattachés. Une autre configuration n'est acceptée qu'avec l'option de développement `--dev-override` (visualiseur, `topview`, `chunkbench`) : les deltas restent alors en mémoire et toute sortie est marquée `DEV-OVERRIDE` (titre de la fenêtre, noms des fichiers, lignes affichées).

**Déterminisme entre plateformes.** Le code de génération (`core`, `worldgen`, `voxel`) n'appelle pas les fonctions transcendantes de la plateforme (`sin`, `exp`, `powf`, `hypot`…, dont les derniers bits diffèrent entre la CRT de Windows et la glibc) mais `nascio_core::fmath::DetMath`, qui passe par la crate `libm` (portage en Rust pur de la libm de musl) : mêmes bits partout. `sqrt` est exact (IEEE 754) et `powi` se réduit à des multiplications. Une règle clippy (`disallowed-methods`) l'impose ; le rendu et les outils en sont exemptés. Des hachages de référence (monde de graine `42`, un texte, au 1/25 ; 24 chunks dont les coutures, bits exacts de la hauteur de surface en 4 096 points) sont vérifiés par la CI sous Linux et sous Windows.

Pendant la génération, une **fenêtre de progression** (visualiseur, `--generate`) affiche le pourcentage total, l'étape en cours avec sa propre avancée et le temps écoulé. La CLI affiche la même chose en console. La progression ne fait que lire l'avancement : elle n'influe pas sur le résultat.

---

## 7. Interfaces : fenêtre du serveur et client (Bevy + bevy_egui)
**Fenêtre du serveur** (`nascio-server`, fonctionnalité `gui` active par défaut ; `--nogui` la retire et demande le dossier du monde)
- **Boîte de démarrage** : un monde existant (son dossier) ou un nouveau monde, avec sa graine (bouton « Aléatoire »), sa résolution et son dossier (par défaut `world-<graine>` à côté de l'exécutable) ; puis les options de la ligne de commande (données, configuration, adresse d'écoute, nom du serveur, point d'apparition commun, inscription ouverte). Les choix sont gardés dans `server-launch.toml` à côté de l'exécutable ; les options de la ligne de commande les remplacent. Un nouveau monde est généré avec sa progression, puis le serveur démarre.
- **Carte** au centre : elle est **fixe**, sans répétition (le carré du monde dessiné une fois). On peut zoomer et se déplacer, jusqu'aux bords. L'aspect **« Visuel »** est affiché par défaut : relief ombré teinté par la couleur naturelle des biomes, mer plus sombre avec la profondeur, roche nue puis neige en altitude, lacs et grandes rivières.
- À gauche, une colonne défilante :
  - la date **du serveur** (§2.3 : temps réel, curseurs de jour et d'heure, vitesse figée, ×1 ou animée) : les joueurs connectés la voient ;
  - les autres aspects : cartes climatiques évaluées à la date, et couches (dont `geo_context`, `sediment_thickness`, `weathering_depth`, `laterite`, `placer_source`, `deposits` et `traps`, avec les légendes du catalogue copié dans le monde) ;
  - la légende ;
  - la graticule de latitude et de longitude (lignes de latitude espacées selon `sin φ`) ;
  - la superposition **jour/nuit**, calculée par pixel à partir de `e_vis` ;
  - les sites d'apparition (§8.6).
- Infobulle sous le curseur : x, z, φ, λ, heure solaire locale, climat à la date et valeurs des couches.
- Joueurs : un point rouge chacun. Celui qu'on sélectionne dans la liste est cerclé, avec son nom au-dessus. Un glisser du bouton gauche qui part d'un joueur le porte (point rouge translucide sous le curseur) au lieu de déplacer la carte ; au relâchement, une boîte demande de confirmer sa téléportation au point visé (`teleport <nom> x z`).
- En bas, la **console** (hauteur réglable) : les lignes du serveur, et une ligne pour taper les commandes (§8.7).
- À droite, en haut, les **graphiques** des mesures sur 5 min : durée du tick (p50, p99, budget), joueurs, débit envoyé (colonnes, entités), colonnes générées et éditions par seconde. En bas, la **liste des joueurs** :
  - le clic droit sur un joueur ouvre un menu pour le bannir (durée, raison) ou lui écrire ;
  - un bouton ouvre la liste des bannis, où l'on débannit le joueur sélectionné.
- La fenêtre agit par des commandes de console. La fermer arrête le serveur ; `stop` la ferme.
- La **coupe verticale** du sous-sol n'est plus dans une interface. L'outil `geology` de la crate `nascio-tools` l'exporte en PNG (`cargo run -p nascio-tools --release --bin geology -- section <monde> --from x,z --to x,z --out f.png`) : roches de la colonne, Moho, isothermes du sous-sol, gisements. Il mesure aussi les parts de roches et de minerais (`stats`), la profondeur et la température des gisements (`depths`), et trace les courbes de température du sous-sol (`geotherm`).

**Client** (`nascio-viewer`)
- Il s'ouvre sur un menu : « Se connecter », « Paramètres » et « Quitter ».
- « Se connecter » ouvre une boîte avec l'adresse du serveur (127.0.0.1 par défaut), un bouton **« Scanner le réseau local »** (§8.7), le nom du compte et son mot de passe (le secret). Une fois connecté, la vue 3D s'ouvre aux yeux du joueur, à son point d'arrivée (§8.4bis). Le client n'a ni carte ni minicarte.
- **Jeu connecté** : le client prédit son joueur (§8.4bis) et place la caméra à ses yeux. ZQSD (touches physiques WASD) pour marcher, Espace pour sauter (monter en nageant ou en vol), Maj pour s'accroupir (descendre). Deux appuis sur Z à moins de 300 ms font courir. Les administrateurs passent en mode dieu par la commande `/god` du chat ; en mode dieu seulement, deux appuis sur Espace à moins de 300 ms demandent le vol. Une barre de 10 slots en bas de l'écran (molette : curseur ; le nom du bloc s'affiche 5 s au-dessus d'elle quand le curseur change) et une croix au centre servent dans les deux modes : clic gauche casse le bloc visé, clic droit pose celui du slot choisi. En mode survie, la barre est l'inventaire (§8.4bis) ; en mode dieu, dix blocs illimités. Le champ de vision vertical se règle dans les Paramètres (« Champ de vision », de 40° à 100°, 60° par défaut) ; il est 1,3 fois plus large en course et en vol. La souris est capturée pendant le jeu, libérée par Échap, le chat et la mort. Saut automatique en option (« Saut automatique » des Paramètres, décoché par défaut). Les éditions partent des yeux et portent à 5 m. À la mort, un voile gris donne la cause et un bouton « Réapparaître ».
- « Paramètres » : deux colonnes : à gauche distance de vue, horizon lointain, qualité de l'horizon, plein écran (aussi par **F11**, partout), synchronisation verticale, anticrénelage (Désactivé, FXAA, SMAA, MSAA 2x, 4x, 8x ; MSAA 4x par défaut, 8x ramené à 4x si la carte ne le permet pas), champ de vision, saut automatique ; à droite ombres, ombres alpha, transparence et sa distance, magnitude limite des étoiles.
- Le compte, la dernière adresse et les paramètres sont gardés dans `client-settings.toml` à côté de l'exécutable ; le compte et l'adresse sont enregistrés après une connexion réussie. Les options de la ligne de commande les remplacent le temps de la session. Restent en ligne de commande : `--cert`, `--known-servers`, `--token` et les réglages de développement (`--fly`, `--pos`, `--hour`, `--day`, `--bench`, `--screenshot`, `--generate`, `--voxel-config`…).
- **Chat** : Entrée l'ouvre. On y lit les arrivées, les départs, les bannissements, les messages des joueurs, et ceux des administrateurs sous la forme `[Admin]: <message>`. Pendant la saisie, le clavier ne déplace pas la caméra. Les joueurs n'ont aucune commande pour l'instant.
- Une fenêtre donne la raison d'une déconnexion décidée par le serveur.
- Le vol libre sur un monde local, sans serveur (`--fly`), reste un outil de développement : chunks générés sur place, mode dieu, benchmark, captures.

**Mode 3D (vol libre)**
- Caméra libre (ZQSD/WASD et souris, vitesse ajustable de 5 m/s à 2 km/s), téléportation vers des coordonnées (champs x et z du panneau F3, en vol local seulement). La souris est capturée dès que le monde est chargé ; Échap (menu), le chat et les dialogues la libèrent, et la rendent en se fermant.
- Chargement des chunks autour de la caméra par génération asynchrone, maillage glouton (*greedy meshing*), couleurs par bloc ou textures (images nommées selon `docs/textures.md` ; remplacements, faces et teintes déclarés dans `config/blocks.toml`). Distance de vue réglable de 128 à 4 096 m, 512 m au premier lancement.
- **Horizon** : au-delà des chunks, un maillage de hauteurs en anneaux emboîtés dont la résolution diminue de moitié à chaque anneau, sur plusieurs dizaines de km. La portée reste sous 50 km, pour ne jamais revoir le même relief par l'autre côté du tore. Les hauteurs viennent de la même fonction de surface que les chunks, avec des jupes entre niveaux. Aucune couture visible, ni avec les chunks ni à la couture du tore.
  - Les niveaux sont assemblés à partir de **tuiles** (§8.3) : le niveau L échantillonne la grille fixe de pas 16·2^(L + p)/2^q m, où le premier niveau p vaut 0 jusqu'à 2 048 m de vue et 1 au-delà (le niveau 0 couvre la distance de vue), et q dépend de la **qualité de l'horizon** choisie par le joueur dans les paramètres (Basse, Haute, Élevée ; Basse par défaut) : 0 en Basse, 1 en Haute et en Élevée ; chaque niveau compte 292·2^q cellules, si bien qu'il couvre la même surface quelle que soit la qualité, et le niveau le plus grossier est de 256/2^q m (portée d'environ 37 km) (sommet (I, J) en x = I·pas, z = J·pas, lu à la position repliée). En Élevée, chaque niveau est en outre coloré par une texture deux fois plus fine que ses cellules, tirée des tuiles du niveau inférieur, avec réductions et filtrage anisotrope (même géométrie que la Haute). Les tuiles de niveau k ont un pas de 4·2^k m (la Basse lit les niveaux 2 à 6, la Haute 1 à 5, l'Élevée 0 à 5) ; une tuile compte 32×32 sommets. Le centre commun des niveaux est un multiple de 512 m quelle que soit la qualité, non replié, pour rester sur la grille.
  - Un sommet ne porte que la surface dessinée : hauteur du sol (au 1/16 m), niveau de l'eau (au mètre), nature (sol, eau, glace), couleur du sol en sRGB, mêlée à celle des arbres (§5, végétation) ; sous l'eau, la couleur du fond. Le client pose l'eau sur ce fond comme dans les chunks (opacité et assombrissement selon la profondeur, `water_color`), pour un raccord sans marche ; la glace prend la couleur de la table des blocs. Le sol lointain fait de même.
  - **L'horizon ignore les éditions des joueurs** (limite connue) : il montre le monde généré, comme le sol lointain.
  - En réseau, les tuiles viennent du serveur ; en vol libre (`--fly`), elles sont calculées sur place, par la même fonction.
- Rendu relatif à la caméra. Traverser la couture ne doit produire aucun artefact.
- **Courbure d'affichage** (rendu uniquement ; la physique et la génération restent planes) : le shader de sommets des chunks, de l'eau et de l'horizon abaisse chaque sommet de `d² / (2·R_vis)`, où `d` est la distance horizontale à la caméra. `R_vis` *(config `[render] curvature_radius_m`, 200 km, fixe en jeu ; `--curvature-radius` pour le développement ; 0 = plat)* ; le rayon réel, de même circonférence que le tore, vaut `100 km / 2π ≈ 15 915 m`. Les boîtes englobantes des chunks sont prolongées vers le bas de la chute maximale, l'horizon n'est pas soumis au frustum culling. Un point d'altitude `H` est visible depuis l'altitude `h` jusqu'à `√(2·R_vis·h) + √(2·R_vis·H)` : l'horizon ne dessine que les niveaux en deçà, avec `H` le plus haut sommet de l'horizon affiché.
- Soleil, ciel, couvert polaire, aurores, Lune et étoiles selon les §2.5 à §2.8. Connecté, le temps est celui du serveur (§2.3) ; en vol libre local, `--hour` et `--day` le figent (outil de développement).
- **Atmosphère** (rendu uniquement) : une seule fonction, partagée par le dôme du ciel et par les matériaux du relief (le bloc `atmosphere`, identique dans `sky.wesl` et `curvature.wesl`). Elle décrit une atmosphère exponentielle de hauteur d'échelle 8 km et d'épaisseur optique verticale 0,3 au-dessus du sol affiché, abaissé comme le relief. Un rayon au-dessus du limbe recueille l'air qu'il traverse depuis son point le plus bas ; un rayon sous le limbe finit sur le sol. Il n'y a plus de brouillard de distance : le relief reçoit la brume du même air, puis se fond près du bord de l'horizon dans le sol lointain que le dôme montre dans la même direction ; là où le dôme montrerait le ciel (une montagne au-dessus de l'horizon), le relief reste opaque, voilé par la brume de sa distance, pour que le ciel ne transparaisse pas à travers les montagnes. Le relief, la courbure et le sol lointain se raccordent donc sans cassure. Le dôme et les étoiles passent par le même *tone mapping* que les matériaux éclairés. Pour garder le bleu du dôme de M4 malgré ce *tone mapping*, la couleur du ciel clair est saturée (×1,3 à l'horizon, ×1,9 au zénith) et éclaircie (×1,6) avant le mélange gris des nuages, dans la fonction d'air elle-même : la brume reste identique au ciel. Le sol vu au-delà du relief prend la couleur de la surface du monde (une texture périodique de 512², mêmes couleurs que l'horizon), éclairée par le soleil du point vu (`local_sun`, comme le relief) : le côté jour se voit partout où il fait jour, jusqu'au bord du monde affiché ; la brume posée sur un point lointain (relief ou sol) est éclairée par le soleil de ce point ; elle s'efface entre 40 et 50 km vers un albédo moyen, pour ne jamais montrer deux fois le même lieu à travers le tore.
- **Selon l'altitude de la caméra** : le bleu s'éteint à mesure que la colonne d'air au-dessus s'amincit (environ la moitié de la luminosité du zénith à 5 km, un dixième à 20 km, le noir à 100 km). Les étoiles apparaissent en fondu de jour entre environ 10 et 30 km. Une fine bande d'atmosphère reste visible au limbe. La planète cache les étoiles, le Soleil et la Lune sous le limbe. On quitte la couche nuageuse basse (§4.7, à 2 000 m) entre 2 000 et 2 600 m. Le dôme et les étoiles grandissent avec l'altitude pour rester au-delà du relief, ce qui permet de monter jusqu'en orbite. Les étoiles sont des points ronds (profil radial sur chaque petit carré).
- **Échap** en jeu (chat fermé, hors mode dieu) ouvre un petit menu « Reprendre / Paramètres / Quitter » ; la souris y est libre et le clavier ne déplace plus la caméra.
- Panneau de débogage, affiché ou caché par **F3** (ouvert d'emblée avec `--fly`) : position, φ, λ, s, sol, vitesse, mesures de l'image, colonnes et horizon, plancher nocturne, état du ciel, téléportation. Les réglages d'affichage sont dans « Paramètres » (magnitude limite des étoiles : BSC5 jusqu'à la limite absolue de 6,5, qui est aussi la valeur par défaut). Champ de vision vertical réglé dans « Paramètres » (40° à 100°, 60° par défaut ; 1,3 fois plus large en course et en vol, en jeu connecté). Horloge en haut à droite : heure solaire locale et heure de l'origine (λ = 0), puis la température, l'humidité relative et la pression de l'air à la caméra (§4.3). **Sous terre**, ces trois valeurs sont remplacées par la profondeur, la roche et sa température (§4.6), avec une alerte dans le magma ; connecté, le client ne connaît pas la géologie : profondeur et bloc seulement.
- **Ce que le client réseau reçoit pour le ciel** (`WorldSky`, §8.3) : horloge, astronomie, gradient thermique, atmosphère, climat réduit, sol lointain. Il ne lit aucun monde local ; l'argument `world` ne sert qu'au vol libre et à `--generate`.
- Compteur à l'écran des temps CPU et GPU par image ; mode benchmark (trajet de caméra scripté, sortie en ms par image).
- **Cible** : 60 i/s en 1080p, réglages maximum, sur un portable Linux (Ryzen 5 5600H, RTX 3050 Mobile).

---

## 8. Réseau (`nascio-server`, `nascio-client`, `nascio-protocol`)

### 8.1 Architecture
- Un seul processus serveur, autoritaire, sans découpage du monde. Simulation à tick fixe de 20 Hz sur son propre fil ; réseau asynchrone sur d'autres fils. Les entrées des clients sont traitées par identifiant de joueur croissant.
- Les messages de contrôle sont encodés en postcard, dans des trames « longueur varint + contenu » ; `PROTOCOL_VERSION` vaut 22 et augmente à chaque changement de format (crate `nascio-protocol`, sans réseau). Le client (`nascio-client`) ne dépend que de `nascio-core`, `nascio-chunk`, `nascio-physics` et `nascio-protocol`.
- Transport QUIC (TLS 1.3, rustls) : un flux bidirectionnel de contrôle, des flux unidirectionnels pour les colonnes, les colonnes lointaines, les tuiles d'horizon et `WorldSky` (un octet de type en tête : 0 colonne, 1 tuile, 2 ciel, 3 colonne lointaine ; pour une colonne ou une colonne lointaine, suivi d'un numéro d'envoi en varint, croissant sur la connexion : le client garde le plus récent de chaque colonne), des datagrammes non fiables pour les états des entités, les commandes du joueur et son état autoritaire, chacun précédé d'un octet de type (serveur : 0 entités, 1 état du joueur ; client : 0 commandes).

### 8.2 Poignée de main
Le client envoie la version du protocole, son nom de compte et une preuve d'identité, dans le canal chiffré (certificat du serveur épinglé) :
- **un jeton du site**, cas normal des joueurs. Le site, qui gère l'inscription et l'invitation, signe en Ed25519 `base64url(postcard(Claims) ‖ signature)`, où `Claims` = {version, nom, serveur visé (`server_id`), émission et expiration en ms UTC, nonce de 16 octets}. Le serveur ne connaît que la clé publique (`site_public_key`). Il vérifie, dans l'ordre :
  1. la signature ;
  2. la version, l'audience et le nom (celui du message) ;
  3. une validité d'au plus 5 min ;
  4. l'expiration et l'émission dans le futur, avec ±30 s de tolérance d'horloge ;
  5. une émission postérieure au démarrage du serveur + 30 s, car les nonces sont gardés en mémoire et un redémarrage ne doit pas ouvrir de fenêtre de rejeu ;
  6. un nonce jamais vu (usage unique).

  Un jeton valide crée le compte s'il n'existe pas ;
- **un secret**, réservé par défaut aux comptes administrateurs (`secret_login` = `admin`, `all` ou `none`). Le serveur le vérifie avec Argon2id et un sel par compte.

Ensuite, le serveur refuse un compte banni (bannissement par compte, temporaire ou permanent, avec sa raison, signalé seulement après une preuve valide). Une deuxième connexion du même compte, avec une preuve valide, prend la place de la session ouverte : l'ancienne reçoit `Kick` (« connected elsewhere »), son joueur est retiré et sauvé (position, inventaire, modes), puis la nouvelle entre (un client planté se reconnecte sans attendre le délai d'inactivité de 30 s). Il bloque une adresse après trop d'échecs. Enfin, il répond avec `generator_version`, l'empreinte de génération, la table des blocs (leurs définitions : identifiant, nom, couleur, matière, densité), le point d'arrivée du joueur (§8.4bis, §8.6), la physique des joueurs (`PlayerParams`), son mode (marche ou vol), s'il est administrateur (`admin`, lu à la connexion) son heure UTC et le réglage du temps (`TimeFlow`, §2.3, puis `Time` à chaque changement). Le client mesure le décalage de son horloge (le hello puis des `Ping`, une par seconde pendant 8 s puis toutes les 30 s ; l'aller-retour le plus court est retenu, à la manière de NTP) et dérive le temps du jeu de l'UTC du serveur ainsi estimée : aucune horloge interne.

#### Format du jeton, octet par octet
Un jeton est la chaîne `base64url(charge ‖ signature)` : alphabet URL de la RFC 4648 §5 (`A–Z a–z 0–9 - _`), **sans** remplissage `=`, au plus 512 caractères. Le serveur refuse une forme non canonique, c'est-à-dire des bits de fin non nuls.

La **charge** enchaîne les champs suivants, dans cet ordre et sans séparateur (c'est l'encodage postcard de `Claims`) :

| Champ | Encodage |
|---|---|
| `version` | 1 octet, vaut `0x01` |
| `name` | longueur en varint, puis les octets UTF-8 (3 à 16 caractères parmi `A–Z a–z 0–9 _`) |
| `server` | longueur en varint, puis les octets UTF-8 (le `server_id` visé) |
| `issued_unix_ms` | entier signé de 64 bits en zigzag, puis en varint |
| `expires_unix_ms` | même encodage ; au plus `issued_unix_ms` + 300 000 |
| `nonce` | 16 octets bruts, aléatoires (pas de longueur) |

Définitions des encodages :
- **varint** (LEB128 non signé) : 7 bits par octet, poids faible d'abord ; le bit `0x80` signale qu'un octet suit.
- **zigzag** : `(v << 1) ^ (v >> 63)`, avec un décalage arithmétique, interprété comme un entier non signé de 64 bits.

La **signature** fait 64 octets. C'est une signature Ed25519 (RFC 8032, sans pré-hachage ni contexte) de la charge, telle quelle. Le serveur la reconnaît comme les 64 derniers octets ; tout le reste est la charge, qui doit se lire exactement, sans octet de trop.

**Vecteurs de test** (vérifiés par `crates/server/src/token.rs`, test `fixed_vectors`). Ed25519 est déterministe : une implémentation correcte doit retrouver exactement ces valeurs.

Entrées :
- graine de la clé privée (32 octets) : `000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f` ;
- `name = "alice"`, `server = "eu-1"`, `issued_unix_ms = 1 800 000 000 000`, `expires_unix_ms = 1 800 000 300 000` ;
- `nonce = a0 a1 a2 … af`.

Clé publique attendue :
- en hexadécimal : `03a107bff3ce10be1d70dd18e74bc09967e4d6309ba50d5f1ddc8664125531b8` ;
- en base64url, la forme de `site_public_key` : `A6EHv_POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg`.

Charge attendue (40 octets) :
```
01                                  version
05 616c696365                       "alice"
04 65752d31                         "eu-1"
80c0e285e368                        issued  (zigzag 3 600 000 000 000)
c08f8786e368                        expires (zigzag 3 600 000 600 000)
a0a1a2a3a4a5a6a7a8a9aaabacadaeaf    nonce
```

Signature attendue :
```
dcc27d3b4a7db6312a01d13fef72eb799d6d31bd823e03e11cdbdaa09de5ed04
7dd3a820d744721b2871441d61af9c7f0919e3f26684d7fc9ba5f53eab981808
```

Jeton attendu (139 caractères) :
```
AQVhbGljZQRldS0xgMDiheNowI-HhuNooKGio6SlpqeoqaqrrK2ur9zCfTtKfbYxKgHRP-9y63mdbTG9gj4D4Rzb2qCd5e0EfdOoINdEchsocUQdYa-cfwkZ4_JmhNf8m6X1PquYGAg
```

### 8.3 Chunks
- Codec v2 : un octet de version, la palette (nombre puis identifiants, varints), puis des plages (indice de palette, longueur − 1), varints, dans l'ordre des indices des blocs (`x`, puis `z`, puis `y`) ; pas de plages quand la palette n'a qu'une entrée : un chunk uniforme tient en 3 à 5 octets.
- Une colonne transporte aussi ses données de rendu, calculées par le serveur à partir du climat : bloc teinté, couleurs des quatre coins (`f32`), profondeur de l'eau de chaque colonne locale.
- Les chunks voyagent par lots compressés en zstd (niveau 19) ; l'unité de cache du serveur est la colonne encodée et compressée, complète ou lointaine, faite une fois et partagée entre les clients, invalidée par une édition (la colonne et ses 8 voisines). Cache en mémoire compté en octets (`cache_mb_per_player` par joueur en ligne, entre `cache_mb` et `cache_max_mb`) ; derrière lui, un cache disque (`disk_cache_mb`) des colonnes par version, qui survit aux redémarrages. Les colonnes autour des sites d'apparition (`prefetch_spawn_m`) et devant les joueurs rapides sont construites à l'avance quand aucun joueur n'attend.
- Le serveur choisit les colonnes envoyées : rayon demandé par le client (sa distance de vue + 64 m, `ClientMsg::ViewRadius`), borné par `chunk_radius_m` (4 160 m par défaut). Il les envoie par **anneaux** (`[[rings]]`, annoncés dans `ServerHello.rings`) : colonnes complètes jusqu'à 512 m (là où le client dessine la pleine résolution), puis **colonnes lointaines** en cellules de 2 m jusqu'à 1 024 m, de 4 m jusqu'à 2 048 m et de 8 m jusqu'à 4 096 m. Ordre d'envoi : les colonnes complètes à moins de `near_first_m` (512 m, tout l'anneau complet par défaut), puis toutes les lointaines, puis les autres colonnes complètes s'il en reste, chaque groupe de la plus proche à la plus lointaine, **celles de devant d'abord** (`[ahead]`, `nascio_core::ahead`) : « devant » est la direction du mouvement du joueur sur la dernière demi-seconde, ou celle de son regard sous 2 m/s (`moving_m_s`) ; au-delà de 64 m (`near_m`), une colonne à l'angle θ de cette direction compte pour `near + (d − near)·(1 + weight·(1 − cos θ))`, soit, avec `weight` 1, deux fois plus loin sur le côté et trois fois derrière. La direction est arrondie à 16 secteurs, avec une marge avant d'en changer. Le client maille ses colonnes (et les génère en vol local) dans le même ordre (`[render.ahead]`). Une colonne qui entre dans un anneau plus fin est renvoyée aussitôt ; une colonne qui passe à un anneau plus grossier garde son niveau dans `forget_margin_m` (64 m). Le client ne génère jamais de terrain.
- **Colonne lointaine** (`FarColumn`) : la valeur représentative (règle de `nascio_chunk::lod`) de chaque cellule et de chaque cellule de la bordure d'un bloc, pour les seuls chunks qui peuvent montrer une face, chacun avec son `cy` ; teinte grossie (profondeur d'eau d'une cellule : la plus grande de ses colonnes) ; codage palette et plages du codec v2, zstd. Le serveur la produit sans remplir les chunks qu'aucune édition n'atteint, avec un résultat identique au grossissement des chunks remplis. Les éditions (`Blocks`) ne vont qu'aux détenteurs de la colonne complète ; une édition renvoie les colonnes lointaines de ses 3 × 3 colonnes à leurs détenteurs, après les colonnes plus proches qui leur manquent.
- Le client tient chaque colonne complète ou lointaine. Une colonne lointaine se maille seule ; une colonne complète voisine d'une lointaine prend sa bordure dans les cellules de celle-ci.
- **Tuiles d'horizon** (§7) : le client les demande (`ClientMsg::Tiles`, 64 clés au plus par message, niveau < 8 ; un horizon Élevé compte environ 7 500 tuiles). Le serveur les calcule à la demande, les garde en cache (`cache_tiles`, 32 768) pour tous les clients et les envoie dès que les colonnes complètes à moins de `tiles_after_m` (128 m) sont parties, avant le reste des colonnes, sur le même budget, en priorité QUIC inférieure (le client n'affiche ses chunks qu'une fois que son horizon, fait de ces tuiles, a un trou pour eux ; quand la caméra sort du niveau 0 de l'horizon affiché, après une téléportation, il masque cet horizon et affiche ses chunks dès leur arrivée, jusqu'à ce que l'horizon du nouveau centre soit construit). Le premier horizon (connexion, changement de distance de vue ou de qualité) se remplit niveau par niveau : le client demande les tuiles du niveau le plus grossier d'abord et affiche chaque niveau dès que ses tuiles sont là ; en Élevée, toute la géométrie (couleurs des sommets) passe avant les tuiles des textures, qui remplacent ensuite ces couleurs niveau par niveau. Quand le centre se déplace, les niveaux du nouveau centre restent remplacés ensemble. Une file de `max_queued_tiles` (16 384) tuiles par joueur ; au-delà, la demande est ignorée et le client redemande après 10 s. Codec (format 3 ; le format 2 avait des tuiles de niveau 0 à 16 m) : clé, hauteurs au 1/16 m en écarts varint, eaux en écarts, un octet de nature par sommet, couleurs des sommets de sol et d'eau (couleur du fond) en écarts d'octets, le tout en zstd.
- **`WorldSky`** (`ClientMsg::Sky`, une fois par connexion) : horloge, astronomie, gradient thermique, atmosphère ; climat réduit sur 125² cellules de 800 m (harmoniques annuelles des nuages, de la neige, de la température, de l'humidité, des précipitations et du vent en composantes cartésiennes, amplitude diurne, hauteur moyenne de la cellule ; chaque champ sur 16 bits sur sa plage) ; sol lointain en 512² RGB ; clé, réglages et calibration de la météo (§4.7, protocole 24) ; postcard puis zstd. 589 Ko sur le monde `nascio_dev_2026`, construit en 2,1 s au premier démarrage, 0,8 s avec le cache de la calibration. **Ni graine ni géologie** dans `WorldSky` ou dans une tuile : `crates/protocol/tests/no_geology.rs` le vérifie.
- **Cache disque du client** : `client-cache/g<generator_version>-<empreinte>/` à côté de l'exécutable, avec `sky-p<protocole>.bin` et `tiles-f<format>/<niveau>_<i>_<j>.bin`. Le ciel est lu dans le cache avant d'être demandé, et une tuile avant d'être demandée. Une empreinte qui n'est pas hexadécimale désactive le cache.
- Les éditions sont diffusées à la fin de chaque tick, par chunk (`Blocks` : indice local et bloc de chaque édition) ; une édition refusée est signalée au client (`EditRefused`).
- **Prédiction des éditions** (client) : au clic, le client montre l'édition tout de suite. Il la garde dans une surcouche au-dessus de son miroir, une file par cellule, lue par la physique prédite, le maillage et la visée. Un `Blocks` plus récent que la colonne confirme l'édition la plus ancienne de la cellule s'il porte le même bloc ; avec un autre bloc, le serveur a raison et la file de la cellule est vidée. `EditRefused` retire l'édition la plus ancienne de la cellule ; une édition sans réponse après `edit_timeout_ms` (1 000 ms, `client-settings.toml`) tombe. La cellule montre alors ce que le serveur a envoyé. L'inventaire n'est pas prédit, ni une pose qui chevaucherait la boîte du joueur.
- **Remaillage** (client) : une cellule dont le bloc affiché change remaille sa colonne, plus la voisine en x et/ou en z si la cellule est sur ce bord (x ou z local à 0 ou 31 ; pour un coin, aussi la diagonale, que lit l'occlusion ambiante), sur le tore. Une confirmation conforme ne remaille rien. Ces remaillages passent avant les colonnes en attente de maillage. Une édition n'est acceptée que dans une colonne à laquelle le joueur est abonné, et le joueur est abonné à une colonne avant que le serveur la lise.
- Une colonne, complète ou lointaine, porte une version : le plus grand, sur ses 3 × 3 colonnes, du numéro de la dernière édition de chaque colonne (0 si jamais éditée ; après un redémarrage, le numéro du fichier de sa région pour une colonne éditée), lu avant ses chunks. Un lot d'éditions porte le LSN de sa dernière édition ; le client l'applique à une colonne de version inférieure et le garde tant que la colonne n'est pas arrivée (colonnes et contrôle voyagent sur des flux différents). Au-dessus des chunks d'une colonne, il n'y a que de l'air.
- **Colonnes en cache** (protocole 20) : `ServerHello.column_cache` nomme le cache (empreinte de l'identifiant aléatoire de l'historique des éditions, de la version du protocole et de la table des blocs). Le client garde les colonnes reçues, complètes et lointaines, dans `columns-<nom>/`, par paquets de 25 × 25 colonnes, au plus `column_cache_mb` (2 048 Mo), les paquets les plus éloignés supprimés d'abord. Il annonce celles qu'il tient (`Have`) à la connexion, puis en avançant ; le serveur commence à envoyer après l'annonce (3 s au plus). Une colonne que le client tient au niveau et à la version où elle serait envoyée ne l'est pas : le serveur la cite (`Kept`, avec son numéro d'envoi), et le client la lit sur son disque, ou la redemande (`Resend`) s'il ne l'a plus.

### 8.4 Entités et débit
- Grille spatiale de 32 m ; pour chaque client, un accumulateur de priorité (distance, ancienneté du dernier envoi) ; les 64 entités les plus prioritaires à 20 Hz, les autres à 5 Hz au moins.
- Positions quantifiées (1/64 m ; lacet sur 16 bits, tangage sur 8 bits), envoyées en différence par rapport au dernier état confirmé par le client. Chaque datagramme porte un numéro (`seq`) et le tick du serveur ; le client acquitte les numéros reçus (`Ack`, flux de contrôle). Une entité en différence désigne le datagramme qui lui sert de base (au plus 64 datagrammes plus tôt) ; sinon elle est envoyée en entier. Une entité sortie du rayon (`entity_radius_m`, 256 m) est envoyée comme retirée jusqu'à l'acquittement du retrait.
- Le client affiche les entités 100 ms derrière le serveur, par interpolation sur le tore, avec une extrapolation de 250 ms au plus.
- Budget par client `client_budget_bytes_per_s` (1 Mo/s) : état du joueur et entités, puis éditions, puis chunks.

### 8.4bis Mouvement
Le serveur est autoritaire sur le mouvement des joueurs ; le client le prédit avec la même physique (crate `nascio-physics`, partagée, sans génération).
- **Commandes** : le client envoie à 20 Hz ses commandes numérotées, une par pas de 1/60 s (touches, cap sur 16 bits, vitesse de vol), en répétant les 32 dernières non acquittées. Le serveur les applique dans l'ordre, une fois chacune, et saute (en les comptant) celles qu'aucun datagramme ne porte plus.
- **Simulation** : le serveur simule chaque joueur avec `nascio-physics`, contre les blocs mêmes qu'il envoie aux clients (air au-dessus d'une colonne, inconnu au-dessous). Chaque tick, il applique au plus 3 pas plus un de rattrapage, dans un crédit de 3 pas par tick gardé jusqu'à 9 : envoyer plus vite ne fait pas aller plus vite. Une commande qui lit une cellule inconnue attend. Sans aucun datagramme de commandes pendant 250 ms, le serveur avance le joueur sans touche, numérote ces pas à la suite et les acquitte ; les vraies commandes de ces numéros sont ignorées, et un client qui reçoit un acquittement au-delà de sa dernière commande numérote la suivante à `ack + 1 + ⌈RTT × 60⌉ + 3`.
- **Chute libre** : hors vol et hors d'un fluide, la descente subit la traînée de l'air, proportionnelle à la pression aux pieds (profil de l'atmosphère du monde, §4.3) et au carré de la vitesse : `a = g − k·v²`, `k = g / v_t² × p / p_ref`, appliquée de façon implicite à chaque pas (`v ← (v − g·dt) / (1 + k·|v|·dt)`). La vitesse terminale vaut `terminal_speed` (210 km/h) à `drag_pressure_hpa` (1 000 hPa), soit 208 km/h au niveau de la mer, et croît comme `√(p_ref / p)` en altitude ; un joueur qui descend plus vite que la vitesse terminale de l'air où il arrive est freiné jusqu'à elle. `max_fall_speed` (300 m/s) borne la chute là où l'air manque. Pas de traînée à la montée d'un saut. Le serveur donne l'atmosphère du monde aux paramètres envoyés au client.
- **État** : à chaque tick, avant les entités et dans le même budget, le serveur envoie l'état du joueur : position et vitesse en `f64` exacts, au sol, dans un fluide, mode, numéro de la dernière commande appliquée.
- **Prédiction** : le client prédit son joueur avec la même physique sur les blocs de son miroir, rejoue ses commandes non acquittées sur chaque état et lisse les corrections (τ = 100 ms ; recalage au-delà de 2 m, à la mort, à la réapparition et au changement de mode). Une édition sous la plage d'une colonne lui fait oublier la colonne, qu'il redemande (`ClientMsg::Resend`). Après une réapparition, il ignore les états qui n'acquittent pas encore une commande créée après elle.
- **Arrivée** : un joueur revient à sa dernière position, gardée avec son compte à son départ, à l'arrêt du serveur et toutes les 60 s (`position_save_s`) ; un joueur mort à son départ revient à son point d'apparition. À l'arrivée et à la réapparition, un joueur dans des blocs va à la place libre la plus proche, à 10 m au plus ; sans place, il meurt d'étouffement à sa dernière position, ou reçoit un autre point près du même site s'il était à son point (§8.6).
- **Mort** : un joueur qu'une édition enferme est posé sur les blocs, sauf si la rangée au-dessus de sa tête est solide : il meurt d'étouffement. Toucher le magma tue. `Died { cause }` prévient le client ; un mort ne bouge plus et n'est plus vu des autres ; `Respawn` le ramène au point de son compte (`Respawned`).
- **Mode dieu** : réservé aux administrateurs (`ClientMsg::God`, commande `/god [on|off]` du chat, sans argument elle bascule, ou console `god <nom> on|off`), confirmé par `ServerMsg::God` ; le compte garde le mode dieu et le vol au départ du joueur (`modes` dans `accounts.toml`), rendus à la connexion suivante tant qu'il est administrateur ; les poses n'utilisent pas l'inventaire. Le quitter revient au mode survie, à pied s'il volait. L'autre mode de jeu est le **mode survie** : inventaire, pas de vol.
- **Inventaire** (mode survie) : 10 slots de 32 blocs, tenu par le serveur et envoyé entier (`ServerMsg::Inventory`) après l'arrivée et à chaque changement. Un bloc cassé va dans le premier slot de ce bloc non plein, sinon dans le premier slot vide, sinon il est perdu. Une pose (`SetBlock.slot`) prend un bloc du slot nommé, qui doit le contenir. Gardé dans le compte, par nom de bloc, au départ et toutes les `position_save_s`.
- **Vol** : en mode dieu seulement (`ClientMsg::Fly`, demandé par deux appuis sur Espace à moins de 300 ms, ou commande de console `fly <nom> on|off`, qui met aussi en mode dieu) ; sans gravité, jusqu'à 120 m/s (`fly_max_speed`), sans traverser les blocs. Le client vole à 20 m/s fixes (la molette ne règle plus rien). Descendre jusqu'à se poser sur un bloc rend la marche (dans `nascio-physics`, donc identique côté serveur et côté client) ; voler à l'horizontale au ras du sol ou buter contre un plafond ne l'interrompt pas. Le changement de mode n'affiche aucun message.
- **Téléportation** : réservée aux administrateurs, par la console (`teleport <nom> <x> <z> [y]`, ou `tp`), la carte de la fenêtre ou le chat (`/teleport [nom] <x> <z> [y]`, ou `/tp` ; à trois mots, un premier mot qui n'est pas un nombre est le nom). x et z sont ramenés sur le tore. Le serveur attend que les colonnes à moins de 11 m du point soient générées, puis pose les pieds à `y`, ou à défaut sur le bloc le plus haut qui n'est pas de l'air (arbre compris ; sur l'eau, à sa surface ; sur une couche de neige, à son dessus) ; la règle d'arrivée place ensuite le joueur à la place libre la plus proche à moins de 10 m, et sans place la téléportation est refusée. Le joueur garde son mode ; ses commandes en attente sont abandonnées (`ServerMsg::Teleported`, que le client traite comme une réapparition). Le joueur et le demandeur lisent `Chat::Teleported` ; un refus revient au seul demandeur (`Chat::Command`). Une ligne de chat qui commence par `/` est une commande, jamais diffusée.

### 8.5 Limites et abus
- Chaque client a des seaux de jetons pour ses messages de contrôle et ses éditions ; au-delà, le message est ignoré ou l'édition refusée, et après trop de refus (`kick_after_violations`, 500) le client est expulsé. Exception : les datagrammes de commandes et les acquittements (`Ack`) en excès sont jetés sans compter comme des refus, car un client renvoie d'un coup son arriéré après une coupure de sa liaison ; mais un épisode de dépassement qui dure plus de `overrun_kick_after_s` (10 s), sans pause d'une seconde, expulse le client.
- Une adresse est bloquée après `login_failures_per_min` (5) échecs de connexion par minute. Au plus `account_hash_concurrency` hachages Argon2id ont lieu à la fois.
- Le serveur simule lui-même chaque joueur (§8.4bis) ; un seau de jetons limite les datagrammes de commandes (`input_datagrams_per_s`, 40). La portée d'édition (`edit_reach_m`, 5 m) se mesure des yeux, tels qu'ils étaient après la commande que porte `SetBlock.cmd`, au point le plus proche de la cellule ; une édition qui précède sa commande attend au plus une seconde ; un bloc qui fait obstacle ne se pose pas dans un joueur vivant ; un mort n'édite pas. Une demande de mode dieu ou de vol d'un non-administrateur est refusée et consignée ; en mode survie, une pose absente du slot nommé est refusée.
- Les refus sont consignés dans `<data>/server/abuse.log` (heure, adresse, compte, type, détail), sans jamais de secret ; le premier événement de chaque type est écrit, puis un sur cent.
- Le serveur refuse de démarrer avec `server_id = "dev"` (ou vide) sur une adresse non locale ; il écoute par défaut sur `127.0.0.1:7777`.

### 8.6 Apparition
- Un monde a **10 sites d'apparition** (`spawn_sites`). Le serveur les tire de la graine du monde à son premier démarrage (flux `spawn/sites`, colonnes tirées uniformément sur le tore jusqu'à en trouver 10 valides) et les garde dans `<data>/server/spawn_sites.toml`, avec l'empreinte de génération : ils ne bougent plus, même si les règles changent. Un même monde donne toujours les mêmes sites.
- Une colonne valide, pour un site comme pour un joueur :
  - est **sur la terre ferme** : aucune eau (mer, lac, rivière) au-dessus de son bloc de surface ;
  - a son bloc de surface **sous 1 000 m** (`spawn_max_elevation_m`) ;
  - est **hors de la bande polaire** : `s > S_CLEAR` (3 000 m), là où finit le couvert nuageux forcé (§2.7).
- À sa première connexion, un compte reçoit un point tiré au hasard (aléa du système) à **moins de 300 m** (`spawn_radius_m`) d'un site lui aussi tiré au hasard, uniformément dans le disque, et qui suit les mêmes règles ; après 256 essais sans colonne valide, le site lui-même. Le point est gardé dans le compte (`accounts.toml`) : le joueur y réapparaît à chaque connexion, jusqu'à ce qu'un objet ou une mécanique de jeu permette de le changer.
- Le joueur apparaît au centre de la colonne, debout sur son bloc de surface. `spawn_xz` (configuration, ou `--spawn-xz`) remplace tout cela par un point unique pour tous, pour les tests de charge.
- Un point d'apparition **obstrué** (aucune place libre à 10 m) est remplacé par un autre point tiré à 300 m au plus du même site, gardé dans le compte (8 tirages au plus, puis l'étouffement). Avec `spawn_xz`, le nouveau point est tiré autour du point fixe et n'est pas gardé.

### 8.7 Chat, administration et découverte
- **Chat** (protocole v7) : `ClientMsg::Chat { text }` et `ServerMsg::Chat`, qui porte l'arrivée, le départ ou le bannissement d'un joueur, le message d'un joueur ou celui d'un administrateur. Le client formule ces lignes dans sa langue. Le serveur retire les caractères de contrôle et coupe à 256 caractères. Un joueur peut écrire 1 ligne par seconde, avec une rafale de 5 (`chat_per_s`, `chat_burst`) ; au-delà, ses lignes sont ignorées et notées dans `abuse.log`. Un joueur banni n'a pas de ligne de départ.
- **Console** (terminal et fenêtre) : `help`, `list`, `stats`, `seed` (graine du monde), `kick`, `ban`, `unban`, `bans`, `adduser`, `admin`, `fly <nom> on|off`, `god <nom> on|off`, `teleport <nom> <x> <z> [y]` (alias `tp`), `spawns`, `message <texte>` (à tous) et `tell <nom> <texte>` (à un joueur). Les joueurs lisent `[Admin]: <texte>`.
- **Commandes du chat** : une ligne qui commence par `/` est une commande, jamais diffusée. `/help` répond au seul joueur la liste des commandes qu'il peut écrire (`Chat::Commands`, protocole 21) : `/help`, et pour un administrateur `/god [on|off]` et `/teleport` (alias `/tp`). Le statut d'administrateur est lu à chaque commande.
- **Découverte sur le réseau local** : le serveur écoute en UDP sur `discovery_port` (7778 ; 0 pour couper), à l'adresse de `bind`. Il ne répond qu'aux sondes de 1 200 octets, et sa réponse n'est jamais plus grande que la sonde (pas d'amplification). La réponse donne le port du jeu, `server_id`, le nombre de joueurs et le maximum, et le certificat. Le client diffuse sa sonde sur le réseau local et à 127.0.0.1, ou l'envoie à l'adresse saisie. Il **épingle le certificat** à la première connexion à une adresse (`known_servers.toml`) et refuse ensuite un certificat différent ; `--cert` impose un fichier. Question ouverte : la confiance au premier usage, à remplacer pour les serveurs publics, par exemple par une empreinte publiée par le site.
