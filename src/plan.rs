//! Essai à blanc : décide, pour chaque élément qui arrive, ce qui serait fait. Ne touche à rien.

use crate::config::{Category, Config, Input};
use crate::library::{self, LibEntry};
use crate::parser::{self, Release};
use crate::tmdb::{self, Candidate, Media, Tmdb};
use crate::naming::{self, Formats};
use crate::norm;
use crate::replace::{self, Remplacement};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use walkdir::WalkDir;

const TEMP_EXT: &[&str] = &["!sync", "part", "!qb", "tmp", "crdownload", "partial", "download"];

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "etat", rename_all = "snake_case")]
pub enum Settle {
    Pret,
    /// Transfert en cours (fichier temporaire présent).
    Transfert { fichier: String },
    /// Modifié récemment : encore `minutes` minutes à attendre.
    Attente { minutes: u64 },
    /// Aucune vidéo (non vide) dedans : les fichiers ne sont pas encore arrivés (ex. dossier créé par Resilio avant son contenu).
    Vide,
}

#[cfg(unix)]
fn ctime_of(md: &std::fs::Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let secs = u64::try_from(md.ctime()).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}
#[cfg(not(unix))]
fn ctime_of(_md: &std::fs::Metadata) -> Option<SystemTime> {
    None
}

/// Un élément est prêt si aucun fichier temporaire n'est présent et que rien n'a changé depuis `settle_minutes`.
pub fn check_settled(path: &Path, settle_minutes: u64) -> Settle {
    let mut newest = SystemTime::UNIX_EPOCH;
    let mut video = false;
    for e in WalkDir::new(path) {
        let Ok(e) = e else {
            return Settle::Transfert { fichier: "dossier illisible (droits ?)".into() };
        };
        let name = e.file_name().to_string_lossy().to_lowercase();
        if let Some(ext) = name.rsplit_once('.').map(|x| x.1) {
            if TEMP_EXT.contains(&ext) {
                return Settle::Transfert { fichier: e.file_name().to_string_lossy().to_string() };
            }
        }
        if let Ok(md) = e.metadata() {
            if md.is_file() && md.len() > 0 && name.rsplit_once('.').map_or(false, |x| parser::is_video_ext(x.1)) {
                video = true;
            }
            if let Ok(m) = md.modified() {
                // Resilio garde la date d'origine : une date dans le futur (horloge de la seedbox en avance) ne doit pas bloquer
                // éternellement. On prend alors la date de changement locale (ctime), qui est le vrai moment d'arrivée.
                let m = if m > SystemTime::now() + Duration::from_secs(60) { ctime_of(&md).unwrap_or_else(SystemTime::now) } else { m };
                newest = newest.max(m);
            }
        }
    }
    // Un dossier sans aucune vidéo n'est jamais « prêt » : on ne range pas une coquille vide.
    if !video {
        return Settle::Vide;
    }
    let age = SystemTime::now().duration_since(newest).unwrap_or(Duration::ZERO);
    let need = Duration::from_secs(settle_minutes * 60);
    if age >= need {
        Settle::Pret
    } else {
        Settle::Attente { minutes: ((need - age).as_secs() + 59) / 60 }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Reconnu {
    pub tmdb_id: u64,
    pub media: Media,
    pub titre: String,
    pub titre_original: String,
    pub annee: Option<u16>,
    pub categorie: Category,
    pub affiche: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// Sera rangé : `vers` est le chemin final.
    Ranger {
        vers: PathBuf,
        nouveau_dossier: bool,
        /// Saison du nom d'origine → saison de la fiche TMDB (ex. S02 → S01 pour « Nordholm 2 »).
        renumerotation: Option<(u16, u16)>,
        renommages: Vec<Renommage>,
        /// Chemins exacts (nommage activé) ; vide = noms d'origine conservés.
        fichiers: Vec<Placement>,
    },
    /// Déjà présent.
    Doublon { existant: PathBuf, raison: String },
    /// Doute : à valider à la main.
    ATrier { raison: String, propositions: Vec<String> },
    /// Pas encore prêt.
    Attendre { raison: String },
    /// Rien à faire (fichier parasite…).
    Ignorer { raison: String },
    /// Déjà rangé pendant cette session.
    Fait { vers: PathBuf },
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub source: PathBuf,
    /// Dossier d'arrivée dont l'élément provient.
    pub entree: PathBuf,
    pub nom: String,
    pub release: Release,
    pub reconnu: Option<Reconnu>,
    /// Fiches TMDB proposées (pour « À trier » et pour l'affiche).
    pub candidats: Vec<Candidate>,
    pub decision: Decision,
    /// Doublon qu'on peut remplacer par la version qui arrive.
    pub remplacement: Option<Remplacement>,
    /// qBittorrent a confirmé que le téléchargement est terminé (le délai sans modification ne s'applique plus).
    #[serde(default)]
    pub termine: bool,
}

/// Index des films déjà rangés (pour les doublons).
#[derive(Clone)]
pub struct MovieIndex {
    pub entries: Vec<(String, Option<u16>, u32, PathBuf)>, // titre, année, qualité, chemin
}

impl MovieIndex {
    pub fn scan(roots: &[PathBuf]) -> MovieIndex {
        let mut entries = Vec::new();
        for root in roots {
            let Ok(rd) = std::fs::read_dir(root) else { continue };
            for e in rd.filter_map(|e| e.ok()) {
                let name = e.file_name().to_string_lossy().to_string();
                if library::is_junk_name(&name) {
                    continue;
                }
                let p = e.path();
                if p.is_file() && !p.extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext) {
                    continue;
                }
                // un dossier sans aucune vidéo n'est pas « déjà présent »
                if p.is_dir() && !library::has_video(&p) {
                    continue;
                }
                let r = parser::parse(&name);
                if r.title.is_empty() {
                    continue;
                }
                entries.push((r.title.clone(), r.year, r.quality_score(), p));
            }
        }
        MovieIndex { entries }
    }
    /// Cherche un film déjà présent qui porte l'un des titres donnés (même année à 1 près).
    pub fn find(&self, titles: &[&str], year: Option<u16>) -> Option<&(String, Option<u16>, u32, PathBuf)> {
        self.entries.iter().find(|e| movie_matches(e, titles, year))
    }
    /// Tous les exemplaires qui correspondent.
    pub fn find_all(&self, titles: &[&str], year: Option<u16>) -> Vec<&(String, Option<u16>, u32, PathBuf)> {
        self.entries.iter().filter(|e| movie_matches(e, titles, year)).collect()
    }
}

fn movie_matches((t, y, _, _): &(String, Option<u16>, u32, PathBuf), titles: &[&str], year: Option<u16>) -> bool {
    let year_ok = match (year, y) {
        (Some(a), Some(b)) => a.abs_diff(*b) <= 1,
        _ => true,
    };
    year_ok && titles.iter().any(|q| !q.is_empty() && norm::similarity(q, t) >= 0.93)
}

/// Nettoie un nom pour en faire un nom de dossier.
pub fn safe_name(s: &str) -> String {
    let cleaned = s
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Windows/SMB : pas de point ni d'espace final, pas de nom réservé (CON, NUL…)
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    const RESERVED: &[&str] = &["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3"];
    if RESERVED.contains(&cleaned.to_lowercase().as_str()) { format!("_{cleaned}") } else { cleaned }
}

/// Remplace le numéro de saison `from` par `to` dans un nom (S02E01 → S01E01, S02 → S01).
pub fn renumber_season(name: &str, from: u16, to: u16) -> String {
    let re = regex::Regex::new(&format!(r"(?i)(^|[^A-Za-z0-9])S0*{from}(E\d|[^A-Za-z0-9]|$)")).unwrap();
    // deux passes : des occurrences voisines (« S02.S02 ») se chevauchent sur le séparateur
    let once = |t: &str| re.replace_all(t, |c: &regex::Captures| format!("{}S{:02}{}", &c[1], to, &c[2])).to_string();
    once(&once(name))
}

/// Un fichier à ranger : d'où il vient, où il ira (chemins complets). Rempli seulement si le nommage est activé.
#[derive(Debug, Clone, Serialize)]
pub struct Placement {
    pub src: PathBuf,
    pub dst: PathBuf,
}

/// Dossier de la bibliothèque où vivent déjà les épisodes de la saison `season` (le plus utilisé).
/// Peut être le dossier de la série lui-même quand les épisodes sont posés en vrac.
fn season_dir(show: &Path, season: u16) -> Option<PathBuf> {
    let mut count: HashMap<PathBuf, usize> = HashMap::new();
    for w in WalkDir::new(show).min_depth(1).max_depth(3).into_iter().filter_map(|e| e.ok()) {
        if !w.file_type().is_file() || !w.path().extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext) {
            continue;
        }
        let rel = w.path().strip_prefix(show).unwrap_or(w.path());
        if let Some((s, _)) = naming::episode_of(rel, None) {
            if s == season {
                if let Some(parent) = w.path().parent() {
                    *count.entry(parent.to_path_buf()).or_default() += 1;
                }
            }
        }
    }
    count.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.components().count().cmp(&a.0.components().count()))).map(|(p, _)| p)
}

/// Le sous-dossier de la série qui est le dossier de la saison `season` (« S03 », « Saison 3 »…), s'il existe déjà.
fn existing_season_folder(show: &Path, season: u16) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(show)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter(|e| {
            let r = parser::parse(&e.file_name().to_string_lossy());
            r.title.is_empty() && r.seasons.as_slice() == [season]
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found.into_iter().next()
}

/// Dossier de saison à utiliser dans une série déjà rangée par saisons : celui qui existe, sinon un nouveau au même
/// format que les autres. `None` si la série n'a aucun dossier de saison (épisodes en vrac : on ne change rien).
fn season_folder_for(show: &Path, season: u16) -> Option<PathBuf> {
    existing_season_folder(show, season).or_else(|| {
        let style = naming::detect_season_style(show)?;
        Some(show.join(style.replace("{s00}", &format!("{season:02}")).replace("{s}", &season.to_string())))
    })
}

/// Mot qui marque le début des étiquettes techniques d'une release (langue, définition, source…) : tout ce qui
/// précède, entre le numéro d'épisode et ce mot, est le titre de l'épisode.
fn est_etiquette(mot: &str) -> bool {
    let re = regex::Regex::new(r"(?i)^(multi|multi\.?vf[fi2]?|french|truefrench|vff|vfi|vf2|vf|vof|vostfr|vo|\d{3,4}[pi]|web|webrip|web-dl|webdl|bluray|hdtv|hdrip|dvdrip|amzn|nf|dsnp|atvp|hmax|ad)$").unwrap();
    re.is_match(mot)
}

/// Nom de dossier de saison déduit d'un nom d'épisode, sans extension : « Show.S29E01.Titre.MULTi.1080p.WEB-GRP » →
/// « Show.S29.MULTi.1080p.WEB-GRP » (le titre de l'épisode et les marques REPACK/FiNAL ne vont pas dans le dossier).
fn season_folder_stem(stem: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)\b(S\d{1,3})(?:E\d{1,3})+(?:-E?\d{1,3})*").unwrap();
    let m = re.find(stem)?;
    let (avant, saison) = (&stem[..m.start()], re.replace(m.as_str(), "$1").to_string());
    let reste = &stem[m.end()..];
    let mots: Vec<&str> = reste.split('.').collect();
    // on saute le titre de l'épisode jusqu'à la première étiquette technique ; s'il n'y en a pas, on garde tout
    let debut = mots.iter().position(|w| est_etiquette(w));
    let reste = match debut {
        Some(i) => mots[i..].join("."),
        None => reste.trim_start_matches('.').to_string(),
    };
    let out = if reste.is_empty() { format!("{avant}{saison}") } else { format!("{avant}{saison}.{reste}") };
    (!out.is_empty() && out != stem).then_some(out)
}

/// Nom du dossier de saison qu'on déduit du nom d'un fichier épisode (vidéo). `None` si ce n'est pas un épisode vidéo.
fn season_folder_name(file: &str) -> Option<String> {
    let path = Path::new(file);
    if !path.extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext) {
        return None;
    }
    season_folder_stem(&path.file_stem()?.to_string_lossy())
}

/// Dossiers de saison déjà décidés pour une série qui n'en a pas encore (série, saison) : tous les épisodes d'une même
/// saison reçus ensemble, de groupes différents, vont dans le même dossier — celui du premier vu.
static NOUVEAUX_DOSSIERS: Mutex<Option<HashMap<(PathBuf, u16), String>>> = Mutex::new(None);

fn dossier_de_saison_a_creer(show: &Path, season: u16, nom: &str) -> Option<PathBuf> {
    let mut g = NOUVEAUX_DOSSIERS.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(n) = map.get(&(show.to_path_buf(), season)) {
        return Some(show.join(n));
    }
    let n = season_folder_stem(&Path::new(nom).file_stem().map(|x| x.to_string_lossy().to_string()).filter(|_| Path::new(nom).extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext)).unwrap_or_else(|| nom.to_string()))?;
    if map.len() > 2000 {
        map.clear();
    }
    map.insert((show.to_path_buf(), season), n.clone());
    Some(show.join(n))
}

/// Dossier de saison pour un épisode seul quand la série est rangée en dossiers « nom de release » : celui où se
/// trouvent déjà les épisodes de cette saison, sinon un nouveau dossier déduit du nom de l'épisode. `None` si la série
/// n'est pas rangée ainsi (épisodes en vrac : on ne change rien).
fn episode_season_dir(show: &Path, season: u16, file: &str) -> Option<PathBuf> {
    if let Some(d) = season_dir(show, season) {
        if d.parent() == Some(show) {
            return Some(d);
        }
    }
    let par_saison = std::fs::read_dir(show).ok()?.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).any(|e| {
        let r = parser::parse(&e.file_name().to_string_lossy());
        !r.title.is_empty() && r.seasons.len() == 1
    });
    if !par_saison {
        return None;
    }
    dossier_de_saison_a_creer(show, season, file)
}

/// Épisode seul dans un dossier de série à créer : « Série (Année)/Show.S03.GROUPE/Show.S03E01.GROUPE.mkv », pas en vrac
/// à côté des futurs dossiers de saison. `None` pour tout le reste (dossier reçu, plusieurs saisons, renumérotation).
fn episode_in_season_folder(show: &Path, source: &Path, seasons: &[u16], name: &str, sans_renumerotation: bool) -> Option<PathBuf> {
    if !sans_renumerotation || !source.is_file() || seasons.len() != 1 {
        return None;
    }
    Some(dossier_de_saison_a_creer(show, seasons[0], name)?.join(name))
}

/// Où poser un élément dans une série existante quand on conserve les noms. Si la série est rangée par saisons,
/// il va dans son dossier de saison, pas en vrac à côté des dossiers.
fn series_target(show: &Path, seasons: &[u16], season_pack: bool, name: &str) -> PathBuf {
    let by_season = match seasons {
        [s] => season_folder_for(show, *s),
        _ => None,
    };
    // Un épisode seul dans une série dont les saisons sont des dossiers nommés comme la release
    // (« Show.S28.MULTi.1080p…-GRP ») : il va avec les épisodes de sa saison, ou dans un dossier de saison créé au même
    // format. Avant, il était posé en vrac à côté des dossiers de saison.
    if let ([s], None, false) = (seasons, &by_season, season_pack) {
        if let Some(dir) = episode_season_dir(show, *s, name) {
            return dir.join(name);
        }
    }
    match by_season {
        // saison complète en dossier, saison encore absente : le dossier reçu devient le dossier de saison
        Some(dir) if season_pack && !dir.exists() => dir,
        Some(dir) => dir.join(name),
        None => show.join(name),
    }
}

/// Fichiers d'un élément (chemins relatifs et tailles). Un fichier seul donne son propre nom.
pub fn list_files(source: &Path) -> Vec<(PathBuf, u64)> {
    if source.is_file() {
        let sz = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
        return vec![(PathBuf::from(source.file_name().unwrap_or_default()), sz)];
    }
    WalkDir::new(source)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && !library::is_junk_name(&e.file_name().to_string_lossy()))
        .map(|e| (e.path().strip_prefix(source).unwrap_or(e.path()).to_path_buf(), e.metadata().map(|m| m.len()).unwrap_or(0)))
        .collect()
}

fn abs_src(source: &Path, rel: &Path) -> PathBuf {
    if source.is_file() { source.to_path_buf() } else { source.join(rel) }
}

/// Un renommage prévu, relatif au dossier de la release.
#[derive(Debug, Clone, Serialize)]
pub struct Renommage {
    pub ancien: String,
    pub nouveau: String,
}

/// Liste des fichiers vidéo à renommer dans un dossier de release (chemins relatifs).
fn renames_for(dir: &Path, from: u16, to: u16) -> Vec<Renommage> {
    let mut out = Vec::new();
    for e in WalkDir::new(dir).min_depth(1).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
        let rel = e.path().strip_prefix(dir).unwrap_or(e.path()).to_string_lossy().to_string();
        let nouveau = renumber_season(&rel, from, to);
        if nouveau != rel {
            out.push(Renommage { ancien: rel, nouveau });
        }
    }
    out
}

/// Choix fait à la main (« À trier ») : retenu pour les prochaines fois.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub media: Media,
    pub id: u64,
    pub category: Option<Category>,
}

/// Clé d'un choix retenu : titre + année + (pour une saison seule) le numéro de saison. Sans la saison, un choix
/// fait pour « Nordholm S01 » s'appliquerait aussi à S02, S03 et S04, qui sont d'autres fiches.
pub fn choice_key(rel: &Release) -> String {
    let kind = match rel.seasons.as_slice() {
        [s] => format!("tv:S{s}"),
        _ if rel.is_series_like() => "tv".to_string(),
        _ => "any".to_string(),
    };
    format!("{}|{}|{}", norm::key(&rel.title), rel.year.map(|y| y.to_string()).unwrap_or_default(), kind)
}

/// Clé « série » d'un choix (sans la saison) : réutilisée si la fiche choisie possède la saison qui arrive.
pub fn series_key(rel: &Release) -> String {
    format!("{}|{}|tv", norm::key(&rel.title), rel.year.map(|y| y.to_string()).unwrap_or_default())
}

pub struct Planner {
    pub cfg: Arc<Config>,
    pub tmdb: Arc<Tmdb>,
    movies: MovieIndex,
    pub series: BTreeMap<Category, Vec<LibEntry>>,
    choices: Mutex<HashMap<String, Choice>>,
    choices_path: PathBuf,
    /// Dernier état lu chez qBittorrent (None = non configuré ou injoignable).
    qb: Mutex<Option<crate::qbit::Snapshot>>,
    /// Dernier message d'erreur de qBittorrent (pour l'affichage).
    pub qb_erreur: Mutex<Option<String>>,
}

fn category_from_mode(mode: &str) -> Option<Category> {
    serde_json::from_value(serde_json::Value::String(mode.to_string())).ok()
}

impl Planner {
    /// Lit les bibliothèques existantes (peut prendre une vingtaine de secondes sur un NAS : à lancer hors du thread async).
    pub fn new(cfg: Arc<Config>, tmdb: Arc<Tmdb>) -> Planner {
        let mut roots: Vec<PathBuf> = cfg.film_libraries.clone();
        if let Some(d) = cfg.destinations.get(&Category::Film) {
            roots.push(d.clone());
        }
        let mut series = BTreeMap::new();
        for (cat, dir) in &cfg.destinations {
            if *cat != Category::Film {
                series.insert(*cat, library::scan_series(dir).unwrap_or_default());
            }
        }
        let choices_path = cfg.data_dir.join("choices.json");
        let choices = std::fs::read_to_string(&choices_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let movies = MovieIndex::scan(&roots);
        Planner { cfg, tmdb, movies, series, choices: Mutex::new(choices), choices_path, qb: Mutex::new(None), qb_erreur: Mutex::new(None) }
    }

    /// Même bibliothèques déjà lues, autres réglages (sert aux essais de configuration : pas de nouvelle lecture du NAS).
    pub fn variant(&self, cfg: Arc<Config>, tmdb: Arc<Tmdb>, rescan_films: bool) -> Planner {
        let movies = if rescan_films {
            let mut roots: Vec<PathBuf> = cfg.film_libraries.clone();
            if let Some(d) = cfg.destinations.get(&Category::Film) {
                roots.push(d.clone());
            }
            MovieIndex::scan(&roots)
        } else {
            self.movies.clone()
        };
        Planner { choices_path: self.choices_path.clone(), choices: Mutex::new(self.choices.lock().unwrap().clone()), series: self.series.clone(), movies, cfg, tmdb, qb: Mutex::new(self.qb.lock().unwrap().clone()), qb_erreur: Mutex::new(None) }
    }

    /// Films déjà présents (titre lu, année, chemin), pour l'onglet Bibliothèque.
    pub fn movie_list(&self) -> Vec<(String, Option<u16>, PathBuf)> {
        let mut v: Vec<_> = self.movies.entries.iter().map(|(t, y, _, p)| (t.clone(), *y, p.clone())).collect();
        v.sort_by(|a, b| norm::key(&a.0).cmp(&norm::key(&b.0)).then(a.1.cmp(&b.1)));
        v
    }
    pub fn movie_count(&self) -> usize {
        self.movies.entries.len()
    }

    pub fn set_choice(&self, rel: &Release, ch: Choice) {
        let mut m = self.choices.lock().unwrap();
        if ch.media == Media::Tv && rel.seasons.len() == 1 {
            m.insert(series_key(rel), ch.clone()); // la prochaine saison de cette série ne redemandera pas
        }
        // Même fiche, nouvelle destination : les choix déjà faits saison par saison pour cette série suivent, sinon l'un d'eux
        // garderait l'ancienne destination.
        if let (Media::Tv, Some(cat)) = (ch.media, ch.category) {
            let prefix = format!("{}|{}|tv:S", norm::key(&rel.title), rel.year.map(|y| y.to_string()).unwrap_or_default());
            for (k, v) in m.iter_mut() {
                if k.starts_with(&prefix) && v.media == Media::Tv && v.id == ch.id {
                    v.category = Some(cat);
                }
            }
        }
        m.insert(choice_key(rel), ch);
        if let Ok(t) = serde_json::to_string_pretty(&*m) {
            let _ = std::fs::create_dir_all(&self.cfg.data_dir);
            let _ = std::fs::write(&self.choices_path, t);
        }
    }

    /// Fiche déjà choisie à la main pour cette série (toutes saisons confondues), s'il y en a une.
    pub fn series_choice(&self, rel: &Release) -> Option<Choice> {
        self.choices.lock().unwrap().get(&series_key(rel)).cloned()
    }

    pub fn choices_count(&self) -> usize {
        self.choices.lock().unwrap().len()
    }

    fn rule_category(&self, titles: &[&str]) -> Option<Category> {
        self.cfg.rules.iter().find_map(|r| titles.iter().any(|t| norm::similarity(t, &r.title) >= 0.95).then_some(r.category))
    }

    /// Dossier de série « Titre (Année) » (ou selon le format réglé) pour la fiche `c`, sous `root`.
    pub fn show_folder(&self, c: &Candidate, root: &Path) -> PathBuf {
        let dir = match c.year {
            Some(y) => format!("{} ({y})", safe_name(&c.title)),
            None => safe_name(&c.title),
        };
        match self.cfg.naming.formats() {
            Some(fmt) => {
                let ctx = naming::Ctx { n: c.title.clone(), y: c.year, ..Default::default() };
                root.join(naming::render(&fmt.series_folder, &ctx).map(|v| v.join(" ")).unwrap_or(dir))
            }
            None => root.join(dir),
        }
    }

    /// Cherche le dossier de série existant qui correspond (toutes catégories confondues).
    fn find_series(&self, titles: &[&str], year: Option<u16>) -> Option<&LibEntry> {
        let mut best: Option<(&LibEntry, f32)> = None;
        for list in self.series.values() {
            for e in list {
                if e.title.is_empty() {
                    continue;
                }
                let year_ok = match (year, e.year) {
                    (Some(a), Some(b)) => a.abs_diff(b) <= 1,
                    _ => true,
                };
                if !year_ok {
                    continue;
                }
                let s = titles.iter().map(|t| norm::similarity(t, &e.title)).fold(0.0, f32::max);
                // à ressemblance égale, un vrai dossier de série passe avant un dossier de saison posé à la racine
                let s = if e.bare { s - 0.001 } else { s };
                if s >= 0.9 && best.map_or(true, |(_, bs)| s > bs) {
                    best = Some((e, s));
                }
            }
        }
        best.map(|(e, _)| e)
    }

    /// Film déjà présent ? On essaie l'année de TMDB puis celle du nom de fichier (les fichiers portent souvent une autre année).
    fn find_movie(&self, names: &[&str], tmdb_year: Option<u16>, rel_year: Option<u16>) -> Option<&(String, Option<u16>, u32, PathBuf)> {
        self.movies.find(names, tmdb_year.or(rel_year)).or_else(|| match (rel_year, tmdb_year) {
            (Some(r), Some(t)) if r != t => self.movies.find(names, Some(r)),
            _ => None,
        })
    }

    /// Même chose pour les dossiers de série.
    fn find_series_years(&self, names: &[&str], tmdb_year: Option<u16>, rel_year: Option<u16>) -> Option<&LibEntry> {
        self.find_series(names, tmdb_year.or(rel_year)).or_else(|| match (rel_year, tmdb_year) {
            (Some(r), Some(t)) if r != t => self.find_series(names, Some(r)),
            _ => None,
        })
    }

    /// Relit l'état des torrents chez qBittorrent (si configuré). En cas de panne, on garde l'ancien délai sans modification.
    pub async fn refresh_qbit(&self) {
        let i = &self.cfg.integrations;
        let pass = crate::config::Secrets::load(&self.cfg.data_dir).qbittorrent;
        if i.qbittorrent_url.trim().is_empty() || pass.is_empty() {
            *self.qb.lock().unwrap() = None;
            *self.qb_erreur.lock().unwrap() = None;
            return;
        }
        match crate::qbit::fetch(&i.qbittorrent_url, &i.qbittorrent_user, &pass).await {
            Ok(list) => {
                *self.qb.lock().unwrap() = Some(crate::qbit::Snapshot::from_torrents(list, &i.qbittorrent_paths));
                *self.qb_erreur.lock().unwrap() = None;
            }
            Err(e) => {
                *self.qb.lock().unwrap() = None;
                *self.qb_erreur.lock().unwrap() = Some(e);
            }
        }
    }

    pub async fn plan_input(&self, input: &Input) -> anyhow::Result<Vec<Item>> {
        self.refresh_qbit().await;
        let mut names: Vec<_> = std::fs::read_dir(&input.path)?.filter_map(|e| e.ok()).collect();
        names.sort_by_key(|e| e.file_name());
        let mut items = Vec::new();
        for e in names {
            items.push(self.plan_one(input, &e.path()).await);
        }
        Ok(items)
    }

    /// Décide pour un seul élément du dossier d'arrivée.
    pub async fn plan_one(&self, input: &Input, path: &Path) -> Item {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let release = parser::parse(&name);
        let mut item = Item {
            source: path.to_path_buf(),
            entree: input.path.clone(),
            nom: name.clone(),
            release,
            reconnu: None,
            candidats: vec![],
            decision: Decision::Ignorer { raison: String::new() },
            remplacement: None,
            termine: false,
        };
        if library::is_junk_name(&name) {
            item.decision = Decision::Ignorer { raison: "fichier système".into() };
            return item;
        }
        if std::fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            item.decision = Decision::Ignorer { raison: "lien symbolique (ignoré par sécurité)".into() };
            return item;
        }
        if path.is_file() && !path.extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext) {
            item.decision = Decision::Ignorer { raison: "pas une vidéo".into() };
            return item;
        }
        // qBittorrent sait mieux que nous si le téléchargement est fini.
        let verdict = self.qb.lock().unwrap().as_ref().map(|s| s.verdict(path)).unwrap_or(crate::qbit::Verdict::Inconnu);
        if let crate::qbit::Verdict::EnCours(raison) = &verdict {
            item.decision = Decision::Attendre { raison: raison.clone() };
            return item;
        }
        item.termine = verdict == crate::qbit::Verdict::Termine;
        let settle = if item.termine { 0 } else { input.settle_minutes };
        match tokio::task::block_in_place(|| check_settled(path, settle)) {
            Settle::Pret => {}
            Settle::Transfert { fichier } => {
                item.decision = Decision::Attendre { raison: format!("transfert en cours ({fichier})") };
                return item;
            }
            Settle::Attente { minutes } => {
                item.decision = Decision::Attendre { raison: format!("modifié récemment, encore {minutes} min") };
                return item;
            }
            Settle::Vide => {
                item.decision = Decision::Attendre { raison: "aucune vidéo pour l'instant (fichiers pas encore arrivés)".into() };
                return item;
            }
        }
        item.decision = self.decide(&mut item, input).await;
        // Doublon : peut-on le remplacer par ce qui arrive ? (seulement avec les noms d'origine gardés)
        if matches!(item.decision, Decision::Doublon { .. }) && self.cfg.naming.formats().is_none() {
            item.remplacement = self.replacement(&item).await;
            // La comparaison fichier par fichier est plus fiable que le nom du dossier seul : le motif la suit.
            if let (Some(rep), Decision::Doublon { raison, .. }) = (&item.remplacement, &mut item.decision) {
                if raison.starts_with("déjà présent (la nouvelle version") && !rep.paires.iter().any(|p| p.auto) {
                    *raison = "déjà présent".into();
                }
            }
        }
        item
    }

    /// Ce qui serait remplacé si on acceptait la version qui arrive à la place de celle de la bibliothèque.
    async fn replacement(&self, item: &Item) -> Option<Remplacement> {
        let rel = &item.release;
        let known = item.reconnu.as_ref();
        let mut titles: Vec<&str> = vec![rel.title.as_str()];
        if let Some(r) = known {
            titles.extend([r.titre.as_str(), r.titre_original.as_str()]);
        }
        let tmdb_year = known.and_then(|r| r.annee);
        let is_series = known.map_or(rel.is_series_like(), |r| r.media == Media::Tv);
        if !is_series {
            let dest_root = self.cfg.destinations.get(&Category::Film)?;
            let existing: Vec<(String, Option<u16>, PathBuf)> = self
                .movies
                .find_all(&titles, tmdb_year.or(rel.year))
                .into_iter()
                .chain(self.movies.find_all(&titles, rel.year))
                .map(|(t, y, _, p)| (p.clone(), (t.clone(), *y)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .map(|(p, (t, y))| (t, y, p))
                .collect();
            let mut roots = self.cfg.film_libraries.clone();
            roots.push(dest_root.clone());
            let years: Vec<Option<u16>> = vec![rel.year, tmdb_year];
            return tokio::task::block_in_place(|| {
                replace::movie(&replace::Movie { source: &item.source, item_name: &item.nom, existing, roots: &roots, dest_root, category: Category::Film, titles: &titles, years: &years })
            });
        }
        let lib = self.find_series_years(&titles, tmdb_year, rel.year)?;
        let category = *self.series.iter().find(|(_, l)| l.iter().any(|e| e.path == lib.path))?.0;
        let root = self.cfg.destinations.get(&category)?;
        let certain = self.series_certain(item, lib, &titles, tmdb_year).await;
        tokio::task::block_in_place(|| {
            replace::series(&replace::Series { source: &item.source, item_name: &item.nom, release: rel, show: &lib.path, root, category, certain })
        })
    }

    /// La série du dossier est-elle sûrement celle qui arrive ? (titre identique, bonne année, pas d'homonyme)
    async fn series_certain(&self, item: &Item, lib: &LibEntry, titles: &[&str], tmdb_year: Option<u16>) -> Result<(), String> {
        let rel = &item.release;
        if !titles.iter().any(|t| !t.is_empty() && norm::key(t) == norm::key(&lib.title)) {
            return Err("le titre du dossier n'est pas strictement identique".into());
        }
        if let Some(y) = lib.year {
            if (rel.year.is_some() || tmdb_year.is_some()) && rel.year != Some(y) && tmdb_year != Some(y) {
                return Err("l'année du dossier est différente".into());
            }
            return Ok(());
        }
        if rel.year.is_some() {
            return Ok(());
        }
        // Ni le dossier ni la release ne donnent l'année : on refuse s'il existe des séries du même titre (remakes).
        let cands = if item.candidats.is_empty() {
            self.tmdb.identify(rel).await.map_err(|_| "impossible de vérifier qu'il n'y a pas d'homonyme".to_string())?
        } else {
            item.candidats.clone()
        };
        let key = norm::key(&rel.title);
        let same = cands.iter().filter(|c| c.media == Media::Tv && (norm::key(&c.title) == key || norm::key(&c.original_title) == key)).count();
        if same > 1 {
            return Err("plusieurs séries portent ce titre".into());
        }
        Ok(())
    }

    /// Film : nom et dossier calculés d'après le format choisi.
    fn name_movie(&self, item: &Item, c: &Candidate, fmt: &Formats, dest_root: &Path, props: &[String]) -> Decision {
        let files = tokio::task::block_in_place(|| list_files(&item.source));
        let (map, _ignored) = match naming::map_movie(&files, fmt, &c.title, c.year, &item.release) {
            Ok(x) => x,
            Err(e) => return Decision::ATrier { raison: format!("nommage impossible : {e}"), propositions: props.to_vec() },
        };
        let fichiers: Vec<Placement> = map.iter().map(|(rel, dst_rel)| Placement { src: abs_src(&item.source, rel), dst: dest_root.join(dst_rel) }).collect();
        if fichiers.iter().all(|f| f.dst.exists()) {
            return Decision::Doublon { existant: fichiers[0].dst.clone(), raison: "déjà présent (même nom)".into() };
        }
        if let Some(f) = fichiers.iter().find(|f| f.dst.exists()) {
            return Decision::ATrier { raison: format!("un fichier existe déjà : {}", f.dst.display()), propositions: props.to_vec() };
        }
        let first = map[0].1.components().next().map(|c| c.as_os_str().to_owned()).unwrap_or_default();
        let vers = if map[0].1.components().count() > 1 { dest_root.join(first) } else { fichiers[0].dst.clone() };
        let renommages = map.iter().map(|(rel, dst)| Renommage { ancien: rel.to_string_lossy().to_string(), nouveau: dst.to_string_lossy().to_string() }).collect();
        Decision::Ranger { vers, nouveau_dossier: false, renumerotation: None, renommages, fichiers }
    }

    /// Série : chaque épisode est placé dans son dossier de saison avec son nouveau nom (titres d'épisodes TMDB).
    #[allow(clippy::too_many_arguments)]
    async fn name_series(&self, item: &Item, c: &Candidate, fmt: &Formats, base: PathBuf, nouveau: bool, renum: Option<(u16, u16)>, existing_style: Option<String>, props: &[String]) -> Decision {
        let files: Vec<PathBuf> = tokio::task::block_in_place(|| list_files(&item.source)).into_iter().map(|(p, _)| p).collect();
        // saisons dont on a besoin (après renumérotation) pour récupérer les titres d'épisodes
        let hint = if let [s] = item.release.seasons.as_slice() { Some(*s) } else { None };
        let mut wanted = std::collections::BTreeSet::new();
        for f in &files {
            if let Some((s0, _)) = naming::episode_of(f, hint) {
                wanted.insert(match renum { Some((from, to)) if from == s0 => to, _ => s0 });
            }
        }
        let mut titles: std::collections::HashMap<u16, std::collections::HashMap<u16, String>> = Default::default();
        for s in wanted {
            if let Ok(t) = self.tmdb.season_titles(c.id, s).await {
                titles.insert(s, t);
            }
        }
        let (map, _ignored) = match naming::map_series(&files, &naming::SeriesIn { fmt, name: &c.title, year: c.year, release: &item.release, renum, existing_style, titles: &titles }) {
            Ok(x) => x,
            Err(e) => return Decision::ATrier { raison: format!("nommage impossible : {e}"), propositions: props.to_vec() },
        };
        let fichiers: Vec<Placement> = map.iter().map(|(rel, dst_rel)| Placement { src: abs_src(&item.source, rel), dst: base.join(dst_rel) }).collect();
        if fichiers.iter().all(|f| f.dst.exists()) {
            return Decision::Doublon { existant: base, raison: "tous les épisodes existent déjà (même nom)".into() };
        }
        if let Some(f) = fichiers.iter().find(|f| f.dst.exists()) {
            return Decision::ATrier { raison: format!("un fichier existe déjà : {}", f.dst.display()), propositions: props.to_vec() };
        }
        let renommages = map.iter().map(|(rel, dst)| Renommage { ancien: rel.to_string_lossy().to_string(), nouveau: dst.to_string_lossy().to_string() }).collect();
        Decision::Ranger { vers: base, nouveau_dossier: nouveau, renumerotation: renum, renommages, fichiers }
    }

    /// Série déjà (en partie) dans la bibliothèque et une saison ou une intégrale arrive par-dessus : on compare épisode
    /// par épisode. Ce qui est déjà là n'est pas recopié, seuls les épisodes manquants sont rangés (dans le dossier de
    /// leur saison s'il existe). `None` = cas non géré ici (nommage activé, épisode seul, noms illisibles, bibliothèque
    /// dont les noms ne donnent pas les épisodes) : l'ancien comportement s'applique.
    fn partial_decision(&self, item: &Item, lib: &LibEntry) -> Option<Decision> {
        if self.cfg.naming.formats().is_some() || !item.release.episodes.is_empty() {
            return None;
        }
        // Garde-fou : si la bibliothèque a des vidéos dont l'épisode n'est pas lisible dans le nom, on ne peut pas
        // savoir ce qui manque, et on risquerait un doublon.
        if lib.videos == 0 || lib.episodes.len() < lib.videos {
            return None;
        }
        let files = tokio::task::block_in_place(|| list_files(&item.source));
        let hint = if let [s] = item.release.seasons.as_slice() { Some(*s) } else { None };
        let known = |s: u16, eps: &[u16]| eps.iter().all(|e| lib.episodes.contains(&(s, *e)));
        let mut have = 0usize;
        // (fichier relatif, saison, épisodes, est une vidéo)
        let mut items: Vec<(PathBuf, u16, Vec<u16>, bool)> = Vec::new();
        for (p, _) in &files {
            let name = p.file_name()?.to_string_lossy().to_string();
            let is_vid = p.extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext);
            if !is_vid && !naming::is_sub(&name) {
                continue; // .nfo, images… : laissés où ils sont
            }
            match naming::episode_of(p, hint) {
                Some((s, eps)) => items.push((p.clone(), s, eps, is_vid)),
                None if is_vid => return None, // une vidéo dont on ne sait pas l'épisode : on ne devine pas
                None => {}
            }
        }
        let vids: Vec<_> = items.iter().filter(|i| i.3).collect();
        if vids.is_empty() {
            return None;
        }
        for v in &vids {
            if known(v.1, &v.2) {
                have += 1;
            }
        }
        if have == vids.len() {
            return Some(Decision::Doublon { existant: lib.path.clone(), raison: format!("tous les épisodes existent déjà ({have} fichier(s))") });
        }
        // Aucun recoupement et saison absente de la bibliothèque : c'est une vraie nouvelle saison, rangée en bloc comme avant.
        if have == 0 && !vids.iter().any(|v| lib.seasons.contains(&v.1)) {
            return None;
        }
        let mut dirs: HashMap<u16, Option<PathBuf>> = HashMap::new();
        let mut out: Vec<Placement> = Vec::new();
        for (p, s, eps, _) in &items {
            if known(*s, eps) {
                continue;
            }
            // le vrai dossier de saison d'abord, sinon là où sont déjà ses épisodes, sinon un nouveau dossier au même format
            let existing = dirs.entry(*s).or_insert_with(|| existing_season_folder(&lib.path, *s).or_else(|| season_dir(&lib.path, *s)).or_else(|| season_folder_for(&lib.path, *s))).clone();
            let fname = p.file_name()?.to_os_string();
            let dst = match existing {
                Some(d) => d.join(fname),
                // saison absente : on garde le dossier d'origine (celui de la saison, ou le dossier de la release)
                None if p.components().count() > 1 => lib.path.join(p),
                None => lib.path.join(&item.nom).join(p),
            };
            out.push(Placement { src: abs_src(&item.source, p), dst });
        }
        if out.is_empty() {
            return None;
        }
        Some(Decision::Ranger { vers: lib.path.clone(), nouveau_dossier: false, renumerotation: None, renommages: vec![], fichiers: out })
    }

    /// Épisode reçu dans son propre dossier (« Show.S04E01.MULTi…-GRP/ » avec la vidéo et son .nfo) : ses fichiers vont
    /// directement dans le dossier de la saison (celui qui existe, sinon un nouveau dossier propre « Show.S04.… »),
    /// pas dans un dossier d'épisode posé à côté des saisons. `None` : on garde le comportement d'avant.
    fn episode_dir_decision(&self, item: &Item, show: &Path, seasons: &[u16], renum: bool) -> Option<Decision> {
        if renum || !item.source.is_dir() || item.release.episodes.is_empty() || seasons.len() != 1 || self.cfg.naming.formats().is_some() {
            return None;
        }
        let s = seasons[0];
        let dir = if show.exists() {
            existing_season_folder(show, s)
                .or_else(|| season_dir(show, s).filter(|d| d.parent() == Some(show)))
                .or_else(|| season_folder_for(show, s))
                .or_else(|| episode_season_dir(show, s, &item.nom))
        } else {
            dossier_de_saison_a_creer(show, s, &item.nom)
        }?;
        let files = tokio::task::block_in_place(|| list_files(&item.source));
        if !files.iter().any(|(p, _)| p.extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext)) {
            return None;
        }
        let fichiers: Vec<Placement> = files.iter().filter_map(|(rel, _)| Some(Placement { src: abs_src(&item.source, rel), dst: dir.join(rel.file_name()?) })).collect();
        if fichiers.is_empty() || fichiers.iter().all(|f| f.dst.exists()) {
            return None;
        }
        if let Some(f) = fichiers.iter().find(|f| f.dst.exists()) {
            return Some(Decision::ATrier { raison: format!("un fichier existe déjà : {}", f.dst.display()), propositions: vec![] });
        }
        Some(Decision::Ranger { vers: dir, nouveau_dossier: false, renumerotation: None, renommages: vec![], fichiers })
    }

    async fn decide(&self, item: &mut Item, input: &Input) -> Decision {
        let rel = item.release.clone();
        if rel.title.is_empty() {
            return Decision::ATrier { raison: "titre illisible dans le nom".into(), propositions: vec![] };
        }
        // Un choix déjà fait à la main passe avant tout (par saison, ou pour la série si la fiche a cette saison).
        let (per_season, per_series) = {
            let m = self.choices.lock().unwrap();
            (m.get(&choice_key(&rel)).cloned(), m.get(&series_key(&rel)).cloned())
        };
        let mut choice = per_season;
        if choice.is_none() {
            if let (Some(ch), [season]) = (per_series.as_ref(), rel.seasons.as_slice()) {
                if let Ok(list) = self.tmdb.tv_seasons(ch.id).await {
                    if list.contains(season) {
                        choice = per_series.clone();
                    }
                }
            }
        }
        // Déjà dans la bibliothèque ? Le nom et l'année suffisent, sans même interroger TMDB (et sans ambiguïté d'homonymes).
        if choice.is_none() && per_series.is_none() {
            if rel.is_movie_like() {
                if let Some((_, _, q, p)) = self.movies.find(&[rel.title.as_str()], rel.year) {
                    let raison = if rel.quality_score() > *q + 2 { "déjà présent (la nouvelle version est de meilleure qualité)" } else { "déjà présent" };
                    return Decision::Doublon { existant: p.clone(), raison: raison.into() };
                }
            } else if !rel.seasons.is_empty() && rel.episodes.is_empty() {
                if let Some(lib) = self.find_series(&[rel.title.as_str()], rel.year) {
                    if let Some(d) = self.partial_decision(item, lib) {
                        return d;
                    }
                    if rel.seasons.iter().all(|s| lib.seasons.contains(s)) {
                        return Decision::Doublon { existant: lib.path.clone(), raison: format!("saison(s) {:?} déjà présente(s)", rel.seasons) };
                    }
                }
            }
        }
        let cands: Vec<Candidate> = if let Some(ch) = &choice {
            match self.tmdb.details(ch.media, ch.id).await {
                Ok(mut c) => {
                    c.sim = 1.0;
                    c.score = 1.0;
                    vec![c]
                }
                Err(e) => return Decision::ATrier { raison: format!("TMDB : {e}"), propositions: vec![] },
            }
        } else {
            match self.tmdb.identify(&rel).await {
                Ok(c) => c,
                Err(e) => return Decision::ATrier { raison: format!("TMDB : {e}"), propositions: vec![] },
            }
        };
        item.candidats = cands.clone();
        let props: Vec<String> = cands
            .iter()
            .take(4)
            .map(|c| format!("{} ({}) [{}] id {}", c.title, c.year.map(|y| y.to_string()).unwrap_or("?".into()), if c.media == Media::Tv { "série" } else { "film" }, c.id))
            .collect();
        if cands.is_empty() || !tmdb::is_confident(&cands) {
            // Série dont le dossier existe déjà dans la bibliothèque : lui seul tranche (homonymes, titre introuvable…).
            // Seulement si on garde les noms d'origine : renommer exige la bonne fiche pour les titres d'épisodes.
            if rel.is_series_like() && self.cfg.naming.formats().is_none() {
                if let Some(lib) = self.find_series(&[rel.title.as_str()], rel.year) {
                    if let Some(d) = self.partial_decision(item, lib) {
                        return d;
                    }
                    if !rel.seasons.is_empty() && rel.episodes.is_empty() && rel.seasons.iter().all(|s| lib.seasons.contains(s)) {
                        return Decision::Doublon { existant: lib.path.clone(), raison: format!("saison(s) {:?} déjà présente(s)", rel.seasons) };
                    }
                    // Un épisode seul : déjà là ? sinon dans le dossier de sa saison.
                    if let [season] = rel.seasons.as_slice() {
                        if !rel.episodes.is_empty() && rel.episodes.iter().all(|e| lib.episodes.contains(&(*season, *e))) {
                            return Decision::Doublon { existant: lib.path.clone(), raison: "épisode déjà présent".into() };
                        }
                    }
                    if let Some(d) = self.episode_dir_decision(item, &lib.path, &rel.seasons, false) {
                        return d;
                    }
                    if item.source.is_file() {
                        let vers = series_target(&lib.path, &rel.seasons, false, &item.nom);
                        return Decision::Ranger { vers, nouveau_dossier: false, renumerotation: None, renommages: vec![], fichiers: vec![] };
                    }
                    return Decision::Ranger { vers: lib.path.join(&item.nom), nouveau_dossier: false, renumerotation: None, renommages: vec![], fichiers: vec![] };
                }
            }
            if cands.is_empty() {
                return Decision::ATrier { raison: "aucune fiche TMDB trouvée".into(), propositions: vec![] };
            }
            return Decision::ATrier { raison: "plusieurs fiches possibles ou titre trop différent".into(), propositions: props };
        }
        let c = &cands[0];
        let names = [c.title.as_str(), c.original_title.as_str(), rel.title.as_str()];
        let mut cat = category_from_mode(&input.mode).unwrap_or_else(|| c.category());
        if let Some(r) = self.rule_category(&names) {
            cat = r;
        }
        if let Some(fc) = choice.as_ref().and_then(|c| c.category) {
            cat = fc;
        }
        item.reconnu = Some(Reconnu { tmdb_id: c.id, media: c.media, titre: c.title.clone(), titre_original: c.original_title.clone(), annee: c.year, categorie: cat, affiche: c.poster.clone() });
        let dest_root = self.cfg.destinations.get(&cat);
        let no_dest = || Decision::ATrier { raison: format!("pas de dossier de destination pour « {} »", cat.label()), propositions: props.clone() };

        if c.media == Media::Movie {
            if let Some((_, _, q, p)) = self.find_movie(&names, c.year, rel.year) {
                let raison = if rel.quality_score() > *q + 2 { "déjà présent (la nouvelle version est de meilleure qualité)" } else { "déjà présent" };
                return Decision::Doublon { existant: p.clone(), raison: raison.into() };
            }
            let Some(dest_root) = dest_root else { return no_dest() };
            if let Some(fmt) = self.cfg.naming.formats() {
                return self.name_movie(item, c, &fmt, dest_root, &props);
            }
            return Decision::Ranger { vers: dest_root.join(&item.nom), nouveau_dossier: false, renumerotation: None, renommages: vec![], fichiers: vec![] };
        }

        // Série. Une fiche TMDB qui n'a qu'une saison (téléfilms numérotés, « Nordholm 2 ») alors que la release
        // annonce S02, S03… : on garde la fiche et on renumérote en S01.
        let mut renum: Option<(u16, u16)> = None;
        if let [n] = rel.seasons.as_slice() {
            if *n > 1 {
                match self.tmdb.tv_seasons(c.id).await {
                    Ok(list) if !list.contains(n) => {
                        if list == [1] {
                            renum = Some((*n, 1));
                        } else {
                            return Decision::ATrier { raison: format!("la fiche TMDB n'a pas de saison {n} (saisons : {list:?})"), propositions: props };
                        }
                    }
                    Ok(_) => {}
                    Err(e) => return Decision::ATrier { raison: format!("TMDB : {e}"), propositions: props },
                }
            }
        }
        let seasons: Vec<u16> = match renum {
            Some((_, to)) => vec![to],
            None => rel.seasons.clone(),
        };
        let (final_name, renommages) = match renum {
            Some((from, to)) => (renumber_season(&item.nom, from, to), renames_for(&item.source, from, to)),
            None => (item.nom.clone(), vec![]),
        };
        match self.find_series_years(&names, c.year, rel.year) {
            Some(lib) => {
                if renum.is_none() {
                    if let Some(d) = self.partial_decision(item, lib) {
                        return d;
                    }
                }
                if !seasons.is_empty() && rel.episodes.is_empty() && seasons.iter().all(|s| lib.seasons.contains(s)) {
                    return Decision::Doublon { existant: lib.path.clone(), raison: format!("saison(s) {seasons:?} déjà présente(s)") };
                }
                if !rel.episodes.is_empty() && seasons.len() == 1 && rel.episodes.iter().all(|e| lib.episodes.contains(&(seasons[0], *e))) {
                    return Decision::Doublon { existant: lib.path.clone(), raison: "épisode déjà présent".into() };
                }
                if seasons.is_empty() && rel.complete && !lib.seasons.is_empty() {
                    // intégrale : déjà présente si la bibliothèque a toutes les saisons de la fiche TMDB
                    let have: Vec<u16> = lib.seasons.iter().copied().collect();
                    return match self.tmdb.tv_seasons(c.id).await {
                        Ok(all) if !all.is_empty() && all.iter().all(|s| lib.seasons.contains(s)) => Decision::Doublon { existant: lib.path.clone(), raison: format!("intégrale déjà présente (saisons {have:?})") },
                        Ok(all) => {
                            let missing: Vec<u16> = all.into_iter().filter(|s| !lib.seasons.contains(s)).collect();
                            Decision::ATrier { raison: format!("intégrale reçue ; la série existe déjà (saisons {have:?}, il manque {missing:?})"), propositions: vec![lib.path.display().to_string()] }
                        }
                        Err(_) => Decision::ATrier { raison: format!("intégrale reçue, mais la série existe déjà (saisons {have:?})"), propositions: vec![lib.path.display().to_string()] },
                    };
                }
                // La série n'a qu'un dossier de saison posé à la racine : on crée son dossier de série « Titre (Année) »
                // à côté, et la nouvelle saison y va (le regroupement y déplacera aussi l'ancienne, après validation).
                if lib.bare {
                    if let Some(root) = lib.path.parent() {
                        let show = self.show_folder(c, root);
                        let nouveau = !show.exists();
                        if let Some(fmt) = self.cfg.naming.formats() {
                            return self.name_series(item, c, &fmt, show, nouveau, renum, None, &props).await;
                        }
                        if let Some(d) = self.episode_dir_decision(item, &show, &seasons, renum.is_some()) {
                            return d;
                        }
                        return Decision::Ranger { vers: episode_in_season_folder(&show, &item.source, &seasons, &final_name, renum.is_none()).unwrap_or_else(|| show.join(&final_name)), nouveau_dossier: nouveau, renumerotation: renum, renommages, fichiers: vec![] };
                    }
                }
                if let Some(fmt) = self.cfg.naming.formats() {
                    return self.name_series(item, c, &fmt, lib.path.clone(), false, renum, Some(naming::detect_season_style(&lib.path)).flatten(), &props).await;
                }
                if let Some(d) = self.episode_dir_decision(item, &lib.path, &seasons, renum.is_some()) {
                    return d;
                }
                let vers = series_target(&lib.path, &seasons, rel.episodes.is_empty() && item.source.is_dir(), &final_name);
                Decision::Ranger { vers, nouveau_dossier: false, renumerotation: renum, renommages, fichiers: vec![] }
            }
            None => {
                let Some(dest_root) = dest_root else { return no_dest() };
                let dir = match c.year {
                    Some(y) => format!("{} ({y})", safe_name(&c.title)),
                    None => safe_name(&c.title),
                };
                if let Some(fmt) = self.cfg.naming.formats() {
                    let ctx = naming::Ctx { n: c.title.clone(), y: c.year, ..Default::default() };
                    let folder = naming::render(&fmt.series_folder, &ctx).map(|v| v.join(" ")).unwrap_or(dir.clone());
                    return self.name_series(item, c, &fmt, dest_root.join(folder), true, renum, None, &props).await;
                }
                let show = dest_root.join(dir);
                if let Some(d) = self.episode_dir_decision(item, &show, &seasons, renum.is_some()) {
                    return d;
                }
                let vers = episode_in_season_folder(&show, &item.source, &seasons, &final_name, renum.is_none()).unwrap_or_else(|| show.join(&final_name));
                Decision::Ranger { vers, nouveau_dossier: true, renumerotation: renum, renommages, fichiers: vec![] }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms_windows() {
        assert_eq!(safe_name("Titre..."), "Titre");
        assert_eq!(safe_name("Qui ?  "), "Qui");
        assert_eq!(safe_name("CON"), "_CON");
        assert_eq!(safe_name("Mission: Impossible"), "Mission Impossible");
    }

    #[cfg(unix)]
    #[test]
    fn date_dans_le_futur_ne_bloque_pas_a_jamais() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("a.mkv");
        std::fs::write(&f, "x").unwrap();
        // ctime = maintenant (fichier tout juste créé) : le futur lointain de mtime est ignoré, on attend donc « normalement »
        let fut = SystemTime::now() + Duration::from_secs(6 * 3600);
        std::fs::OpenOptions::new().write(true).open(&f).unwrap().set_modified(fut).unwrap();
        match check_settled(&f, 30) {
            Settle::Attente { minutes } => assert!(minutes <= 30, "attente bornée par le délai : {minutes}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(check_settled(&f, 0), Settle::Pret), "avec 0 minute de calme, un fichier à date future est prêt");
    }

    #[test]
    fn dossier_sans_video_n_est_jamais_pret() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("The.Altruists.S01.MULTi.1080p");
        std::fs::create_dir(&d).unwrap();
        // dossier vide (Resilio a créé le dossier avant son contenu)
        assert!(matches!(check_settled(&d, 0), Settle::Vide));
        // sous-dossier vide, fichier texte seul, vidéo de 0 octet : toujours « pas arrivé »
        std::fs::create_dir(d.join("S01")).unwrap();
        std::fs::write(d.join("a.nfo"), "info").unwrap();
        std::fs::write(d.join("S01E01.mkv"), "").unwrap();
        assert!(matches!(check_settled(&d, 0), Settle::Vide));
        // dès qu'une vraie vidéo est là, le dossier est prêt
        std::fs::write(d.join("S01E01.mkv"), "x").unwrap();
        assert!(matches!(check_settled(&d, 0), Settle::Pret));
    }

    #[test]
    fn choix_retenu_distingue_les_saisons() {
        let a = parser::parse("Meurtres.à.Nordholm.S01.FRENCH.1080p-X");
        let b = parser::parse("Meurtres.à.Nordholm.S02.FRENCH.1080p-X");
        let film = parser::parse("Verity.2026.MULTi.1080p-X.mkv");
        assert_ne!(choice_key(&a), choice_key(&b));
        assert_eq!(choice_key(&a), choice_key(&parser::parse("Meurtres.à.Nordholm.S01.MULTi.720p-Y")));
        assert!(choice_key(&film).ends_with("|any"));
    }

    #[test]
    fn renumerotation_des_noms() {
        assert_eq!(
            renumber_season("Meurtres.à.Nordholm.S02E01.Une.famille.disparue.FRENCH-55H.mkv", 2, 1),
            "Meurtres.à.Nordholm.S01E01.Une.famille.disparue.FRENCH-55H.mkv"
        );
        assert_eq!(renumber_season("Meurtres.à.Nordholm.S02.FRENCH.1080p-55H", 2, 1), "Meurtres.à.Nordholm.S01.FRENCH.1080p-55H");
        // dossier/fichier : les deux numéros changent
        assert_eq!(renumber_season("Show.S02/Show.S02E02.mkv", 2, 1), "Show.S01/Show.S01E02.mkv");
        // pas de faux positif
        assert_eq!(renumber_season("Show.S20E01.mkv", 2, 1), "Show.S20E01.mkv");
        assert_eq!(renumber_season("Les.S2.Aventures.S03E01.mkv", 3, 1), "Les.S2.Aventures.S01E01.mkv");
    }

    fn touch(p: &Path, c: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }

    /// Bibliothèque : « Show (2020)/Season 1 » avec les épisodes 1 à 3. Retourne (planner, arrivée, entrée).
    fn labo(t: &Path, arrivee: &str, episodes: &[u16]) -> (Planner, PathBuf, Input) {
        let lib = t.join("series");
        for e in 1..=3 {
            touch(&lib.join(format!("Show (2020)/Season 1/Show.S01E0{e}.1080p.mkv")), "ancien");
        }
        let arr = t.join("arrivee");
        for e in episodes {
            touch(&arr.join(arrivee).join(format!("Show.S01E{e:02}.MULTi.1080p.WEB-GRP.mkv")), &format!("nouveau{e}"));
        }
        touch(&arr.join(arrivee).join("Show.nfo"), "nfo");
        let mut cfg = crate::web::default_config();
        cfg.destinations.insert(Category::Serie, lib);
        cfg.data_dir = t.join("data");
        let tmdb = Arc::new(Tmdb::new("x".into(), "fr-FR".into(), &cfg.data_dir).unwrap());
        let planner = Planner::new(Arc::new(cfg), tmdb);
        let input = Input { path: arr.clone(), mode: "auto".into(), action: "move".into(), settle_minutes: 0, masquer_ranges: true };
        (planner, arr, input)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn saison_complete_sur_serie_partielle_ne_range_que_les_manquants() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo(t.path(), "Show.S01.MULTi.1080p.WEB-GRP", &[1, 2, 3, 4, 5]);
        let it = pl.plan_one(&input, &arr.join("Show.S01.MULTi.1080p.WEB-GRP")).await;
        let Decision::Ranger { fichiers, .. } = &it.decision else { panic!("{:?}", it.decision) };
        let mut noms: Vec<String> = fichiers.iter().map(|f| f.dst.strip_prefix(t.path().join("series")).unwrap().to_string_lossy().replace('\\', "/")).collect();
        noms.sort();
        assert_eq!(
            noms,
            vec!["Show (2020)/Season 1/Show.S01E04.MULTi.1080p.WEB-GRP.mkv".to_string(), "Show (2020)/Season 1/Show.S01E05.MULTi.1080p.WEB-GRP.mkv".to_string()],
            "seuls les épisodes 4 et 5, dans le dossier de saison existant"
        );
        // et le rangement réel ne touche pas aux épisodes déjà là
        let plan: Vec<(PathBuf, PathBuf)> = fichiers.iter().map(|f| (f.src.clone(), f.dst.clone())).collect();
        let r = crate::exec::execute(&crate::exec::Request { nom: "x", titre: "Show", categorie: Some(Category::Serie), source: &arr.join("Show.S01.MULTi.1080p.WEB-GRP"), vers: &t.path().join("series/Show (2020)"), renommages: &[], action: crate::exec::Action::Move, method: crate::exec::Method::Copy, settle_minutes: 0, plan: &plan });
        assert!(r.is_ok(), "{r:?}");
        let lib = t.path().join("series/Show (2020)/Season 1");
        assert_eq!(std::fs::read_to_string(lib.join("Show.S01E01.1080p.mkv")).unwrap(), "ancien");
        assert_eq!(std::fs::read_to_string(lib.join("Show.S01E04.MULTi.1080p.WEB-GRP.mkv")).unwrap(), "nouveau4");
        assert!(arr.join("Show.S01.MULTi.1080p.WEB-GRP/Show.S01E01.MULTi.1080p.WEB-GRP.mkv").exists(), "les doublons restent dans l'arrivée (jamais supprimés)");
        assert!(!arr.join("Show.S01.MULTi.1080p.WEB-GRP/Show.S01E04.MULTi.1080p.WEB-GRP.mkv").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn saison_deja_complete_reste_un_doublon() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo(t.path(), "Show.S01.MULTi.1080p.WEB-GRP", &[1, 2, 3]);
        let it = pl.plan_one(&input, &arr.join("Show.S01.MULTi.1080p.WEB-GRP")).await;
        assert!(matches!(&it.decision, Decision::Doublon { raison, .. } if raison.contains("tous les épisodes")), "{:?}", it.decision);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn episodes_suivants_sans_recoupement_sont_ranges() {
        // la bibliothèque a 1-3, la saison reçue n'a que 4-6 : avant, « saison déjà présente » les bloquait
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo(t.path(), "Show.S01.MULTi.1080p.WEB-GRP", &[4, 5, 6]);
        let it = pl.plan_one(&input, &arr.join("Show.S01.MULTi.1080p.WEB-GRP")).await;
        let Decision::Ranger { fichiers, .. } = &it.decision else { panic!("{:?}", it.decision) };
        assert_eq!(fichiers.len(), 3);
        assert!(fichiers.iter().all(|f| f.dst.parent().unwrap().ends_with("Show (2020)/Season 1")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn integrale_sur_serie_partielle_complete_les_trous() {
        // la bibliothèque a S01E01-03 ; l'intégrale apporte S01E01-03 (déjà là), S01E04 (manque) et toute la saison 2
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo(t.path(), "Show.COMPLETE.MULTi.1080p-GRP", &[]);
        let root = arr.join("Show.COMPLETE.MULTi.1080p-GRP");
        for e in 1..=4 {
            touch(&root.join(format!("Show.S01.1080p/Show.S01E{e:02}.mkv")), "x");
        }
        for e in 1..=2 {
            touch(&root.join(format!("Show.S02.1080p/Show.S02E{e:02}.mkv")), "y");
        }
        // (l'identification TMDB d'une intégrale n'est pas joignable en test : on appelle la comparaison directement)
        let nom = "Show.COMPLETE.MULTi.1080p-GRP".to_string();
        let it = Item { source: root.clone(), entree: input.path.clone(), release: parser::parse(&nom), nom, reconnu: None, candidats: vec![], decision: Decision::Ignorer { raison: String::new() }, remplacement: None, termine: false };
        let lib = pl.find_series(&["Show"], None).expect("série de la bibliothèque");
        let d = pl.partial_decision(&it, lib).expect("comparaison épisode par épisode");
        let Decision::Ranger { fichiers, .. } = &d else { panic!("{d:?}") };
        let mut noms: Vec<String> = fichiers.iter().map(|f| f.dst.strip_prefix(t.path().join("series")).unwrap().to_string_lossy().replace('\\', "/")).collect();
        noms.sort();
        assert_eq!(noms, vec!["Show (2020)/Season 1/Show.S01E04.mkv", "Show (2020)/Season 2/Show.S02E01.mkv", "Show (2020)/Season 2/Show.S02E02.mkv"]);
    }

    #[test]
    fn changer_la_destination_d_une_saison_change_celle_des_autres_saisons_de_la_serie() {
        let t = tempfile::tempdir().unwrap();
        let mut cfg = crate::web::default_config();
        cfg.data_dir = t.path().join("data");
        let tmdb = Arc::new(Tmdb::new("x".into(), "fr-FR".into(), &cfg.data_dir).unwrap());
        let pl = Planner::new(Arc::new(cfg), tmdb);
        let rel = |n: &str| parser::parse(n);
        let (s6, s13, s14) = (rel("Family.Guy.S06.MULTi.1080p.WEB.H264-FW"), rel("Family.Guy.S13.MULTi.1080p.WEB.H264-FW"), rel("Family.Guy.S14.MULTi.1080p.WEB.H264-FW"));
        let autre = rel("Autre.Show.S01.MULTi.1080p-FW");
        pl.set_choice(&s6, Choice { media: Media::Tv, id: 1434, category: Some(Category::DessinAnime) });
        pl.set_choice(&autre, Choice { media: Media::Tv, id: 99, category: Some(Category::DessinAnime) });
        pl.set_choice(&s13, Choice { media: Media::Tv, id: 1434, category: Some(Category::Serie) });
        let m = pl.choices.lock().unwrap();
        assert_eq!(m[&choice_key(&s6)].category, Some(Category::Serie), "la saison 6, choisie avant, suit");
        assert_eq!(m[&series_key(&s14)].category, Some(Category::Serie), "les saisons à venir aussi");
        assert_eq!(m[&choice_key(&autre)].category, Some(Category::DessinAnime), "une autre série ne bouge pas");
    }

    fn labo_series(root: &Path) -> Planner {
        let mut cfg = crate::web::default_config();
        cfg.data_dir = root.join("data");
        cfg.destinations.insert(Category::Serie, root.join("series"));
        let tmdb = Arc::new(Tmdb::new("x".into(), "fr-FR".into(), &cfg.data_dir).unwrap());
        Planner::new(Arc::new(cfg), tmdb)
    }

    #[test]
    fn dossier_de_serie_au_nom_tmdb_a_cote_d_un_dossier_de_saison() {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("series");
        touch(&s.join("Your.Friends.and.Neighbors.S01.MULTi.1080p.WEB.H265-FW/Your.Friends.and.Neighbors.S01E01.mkv"), "x");
        let pl = labo_series(t.path());
        let noms = ["Vrais voisins, faux amis", "Your Friends and Neighbors"];
        // seul le dossier de saison existe : c'est lui qui répond, et il est marqué « à la racine »
        let e = pl.find_series(&noms, Some(2025)).unwrap();
        assert!(e.bare);
        let c = Candidate { id: 1, media: Media::Tv, title: "Vrais voisins, faux amis".into(), original_title: "Your Friends & Neighbors".into(), year: Some(2025), genres: vec![], countries: vec![], poster: None, overview: String::new(), popularity: 0.0, sim: 1.0, score: 1.0 };
        assert_eq!(pl.show_folder(&c, &s), s.join("Vrais voisins, faux amis (2025)"));
        // une fois le dossier de la série créé, c'est lui qui est choisi (pas le dossier de saison)
        touch(&s.join("Vrais voisins, faux amis (2025)/Your.Friends.and.Neighbors.S02.MULTi.VFF.1080p.WEB.H265-TyHD/Your.Friends.and.Neighbors.S02E01.mkv"), "x");
        let pl = labo_series(t.path());
        let e = pl.find_series(&noms, Some(2025)).unwrap();
        assert!(!e.bare, "le dossier de la série passe avant le dossier de saison : {}", e.name);
    }

    #[test]
    fn serie_rangee_par_saisons_le_nouvel_episode_va_dans_son_dossier() {
        let t = tempfile::tempdir().unwrap();
        let show = t.path().join("frenchie shore");
        touch(&show.join("S01/Show.S01E01.mkv"), "x");
        touch(&show.join("S02/Show.S02E01.FW/Show.S02E01.FW.mkv"), "x");
        // des épisodes déjà posés en vrac ne changent rien
        touch(&show.join("Show.S03E01.mkv"), "x");
        assert_eq!(series_target(&show, &[3], false, "Show.S03E03.mkv"), show.join("S03/Show.S03E03.mkv"));
        // le dossier de saison existant, pas le dossier de release d'un autre épisode
        assert_eq!(series_target(&show, &[2], false, "Show.S02E02.mkv"), show.join("S02/Show.S02E02.mkv"));
        // saison complète : le dossier reçu devient « S03 » ; si « S03 » existe déjà, il va dedans
        assert_eq!(series_target(&show, &[3], true, "Show.S03.GRP"), show.join("S03"));
        std::fs::create_dir(show.join("S03")).unwrap();
        assert_eq!(series_target(&show, &[3], true, "Show.S03.GRP"), show.join("S03/Show.S03.GRP"));
        // autre style de nom
        let autre = t.path().join("autre");
        touch(&autre.join("Saison 1/Autre.S01E01.mkv"), "x");
        assert_eq!(series_target(&autre, &[2], false, "Autre.S02E01.mkv"), autre.join("Saison 2/Autre.S02E01.mkv"));
        // série en vrac : on ne change rien ; plusieurs saisons : non plus
        let vrac = t.path().join("vrac");
        touch(&vrac.join("Vrac.S01E01.mkv"), "x");
        assert_eq!(series_target(&vrac, &[1], false, "Vrac.S01E02.mkv"), vrac.join("Vrac.S01E02.mkv"));
        assert_eq!(series_target(&show, &[1, 2], true, "Show.S01-S02"), show.join("Show.S01-S02"));
    }

    #[test]
    fn episodes_au_compte_gouttes_vont_dans_un_dossier_de_saison_au_nom_de_release() {
        let t = tempfile::tempdir().unwrap();
        let show = t.path().join("south park");
        touch(&show.join("South.Park.S28.MULTi.1080p.WEB.H265-TyHD/South.Park.S28E01.MULTi.1080p.WEB.H265-TyHD.mkv"), "x");
        touch(&show.join("South.Park.S27.MULTi.1080p.WEB.H265-TyHD/South.Park.S27E01.MULTi.1080p.WEB.H265-TyHD.mkv"), "x");
        let e1 = "South.Park.S29E01.MULTi.1080p.WEB.H265-GL0P.mkv";
        let e2 = "South.Park.S29E02.MULTi.1080p.WEB.H265-GL0P.mkv";
        let dossier = show.join("South.Park.S29.MULTi.1080p.WEB.H265-GL0P");
        // saison absente : dossier créé au même format que les autres, le même pour tous les épisodes
        assert_eq!(series_target(&show, &[29], false, e1), dossier.join(e1));
        assert_eq!(series_target(&show, &[29], false, e2), dossier.join(e2));
        // dès que le dossier a reçu un épisode, les suivants vont avec lui
        touch(&dossier.join(e1), "x");
        assert_eq!(series_target(&show, &[29], false, "South.Park.S29E03.MULTi.1080p.WEB.H265-GL0P.mkv"), dossier.join("South.Park.S29E03.MULTi.1080p.WEB.H265-GL0P.mkv"));
        // une saison déjà présente garde son dossier (même si l'épisode a un autre groupe)
        assert_eq!(series_target(&show, &[28], false, "South.Park.S28E02.MULTi.1080p.WEB.H265-AUTRE.mkv"), show.join("South.Park.S28.MULTi.1080p.WEB.H265-TyHD/South.Park.S28E02.MULTi.1080p.WEB.H265-AUTRE.mkv"));
        // série en vrac : on ne change rien
        let vrac = t.path().join("vrac");
        touch(&vrac.join("Vrac.S01E01.mkv"), "x");
        assert_eq!(series_target(&vrac, &[1], false, "Vrac.S01E02.mkv"), vrac.join("Vrac.S01E02.mkv"));
        // nom du dossier déduit
        assert_eq!(season_folder_name(e1).as_deref(), Some("South.Park.S29.MULTi.1080p.WEB.H265-GL0P"));
        assert_eq!(season_folder_name("Show.S01E01E02.FRENCH.mkv").as_deref(), Some("Show.S01.FRENCH"));
        assert_eq!(season_folder_name("Film.2020.1080p.mkv"), None);
        assert_eq!(season_folder_name("Show.S01E01.nfo"), None);
    }

    #[test]
    fn episode_seul_dans_une_serie_a_creer_va_dans_un_dossier_de_saison() {
        let t = tempfile::tempdir().unwrap();
        let show = t.path().join("series/Maxton Hall (2024)");
        let f = t.path().join("arrivee/Show.S03E01.MULTi.VF2.1080p.WEB.H265-GL0P.mkv");
        touch(&f, "x");
        let n = "Show.S03E01.MULTi.VF2.1080p.WEB.H265-GL0P.mkv";
        assert_eq!(episode_in_season_folder(&show, &f, &[3], n, true), Some(show.join("Show.S03.MULTi.VF2.1080p.WEB.H265-GL0P").join(n)));
        // un dossier reçu, plusieurs saisons ou une renumérotation : pas touché
        assert_eq!(episode_in_season_folder(&show, t.path(), &[3], "Show.S03.GRP", true), None);
        assert_eq!(episode_in_season_folder(&show, &f, &[1, 2], n, true), None);
        assert_eq!(episode_in_season_folder(&show, &f, &[3], n, false), None);
    }

    #[test]
    fn rangement_dans_un_dossier_de_saison_encore_absent() {
        let t = tempfile::tempdir().unwrap();
        let show = t.path().join("series/Show");
        touch(&show.join("S01/Show.S01E01.mkv"), "ancien");
        let src = t.path().join("arrivee/Show.S03E03.mkv");
        touch(&src, "nouveau");
        let vers = series_target(&show, &[3], false, "Show.S03E03.mkv");
        let r = crate::exec::execute(&crate::exec::Request { nom: "x", titre: "Show", categorie: Some(Category::Serie), source: &src, vers: &vers, renommages: &[], action: crate::exec::Action::Move, method: crate::exec::Method::Copy, settle_minutes: 0, plan: &[] });
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(std::fs::read_to_string(show.join("S03/Show.S03E03.mkv")).unwrap(), "nouveau");
        assert!(!src.exists());
    }

    // ---------- remplacement par une meilleure qualité ----------

    /// Films : deux bibliothèques (« anciens » et « recents »), une arrivée. Retourne (planner, arrivée, entrée).
    fn labo_films(t: &Path, anciens: &[&str], arrivee: &[&str]) -> (Planner, PathBuf, Input) {
        for f in anciens {
            touch(&t.join("anciens").join(f), "vieux");
        }
        std::fs::create_dir_all(t.join("recents")).unwrap();
        let arr = t.join("arrivee");
        for f in arrivee {
            touch(&arr.join(f), "tout nouveau");
        }
        let mut cfg = crate::web::default_config();
        cfg.destinations.insert(Category::Film, t.join("recents"));
        cfg.film_libraries = vec![t.join("anciens")];
        cfg.data_dir = t.join("data");
        let tmdb = Arc::new(Tmdb::new("x".into(), "fr-FR".into(), &cfg.data_dir).unwrap());
        let planner = Planner::new(Arc::new(cfg), tmdb);
        let input = Input { path: arr.clone(), mode: "auto".into(), action: "move".into(), settle_minutes: 0, masquer_ranges: true };
        (planner, arr, input)
    }

    /// Tous les fichiers (chemin relatif → contenu).
    fn photo(root: &Path) -> BTreeMap<String, String> {
        WalkDir::new(root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file() && !e.path().starts_with(root.join("data")))
            .map(|e| (e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read_to_string(e.path()).unwrap()))
            .collect()
    }

    fn remplacer(item: &Item, only_auto: bool) -> Result<crate::exec::Entry, crate::exec::ExecError> {
        let rep = item.remplacement.as_ref().expect("remplacement proposé");
        let pairs: Vec<_> = rep.paires.iter().filter(|p| !only_auto || p.auto).collect();
        let placements: Vec<_> = pairs.iter().flat_map(|p| p.placements.clone()).collect();
        let retraits: Vec<_> = pairs.iter().flat_map(|p| p.retraits.clone()).collect();
        crate::exec::execute_replace(&crate::exec::ReplaceRequest { nom: &item.nom, titre: "x", categorie: Some(rep.categorie), source: &item.source, ancre: &rep.ancre, vers: &rep.vers, placements: &placements, retraits: &retraits, action: crate::exec::Action::Move, method: crate::exec::Method::Copy, settle_minutes: 0 })
    }

    const NEUF: &str = "Film.2020.MULTi.1080p.WEB-GRP";

    #[tokio::test(flavor = "multi_thread")]
    async fn film_remplace_puis_annule() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo_films(t.path(), &["Film.2020.FRENCH.720p.WEB-OLD.mkv", "Film.2020.FRENCH.720p.WEB-OLD.srt", "Autre.2019.mkv"], &[&format!("{NEUF}/{NEUF}.mkv")]);
        let avant = photo(t.path());
        let it = pl.plan_one(&input, &arr.join(NEUF)).await;
        assert!(matches!(it.decision, Decision::Doublon { .. }), "{:?}", it.decision);
        let rep = it.remplacement.as_ref().unwrap();
        assert!(rep.paires[0].auto, "{}", rep.paires[0].motif);
        let e = remplacer(&it, true).unwrap();
        let apres = photo(t.path());
        assert_eq!(apres.get(&format!("recents/{NEUF}/{NEUF}.mkv")).map(String::as_str), Some("tout nouveau"));
        assert!(!apres.contains_key("anciens/Film.2020.FRENCH.720p.WEB-OLD.mkv"));
        assert!(apres.contains_key("anciens/Autre.2019.mkv"), "les autres films ne bougent pas");
        assert_eq!(e.remplaces.len(), 2, "la vidéo et son sous-titre sont à la corbeille");
        assert!(e.remplaces.iter().all(|x| x.corbeille.exists() && x.corbeille.starts_with(t.path().join("anciens/.kesal-corbeille"))));
        // la bibliothèque relue ne voit pas la corbeille
        assert_eq!(MovieIndex::scan(&[t.path().join("anciens")]).entries.len(), 1);
        crate::exec::undo(&e).unwrap();
        assert_eq!(photo(t.path()), avant, "l'annulation remet tout exactement comme avant");
        assert!(!t.path().join("anciens/.kesal-corbeille").exists() || std::fs::read_dir(t.path().join("anciens/.kesal-corbeille")).unwrap().next().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dossier_remplace_par_un_dossier_du_meme_nom() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo_films(t.path(), &[], &[&format!("{NEUF}/{NEUF}.mkv")]);
        touch(&t.path().join(format!("recents/{NEUF}/Film.2020.FRENCH.720p.WEB.mkv")), "vieux");
        let pl = Planner::new(pl.cfg.clone(), pl.tmdb.clone());
        let avant = photo(t.path());
        let it = pl.plan_one(&input, &arr.join(NEUF)).await;
        let e = remplacer(&it, false).unwrap();
        assert_eq!(photo(t.path()).get(&format!("recents/{NEUF}/{NEUF}.mkv")).map(String::as_str), Some("tout nouveau"));
        crate::exec::undo(&e).unwrap();
        assert_eq!(photo(t.path()), avant);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn moins_bonne_qualite_jamais_seule_et_saga_jamais_touchee() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo_films(t.path(), &["Film.2020.MULTi.2160p.BluRay.mkv"], &[&format!("{NEUF}/{NEUF}.mkv")]);
        let it = pl.plan_one(&input, &arr.join(NEUF)).await;
        let p = &it.remplacement.as_ref().unwrap().paires[0];
        assert!(!p.auto, "proposé à la main seulement : {}", p.motif);

        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo_films(t.path(), &["Film (2020)/Film.2020.720p.mkv", "Film (2020)/Film.2.2022.720p.mkv"], &[&format!("{NEUF}/{NEUF}.mkv")]);
        let it = pl.plan_one(&input, &arr.join(NEUF)).await;
        assert!(it.remplacement.is_none(), "un dossier avec plusieurs films n'est jamais retiré");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn panne_en_cours_de_remplacement_tout_revient() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo_films(t.path(), &["Film.2020.FRENCH.720p.WEB-OLD.mkv"], &[&format!("{NEUF}/{NEUF}.mkv")]);
        let it = pl.plan_one(&input, &arr.join(NEUF)).await;
        // un fichier occupe la place du dossier de destination : la mise en place échoue APRÈS la mise à la corbeille
        touch(&t.path().join(format!("recents/{NEUF}")), "gêneur");
        let avant = photo(t.path());
        assert!(remplacer(&it, false).is_err());
        assert_eq!(photo(t.path()), avant);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn corbeille_videe_annulation_refusee() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo_films(t.path(), &["Film.2020.FRENCH.720p.WEB-OLD.mkv"], &[&format!("{NEUF}/{NEUF}.mkv")]);
        let it = pl.plan_one(&input, &arr.join(NEUF)).await;
        let e = remplacer(&it, true).unwrap();
        let roots = [t.path().join("anciens")];
        assert_eq!(crate::exec::purge_trash(&roots, 7 * 86400), 0, "pas avant 7 jours");
        assert_eq!(crate::exec::purge_trash(&roots, 0), 1);
        let avant = photo(t.path());
        assert!(crate::exec::undo(&e).is_err());
        assert_eq!(photo(t.path()), avant, "la nouvelle version reste en place");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn episodes_remplaces_un_par_un() {
        let t = tempfile::tempdir().unwrap();
        let (pl, arr, input) = labo(t.path(), "Show.S01.MULTi.2160p.WEB-GRP", &[]);
        for e in 1..=2 {
            touch(&arr.join(format!("Show.S01.MULTi.2160p.WEB-GRP/Show.S01E0{e}.MULTi.2160p.WEB-GRP.mkv")), "nouvelle version");
        }
        let avant = photo(t.path());
        let it = pl.plan_one(&input, &arr.join("Show.S01.MULTi.2160p.WEB-GRP")).await;
        assert!(matches!(it.decision, Decision::Doublon { .. }), "{:?}", it.decision);
        let rep = it.remplacement.as_ref().unwrap();
        assert_eq!(rep.paires.iter().map(|p| (p.libelle.as_str(), p.auto)).collect::<Vec<_>>(), vec![("S01E01", true), ("S01E02", true)], "{:?}", rep.paires);
        let e = remplacer(&it, true).unwrap();
        let apres = photo(t.path());
        assert_eq!(apres.get("series/Show (2020)/Season 1/Show.S01E01.MULTi.2160p.WEB-GRP.mkv").map(String::as_str), Some("nouvelle version"));
        assert!(!apres.contains_key("series/Show (2020)/Season 1/Show.S01E01.1080p.mkv"));
        assert_eq!(apres.get("series/Show (2020)/Season 1/Show.S01E03.1080p.mkv").map(String::as_str), Some("ancien"), "l'épisode absent de l'arrivée reste");
        // la bibliothèque relue ne compte pas la corbeille
        assert_eq!(crate::library::scan_series(&t.path().join("series")).unwrap().len(), 1);
        crate::exec::undo(&e).unwrap();
        assert_eq!(photo(t.path()), avant);
    }

    #[test]
    fn dossier_de_saison_sans_titre_d_episode() {
        assert_eq!(season_folder_stem("Tulsa.King.S04E01.MULTi.1080p.WEBRip.AAC5.1.AV1-R3MiX").as_deref(), Some("Tulsa.King.S04.MULTi.1080p.WEBRip.AAC5.1.AV1-R3MiX"));
        assert_eq!(season_folder_stem("Tulsa.King.S04E06.Le.Racket.Club.MULTi.1080p.AMZN.WEB.AV1-BYOR").as_deref(), Some("Tulsa.King.S04.MULTi.1080p.AMZN.WEB.AV1-BYOR"));
        assert_eq!(season_folder_stem("Tulsa.King.S04E09.REPACK.Nerfs.en.acier.MULTi.1080p.AMZN.WEB.AV1-BYOR").as_deref(), Some("Tulsa.King.S04.MULTi.1080p.AMZN.WEB.AV1-BYOR"));
        assert_eq!(season_folder_stem("South.Park.S29E01.MULTi.1080p.WEB.H265-GL0P").as_deref(), Some("South.Park.S29.MULTi.1080p.WEB.H265-GL0P"));
        assert_eq!(season_folder_name("Tulsa.King.S04E06.Le.Racket.Club.MULTi.1080p.AMZN.WEB.AV1-BYOR.mkv").as_deref(), Some("Tulsa.King.S04.MULTi.1080p.AMZN.WEB.AV1-BYOR"));
        assert_eq!(season_folder_stem("Pas.un.episode.MULTi.1080p"), None);
    }

    #[test]
    fn episodes_de_groupes_differents_dans_le_meme_dossier_de_saison() {
        let t = tempfile::tempdir().unwrap();
        let show = t.path().join("tulsa king");
        std::fs::create_dir_all(show.join("Tulsa.King.S03.MULTi.1080p.WEB.H265-TyHD")).unwrap();
        std::fs::write(show.join("Tulsa.King.S03.MULTi.1080p.WEB.H265-TyHD/Tulsa.King.S03E01.MULTi.1080p.WEB.H265-TyHD.mkv"), b"x").unwrap();
        let a = series_target(&show, &[4], false, "Tulsa.King.S04E01.MULTi.1080p.WEBRip.AAC5.1.AV1-R3MiX.mkv");
        let b = series_target(&show, &[4], false, "Tulsa.King.S04E06.Le.Racket.Club.MULTi.1080p.AMZN.WEB.AV1-BYOR.mkv");
        assert_eq!(a.parent(), b.parent());
        assert_eq!(a.parent().unwrap(), show.join("Tulsa.King.S04.MULTi.1080p.WEBRip.AAC5.1.AV1-R3MiX"));
    }
}
