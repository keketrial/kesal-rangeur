# Notes de version / Changelog

## 0.1.13 — 17/12/2026

**Correction : épisodes d'une saison en cours rangés dans un seul dossier de saison propre**
- Des épisodes arrivés chacun dans leur propre dossier (`Titre.S04E01.Titre.de.l.episode.MULTi.1080p…-GROUPE/`) ou en fichiers seuls sont maintenant rangés **ensemble dans un seul dossier de saison** (`Titre.S04.MULTi.1080p…-GROUPE/`), au lieu d'être posés en vrac à côté des autres saisons. La vidéo et le `.nfo` vont directement dans ce dossier, sans sous-dossier par épisode.
- Le titre de l'épisode (et `REPACK`) n'apparaît plus dans le nom du dossier de saison. Si les épisodes viennent de groupes différents, le nom du premier épisode vu est gardé pour toute la saison.

**Amélioration : reconnaissance des titres**
- Les **titres alternatifs TMDB** (titres internationaux, titres de sortie dans d'autres pays) sont maintenant comparés quand le titre principal ne suffit pas : un film ou une série dont le nom de fichier porte son titre anglais ou original est reconnu avec son année.
- À année égale, une fiche **nettement plus populaire** l'emporte sur une fiche presque inconnue du même nom, au lieu de laisser l'élément dans « À trier ».

## 0.1.12 — 10/12/2026

**Nouveauté : mettre de côté ce qu'on ne veut plus voir**
- Bouton **« Ignorer »** sur chaque doublon, et **« Ignorer tous les doublons »** : l'élément disparaît de la liste et n'y revient plus aux analyses suivantes. Pratique pour des séries remises dans le dossier d'arrivée seulement pour être partagées (qBittorrent) alors qu'elles sont déjà dans la bibliothèque. Rien n'est déplacé, copié ni supprimé.
- Nouvel onglet **« Mis de côté »** dans le Détail, avec « Remettre dans la liste » (la liste est gardée dans `ignores.json`).

**Correction : épisodes arrivés au compte-gouttes**
- Quand une série est rangée en dossiers de saison nommés comme la release (`Titre.S28.MULTi.1080p.WEB.H265-GROUPE/`), un épisode seul est maintenant rangé dans le dossier de sa saison, créé au même format si la saison est nouvelle (`Titre.S29.MULTi.1080p.WEB.H265-GROUPE/`), et les épisodes suivants le rejoignent. Avant, il était posé en vrac à la racine de la série.
- Une série à créer dont le premier fichier est un épisode seul reçoit aussi un dossier de saison dans `Titre (Année)/`.
- Un épisode déjà présent dans la bibliothèque est reconnu comme doublon même quand la fiche TMDB est incertaine.

**Correction : regroupement et fiches choisies à la main**
- Le regroupement des séries tient compte de la fiche TMDB choisie à la main pour une série, au lieu d'écarter le dossier pour « fiche incertaine ».

**Correction : reconnexions à qBittorrent**
- L'appli ouvrait une nouvelle session qBittorrent à chaque analyse, ce qui éjectait celle du navigateur (qBittorrent n'en garde qu'un nombre limité). Elle réutilise maintenant sa session et ne se reconnecte que si qBittorrent l'a perdue.

**Correction**
- Un élément rangé disparaît tout de suite de la liste (si « Ne plus afficher ce qui est déjà rangé » est cochée), sans attendre l'analyse suivante.

## 0.1.11 — 07/12/2026

**Correction**
- **Une série déjà rangée ne revient plus dans la liste.** Si une analyse se terminait pendant la copie d'une série (ou d'un film), elle gardait une liste périmée et proposait de nouveau de ranger ce qui venait de l'être. L'élément est maintenant masqué dès que son rangement figure dans l'Historique et que la copie est bien dans la bibliothèque, même dans le dossier de sa série.

## 0.1.10 — 06/12/2026

**Nouveauté : garder les fichiers sources sans les revoir**
- Nouvelle case **« Ne plus afficher ce qui est déjà rangé »** sur chaque dossier d'arrivée (cochée par défaut). Avec l'action **Copier**, les fichiers restent dans le dossier de téléchargement (pour continuer à les partager avec qBittorrent), mais ce que l'appli a déjà rangé ne revient plus dans la liste à chaque analyse. L'élément reste dans l'Historique ; il réapparaît si le rangement est annulé ou si la copie disparaît de la bibliothèque.
- Pour supprimer l'original une fois rangé, l'action **Déplacer** existe toujours (la copie est vérifiée avant de supprimer). En **Copier**, l'appli ne supprime rien.

**Correction**
- **Un torrent terminé n'attend plus pour rien.** Quand qBittorrent annonçait un téléchargement fini, la liste le proposait tout de suite, mais le bouton « Ranger » réclamait encore le délai de calme (« pas prêt : modifié récemment »). Le rangement ne réclame plus de délai pour un torrent terminé.
- **Un film déjà rangé ne reste plus dans la liste.** Un film posé à plat dans une destination (dessin animé, films…) n'était pas reconnu comme déjà rangé : il restait affiché et un second clic donnait « la destination existe déjà ». Il disparaît maintenant dès que son rangement est dans l'Historique et que le fichier est en bibliothèque.
- **Copie vers un partage réseau (SMB/CIFS).** La copie normale recopiait aussi les droits du fichier, ce que certains montages refusent (« accès refusé » alors que l'écriture est permise). Seul le contenu est maintenant copié.

## 0.1.9 — 06/12/2026

**Correction**
- **Saison à la racine de la bibliothèque.** Quand une série n'avait qu'un dossier de saison posé tel quel à la racine (`Titre.S01.MULTi.1080p-GROUPE`), la saison suivante était rangée *dans* ce dossier. Elle va maintenant dans un vrai dossier de série au nom TMDB, `Titre (Année)/`, créé à côté.

**Nouveauté : regroupement des séries**
- Nouvel onglet **Regroupement** (et commande `kesal-rangeur regroup <config> [titre]`) : il prépare, **en essai à blanc**, le déplacement de chaque dossier de saison posé à la racine dans le dossier de sa série, avec l'arborescence exacte (noms de dossiers) avant validation.
- Rien n'est renommé ni supprimé : un dossier est seulement déplacé d'un cran (même disque, instantané). Chaque regroupement se valide série par série (mode Manuel) et **s'annule d'un clic** ; les dossiers de série créés sont retirés à l'annulation s'ils sont vides. Les séries dont la fiche TMDB est incertaine sont écartées et listées.
- Les cartes « à ranger » montrent l'arborescence (bibliothèque → dossier de la série → dossier reçu).
- Après un regroupement, la bibliothèque Plex/Jellyfin concernée est actualisée.

**Nouveauté : qBittorrent dit quand un téléchargement est fini**
- **À quoi ça sert.** Avant, l'appli devinait qu'un fichier était fini quand rien n'avait changé depuis quelques minutes. Maintenant, si tu relies qBittorrent, **c'est lui qui le dit** : un élément est rangeable dès qu'il est à 100 % (en partage ou en pause après partage), sans attendre le délai de calme. Il reste « En attente » (avec « téléchargement en cours (42 %) ») tant qu'il n'est pas fini, en pause, en vérification ou en déplacement, même si ses fichiers sont déjà sur le disque. L'action « Copier » ne gêne pas le partage.
- **Comment la régler.** Réglages → Plex, Jellyfin, Home Assistant → *qBittorrent* : adresse de son interface Web (`http://…:8080`), identifiant, mot de passe (rangé dans `secrets.json`, jamais dans les réglages), et la **correspondance des dossiers**, une ligne par dossier, `chemin vu par qBittorrent = chemin sur la machine de l'appli` (ex. `/downloads = /run/media/moi/Disque/Torrents` quand qBittorrent tourne dans Docker). « Tester les services » vérifie la connexion.
- **Sécurité.** Si qBittorrent est injoignable ou ne connaît pas l'élément, l'appli revient au délai de calme habituel : rien ne se bloque. Dans le fichier de réglages : `qbittorrent_url`, `qbittorrent_user`, `qbittorrent_paths`.

## 0.1.8 — 02/12/2026

**Amélioration**
- **Changer la destination d'une saison la change pour toute la série.** Quand tu choisis une destination (ou une fiche) pour une saison, les autres saisons de la même série déjà en attente prennent tout de suite le même choix, sans avoir à les refaire une par une. Les saisons qui arriveront plus tard aussi. Une autre série n'est pas touchée.

## 0.1.7 — 01/12/2026

**Correction**
- **Plex/Jellyfin** : après un rangement, c'est la bibliothèque du dossier où le fichier est réellement arrivé qui est actualisée (avant, celle de la catégorie reconnue : une série de téléréalité déjà rangée dans « series » n'apparaissait pas dans Plex).

## 0.1.6 — 29/11/2026

**Correction**
- Série déjà rangée par saisons (`S01`, `S02`, « Saison 1 »…) : avec les noms d'origine gardés, un nouvel épisode va maintenant dans **son dossier de saison** (créé au même format s'il manque), au lieu d'être posé en vrac dans le dossier de la série. Les séries en vrac ne changent pas.

## 0.1.5 — 28/11/2026

**Nouveauté : remplacer un doublon par une meilleure qualité**
- Sur un doublon, l'appli montre **les deux versions côte à côte** (résolution, source, langues, taille) et propose **Remplacer** (modes Manuel et Auto).
- En mode **Auto**, le remplacement est fait seul, mais uniquement quand la nouvelle version est **sûrement meilleure** : aucune langue perdue, résolution connue des deux côtés, pas de version filmée en salle (CAM, TS, LD, MD), fichier pas deux fois plus petit, titre et année sûrs.
- L'ancienne version n'est pas supprimée tout de suite : elle va dans `.kesal-corbeille`, vidée après **7 jours**. D'ici là, le remplacement est annulable depuis l'Historique.
- Films (un dossier contenant plusieurs films n'est jamais touché) et séries, épisode par épisode. Disponible avec les noms d'origine gardés.
- La qualité est lue dans les noms des fichiers et des dossiers.

**Correction**
- **Jellyfin 12** : nouvelle méthode de connexion (l'ancienne est refusée).

## 0.1.4 — 26/11/2026

**Nouveauté**
- La **version installée** est maintenant affichée en haut de l'interface, à côté du nom (un clic ouvre la page des versions sur GitHub), pour savoir en un coup d'œil quelle version tourne.

## 0.1.3 — 26/11/2026

**Nouveauté : une saison ou une série entière peut arriver par-dessus des épisodes déjà rangés**
- Quand une saison (ou une intégrale) arrive alors que la série est déjà en partie dans la bibliothèque, l'appli compare **épisode par épisode** : ceux qui sont déjà là ne sont pas recopiés, **seuls les épisodes manquants sont rangés**, dans le dossier de leur saison s'il existe.
- Si tout est déjà là : « tous les épisodes existent déjà » (doublon). Les fichiers en double restent dans le dossier d'arrivée, rien n'est jamais supprimé ni écrasé.
- Une saison reçue dont les épisodes suivent ceux de la bibliothèque (ex. 4 à 6 après 1 à 3) n'est plus bloquée par « saison déjà présente ».
- Par prudence, si certains noms de la bibliothèque ne permettent pas de lire le numéro d'épisode, l'appli garde l'ancien comportement plutôt que de risquer un doublon. Cette comparaison s'applique avec les noms d'origine gardés (pas encore avec le nommage personnalisé).

## 0.1.2 — 26/11/2026

**Correction**
- Une destination qui n'est qu'une **coquille vide** (dossiers sans aucun fichier, restes d'un ancien rangement raté) ne bloque plus le rangement : l'appli la reprend au lieu de répondre « la destination existe déjà ». Un dossier qui contient le moindre fichier reste protégé, rien n'est jamais écrasé.

**Publication**
- L'image Docker est construite automatiquement à partir des programmes déjà compilés (bien plus rapide).

## 0.1.1 — 26/11/2026

**Corrections importantes**
- Un dossier **sans aucune vidéo** n'est plus jamais rangé. Avant, un dossier créé par Resilio avant l'arrivée de son contenu pouvait être jugé « prêt » et déplacé vide : la série devenait introuvable dans Plex. Il reste maintenant « en attente » (*aucune vidéo pour l'instant*), et le rangement manuel est refusé aussi.
- Un dossier vide n'est plus compté comme « **déjà présent** » : une saison n'existe que si une vraie vidéo (plus de 0 octet) s'y trouve ; un dossier de film sans vidéo n'entre plus dans l'index des doublons.

**Nouveautés**
- **Windows** : le programme se lance par un simple double-clic (sans argument, il démarre l'interface). Ouvrez ensuite <http://localhost:3050>.
- L'**analyse automatique** se fait toutes les **2 minutes** par défaut (0 = seulement à la demande).
- Mot de passe : blocage après 5 essais ratés (15 minutes, par adresse), en-têtes de sécurité.
- README en français, anglais et espagnol avec lien de téléchargement ; exemple Docker `ghcr.io/keketrial/kesal-rangeur`.

*English: folders without any video are never filed nor counted as "already present" (fixes series going missing when Resilio created the folder before its content); the Windows build starts with a double-click; automatic scan every 2 minutes by default; login lockout after 5 failed attempts.*

## 0.1.0 — 26/11/2026

Première version publique : reconnaissance des films et séries avec TMDB (titres dans votre langue), doublons, copie/déplacement (reflink, lien physique, copie), modes Simulation / Manuel / Auto, « À trier », historique avec annulation, Plex / Jellyfin / Home Assistant, interface web, Docker, serveur MCP.

> Défaut connu, corrigé en 0.1.1 : un dossier vide pouvait être rangé comme s'il était complet. Préférez la 0.1.1.
