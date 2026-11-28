//! Remplacement d'un doublon par une version de meilleure qualité : comparaison des deux versions et liste exacte de
//! ce qui serait mis en place et retiré. Rien n'est écrit ici (voir `exec::execute_replace`).
//!
//! La qualité n'est lue que dans les NOMS : en mode automatique, au moindre doute on ne remplace pas
//! (le bouton manuel reste disponible).

use crate::config::Category;
use crate::library;
use crate::naming;
use crate::norm;
use crate::parser::{self, Release};
use crate::plan::{list_files, Placement};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Une version d'un film ou d'un épisode, telle qu'on la montre à l'utilisateur.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Version {
    pub chemin: PathBuf,
    pub nom: String,
    pub taille: u64,
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub hdr: bool,
    pub langs: Vec<String>,
    /// Image filmée au cinéma, son capté en salle, 3D…
    #[serde(skip)]
    pub douteux: bool,
    /// Version longue, « director's cut »…
    #[serde(skip)]
    pub edition: bool,
    /// Doublage québécois seul (VFQ sans VFF / VF2).
    #[serde(skip)]
    pub quebec: bool,
}

/// Ce qui sera retiré de la bibliothèque (mis à la corbeille).
#[derive(Debug, Clone, Serialize)]
pub struct Retrait {
    pub chemin: PathBuf,
    /// Dossier de bibliothèque qui le contient : la corbeille est créée à sa racine (même disque).
    pub racine: PathBuf,
    /// Taille au moment de l'analyse : si elle a changé, on ne remplace pas.
    pub taille: u64,
}

/// Un remplacement : un film, ou un épisode.
#[derive(Debug, Clone, Serialize)]
pub struct Paire {
    pub libelle: String,
    pub ancien: Version,
    pub nouveau: Version,
    /// Remplacé sans demander en mode Auto.
    pub auto: bool,
    pub motif: String,
    pub placements: Vec<Placement>,
    pub retraits: Vec<Retrait>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Remplacement {
    pub categorie: Category,
    /// Dossier d'ancrage de la nouvelle version (dossier de la série, ou dossier des films).
    pub ancre: PathBuf,
    /// Dossier affiché et inscrit dans l'historique.
    pub vers: PathBuf,
    pub paires: Vec<Paire>,
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Lit la qualité d'une vidéo : le nom du fichier d'abord, puis les noms des dossiers qui le contiennent
/// (du plus proche au plus lointain) pour ce que le fichier ne dit pas.
pub fn version_of(path: &Path, taille: u64, parents: &[String]) -> Version {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut v = Version { chemin: path.to_path_buf(), nom: name.clone(), taille, ..Default::default() };
    const DOUTEUX: &[&str] = &["cam", "hdcam", "camrip", "ts", "hdts", "telesync", "tc", "telecine", "scr", "screener", "dvdscr", "ld", "md", "3d", "hsbs", "sbs"];
    const EDITION: &[&str] = &["extended", "uncut", "unrated", "directors", "director", "longue", "integral"];
    let stem = name.rsplit_once('.').filter(|(_, e)| parser::is_video_ext(e)).map(|(s, _)| s.to_string()).unwrap_or(name);
    for n in std::iter::once(&stem).chain(parents.iter()) {
        let r = parser::parse(n);
        if v.resolution.is_none() {
            v.resolution = r.resolution.clone();
        }
        if v.source.is_none() {
            v.source = r.source.clone();
        }
        if v.codec.is_none() {
            v.codec = r.codec.clone();
        }
        if v.langs.is_empty() {
            v.langs = r.langs.clone();
        }
        v.hdr |= r.hdr;
        let w = words(n);
        let has = |x: &str| w.iter().any(|w| w == x);
        v.quebec |= has("vfq") && !["vff", "vf2", "truefrench"].iter().any(|x| has(x));
        // les mots du titre ne comptent pas (un film peut s'appeler « Cam »)
        let title: BTreeSet<String> = words(&r.title).into_iter().collect();
        for w in words(n) {
            if title.contains(&w) {
                continue;
            }
            v.douteux |= DOUTEUX.contains(&w.as_str());
            v.edition |= EDITION.contains(&w.as_str());
        }
    }
    v
}

fn res_rank(v: &Version) -> Option<u32> {
    v.resolution.as_deref().and_then(|r| r.trim_end_matches(['p', 'i']).parse().ok())
}

fn source_rank(v: &Version) -> Option<u8> {
    v.source.as_deref().and_then(|s| match s {
        "Remux" => Some(5),
        "BluRay" => Some(4),
        "WEB" | "WEB-DL" => Some(3),
        "WEBRip" => Some(2),
        "HDTV" => Some(1),
        "DVD" => Some(0),
        _ => None,
    })
}

/// La nouvelle version est-elle SÛREMENT meilleure ? `Ok` = on peut remplacer sans demander (avec la raison),
/// `Err` = on ne le fait pas seul (avec la raison).
pub fn verdict(old: &Version, new: &Version) -> Result<String, String> {
    let has = |v: &Version, l: &str| v.langs.iter().any(|x| x == l);
    let fr = |v: &Version| has(v, "FR") || has(v, "MULTI");
    if new.douteux {
        return Err("la nouvelle version semble filmée en salle (CAM, TS, LD, MD…) ou en 3D".into());
    }
    if new.quebec && !old.quebec {
        return Err("la nouvelle n'a que le doublage québécois (VFQ)".into());
    }
    if old.edition && !new.edition {
        return Err("l'ancienne est une version longue ou spéciale".into());
    }
    let (Some(ro), Some(rn)) = (res_rank(old), res_rank(new)) else {
        return Err("résolution inconnue d'après les noms".into());
    };
    if rn < ro {
        return Err("résolution plus basse".into());
    }
    // Les langues d'abord : on ne perd jamais le français ni une piste.
    if old.langs.is_empty() && !has(new, "MULTI") {
        return Err("langues de l'ancienne inconnues et la nouvelle n'est pas MULTi".into());
    }
    if has(old, "MULTI") && !has(new, "MULTI") {
        return Err("l'ancienne est MULTi, pas la nouvelle".into());
    }
    if fr(old) && !fr(new) {
        return Err("on perdrait le français".into());
    }
    if !fr(old) && !has(new, "MULTI") && old.langs.iter().any(|l| !has(new, l) && !(l == "VOSTFR" && fr(new))) {
        return Err("les langues ne sont pas les mêmes".into());
    }
    if new.taille < old.taille / 2 {
        return Err("fichier plus de deux fois plus petit".into());
    }
    let (so, sn) = (source_rank(old), source_rank(new));
    if rn > ro {
        match (so, sn) {
            (Some(a), Some(b)) if b + 1 < a => return Err("source nettement moins bonne".into()),
            (Some(a), None) if a >= 4 => return Err("source de la nouvelle inconnue (l'ancienne est un BluRay)".into()),
            _ => {}
        }
        return Ok(format!("{ro}p → {rn}p"));
    }
    match (so, sn) {
        (Some(a), Some(b)) if b > a => Ok(format!("{} → {}", old.source.as_deref().unwrap_or("?"), new.source.as_deref().unwrap_or("?"))),
        (a, b) if a == b && has(new, "MULTI") && !has(old, "MULTI") => Ok("ajoute le MULTi".into()),
        _ => Err("pas de meilleure qualité".into()),
    }
}

/// Fichiers vidéo « principaux » (les échantillons et bandes-annonces sont écartés).
fn main_videos(files: &[(PathBuf, u64)]) -> Vec<(PathBuf, u64)> {
    let vids: Vec<_> = files
        .iter()
        .filter(|(p, n)| *n > 0 && p.extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext))
        .filter(|(p, _)| {
            let w = words(&p.to_string_lossy());
            !w.iter().any(|w| w == "sample" || w == "trailer" || w == "trailers")
        })
        .cloned()
        .collect();
    let max = vids.iter().map(|(_, n)| *n).max().unwrap_or(0);
    vids.into_iter().filter(|(_, n)| *n >= max / 5).collect()
}

fn abs(source: &Path, rel: &Path) -> PathBuf {
    if source.is_file() { source.to_path_buf() } else { source.join(rel) }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

pub fn size_of(p: &Path) -> u64 {
    WalkDir::new(p).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// Fichiers voisins qui accompagnent une vidéo (sous-titres, .nfo) : même nom, autre extension.
fn sidecars(video: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem().map(|s| s.to_string_lossy().to_string())) else { return vec![] };
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let prefix = format!("{stem}.");
    rd.filter_map(|e| e.ok())
        .filter(|e| e.file_type().map_or(false, |t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p != video)
        .filter(|p| {
            let n = file_name(p);
            n.starts_with(&prefix) && (naming::is_sub(&n) || n.to_lowercase().ends_with(".nfo"))
        })
        .collect()
}

pub struct Movie<'a> {
    pub source: &'a Path,
    pub item_name: &'a str,
    /// Exemplaires déjà présents (le premier niveau de la bibliothèque), avec le titre et l'année lus dans leur nom.
    pub existing: Vec<(String, Option<u16>, PathBuf)>,
    pub roots: &'a [PathBuf],
    pub dest_root: &'a Path,
    pub category: Category,
    pub titles: &'a [&'a str],
    pub years: &'a [Option<u16>],
}

/// Remplacement d'un film. `None` si on ne sait pas le faire proprement (plusieurs films dans le même dossier…).
pub fn movie(m: &Movie) -> Option<Remplacement> {
    let files = list_files(m.source);
    let news = main_videos(&files);
    let [(new_rel, new_size)] = news.as_slice() else { return None };
    let new = version_of(&abs(m.source, new_rel), *new_size, &[m.item_name.to_string()]);

    // tous les exemplaires, le meilleur d'abord
    let mut olds: Vec<(String, Option<u16>, PathBuf, Version, Vec<(PathBuf, u64)>)> = Vec::new();
    for (title, year, path) in &m.existing {
        let list = list_files(path);
        let vids = main_videos(&list);
        // un dossier qui contient plusieurs films (saga) : on n'y touche jamais
        let [(rel, size)] = vids.as_slice() else { return None };
        let parents = if path.is_dir() { vec![file_name(path)] } else { vec![] };
        olds.push((title.clone(), *year, path.clone(), version_of(&abs(path, rel), *size, &parents), list));
    }
    olds.sort_by_key(|o| std::cmp::Reverse((res_rank(&o.3), source_rank(&o.3))));
    let several = olds.len() > 1;
    let (title, year, path, old, _) = olds.into_iter().next()?;
    if old.nom == new.nom && old.taille == new.taille {
        return None; // le même fichier
    }
    let root = m.roots.iter().find(|r| path.starts_with(r) && path != **r)?.clone();

    let mut retraits = vec![Retrait { chemin: path.clone(), racine: root.clone(), taille: size_of(&path) }];
    if path.is_file() {
        for s in sidecars(&path) {
            retraits.push(Retrait { taille: size_of(&s), chemin: s, racine: root.clone() });
        }
    }
    let vers = m.dest_root.join(m.item_name);
    let placements: Vec<Placement> = files
        .iter()
        .map(|(rel, _)| Placement { src: abs(m.source, rel), dst: if m.source.is_file() { vers.clone() } else { vers.join(rel) } })
        .collect();
    // la place doit être libre, ou occupée par ce qu'on retire
    if vers.exists() && !retraits.iter().any(|r| r.chemin == vers) {
        return None;
    }

    // En automatique : titre et année strictement identiques, et un seul exemplaire.
    let same_title = m.titles.iter().any(|t| !t.is_empty() && norm::key(t) == norm::key(&title));
    let same_year = year.is_some() && m.years.contains(&year);
    let (auto, motif) = if several {
        (false, "plusieurs exemplaires dans la bibliothèque".to_string())
    } else if !same_title || !same_year {
        (false, "titre ou année pas strictement identiques".to_string())
    } else {
        match verdict(&old, &new) {
            Ok(why) => (true, why),
            Err(why) => (false, why),
        }
    };
    Some(Remplacement {
        categorie: m.category,
        ancre: m.dest_root.to_path_buf(),
        vers,
        paires: vec![Paire { libelle: "Film".into(), ancien: old, nouveau: new, auto, motif, placements, retraits }],
    })
}

pub struct Series<'a> {
    pub source: &'a Path,
    pub item_name: &'a str,
    pub release: &'a Release,
    /// Dossier de la série dans la bibliothèque, et le dossier de destination qui le contient.
    pub show: &'a Path,
    pub root: &'a Path,
    pub category: Category,
    /// `Err(raison)` : la série n'est pas identifiée assez sûrement pour remplacer sans demander.
    pub certain: Result<(), String>,
}

type Ep = (u16, BTreeSet<u16>);

fn episode(rel: &Path, hint: Option<u16>) -> Option<Ep> {
    naming::episode_of(rel, hint).map(|(s, e)| (s, e.into_iter().collect()))
}

fn label(e: &Ep) -> String {
    format!("S{:02}{}", e.0, e.1.iter().map(|n| format!("E{n:02}")).collect::<String>())
}

/// Remplacement épisode par épisode. Les épisodes absents de la bibliothèque ne sont pas concernés ici (ils sont
/// rangés normalement), et ceux que la nouvelle version ne contient pas ne sont pas touchés.
pub fn series(s: &Series) -> Option<Remplacement> {
    let one = |v: &[u16]| if let [x] = v { Some(*x) } else { None };
    let hint = one(&s.release.seasons);
    let show_hint = one(&parser::parse(&file_name(s.show)).seasons);

    // vidéos de la bibliothèque (jamais les dossiers parasites, « Plex Versions » compris)
    let mut lib: Vec<(Ep, PathBuf, u64)> = Vec::new();
    let walk = WalkDir::new(s.show).min_depth(1).max_depth(3).into_iter().filter_entry(|e| !library::is_junk_name(&e.file_name().to_string_lossy()));
    for w in walk.filter_map(|e| e.ok()) {
        if !w.file_type().is_file() || !w.path().extension().and_then(|x| x.to_str()).map_or(false, parser::is_video_ext) {
            continue;
        }
        let size = w.metadata().map(|m| m.len()).unwrap_or(0);
        let rel = w.path().strip_prefix(s.show).unwrap_or(w.path());
        if size == 0 {
            continue;
        }
        if let Some(ep) = episode(rel, show_hint) {
            lib.push((ep, w.path().to_path_buf(), size));
        }
    }

    let files = list_files(s.source);
    let news: Vec<(Ep, PathBuf, u64)> = main_videos(&files).into_iter().filter_map(|(rel, n)| episode(&rel, hint).map(|e| (e, rel, n))).collect();
    let overlap = |a: &Ep, b: &Ep| a.0 == b.0 && a.1.intersection(&b.1).next().is_some();

    let mut paires: Vec<Paire> = Vec::new();
    for (ep, rel, size) in &news {
        // deux fichiers du même épisode dans l'arrivée, ou plusieurs exemplaires en bibliothèque : on ne devine pas
        if news.iter().filter(|n| overlap(&n.0, ep)).count() != 1 {
            continue;
        }
        let matches: Vec<_> = lib.iter().filter(|l| overlap(&l.0, ep)).collect();
        let [old] = matches.as_slice() else { continue };
        if old.0 != *ep {
            continue; // épisodes doubles qui ne se correspondent pas
        }
        let old_path = &old.1;
        let mut parents: Vec<String> = Vec::new();
        let mut cur = old_path.parent();
        while let Some(d) = cur {
            if !d.starts_with(s.show) {
                break;
            }
            parents.push(file_name(d));
            cur = d.parent();
        }
        let ancien = version_of(old_path, old.2, &parents);
        let nouveau = version_of(&abs(s.source, rel), *size, &[s.item_name.to_string()]);
        if ancien.nom == nouveau.nom && ancien.taille == nouveau.taille {
            continue; // le même fichier
        }
        let Some(dir) = old_path.parent() else { continue };
        let mut retraits = vec![Retrait { chemin: old_path.clone(), racine: s.root.to_path_buf(), taille: old.2 }];
        for side in sidecars(old_path) {
            retraits.push(Retrait { taille: size_of(&side), chemin: side, racine: s.root.to_path_buf() });
        }
        let mut placements = vec![Placement { src: abs(s.source, rel), dst: dir.join(file_name(rel)) }];
        for (p, _) in &files {
            if naming::is_sub(&file_name(p)) && episode(p, hint).as_ref() == Some(ep) {
                placements.push(Placement { src: abs(s.source, p), dst: dir.join(file_name(p)) });
            }
        }
        if placements.iter().any(|p| p.dst.exists() && !retraits.iter().any(|r| r.chemin == p.dst)) {
            continue;
        }
        let (auto, motif) = match &s.certain {
            Err(why) => (false, why.clone()),
            Ok(()) => match verdict(&ancien, &nouveau) {
                Ok(why) => (true, why),
                Err(why) => (false, why),
            },
        };
        paires.push(Paire { libelle: label(ep), ancien, nouveau, auto, motif, placements, retraits });
    }
    if paires.is_empty() {
        return None;
    }
    paires.sort_by(|a, b| a.libelle.cmp(&b.libelle));
    Some(Remplacement { categorie: s.category, ancre: s.show.to_path_buf(), vers: s.show.to_path_buf(), paires })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(name: &str, taille: u64) -> Version {
        version_of(Path::new(name), taille, &[])
    }

    #[test]
    fn meilleure_qualite_sure() {
        let old = v("Film.2020.FRENCH.720p.WEB.x264.mkv", 100);
        assert!(verdict(&old, &v("Film.2020.FRENCH.1080p.WEB.x264.mkv", 150)).is_ok());
        assert!(verdict(&old, &v("Film.2020.MULTi.1080p.BluRay.x265.mkv", 150)).is_ok());
        assert!(verdict(&old, &v("Film.2020.FRENCH.720p.BluRay.x264.mkv", 150)).is_ok());
        assert!(verdict(&old, &v("Film.2020.MULTi.720p.WEB.x264.mkv", 100)).is_ok());
    }

    #[test]
    fn jamais_seul_en_cas_de_doute() {
        let old = v("Film.2020.MULTi.1080p.BluRay.x264.mkv", 100);
        for n in [
            "Film.2020.FRENCH.2160p.BluRay.mkv",        // on perd le MULTi
            "Film.2020.VOSTFR.2160p.BluRay.mkv",        // on perd le français
            "Film.2020.MULTi.720p.BluRay.mkv",          // plus petit
            "Film.2020.MULTi.1080p.BluRay.x265.mkv",    // même qualité
            "Film.2020.MULTi.1080p.WEB.mkv",            // source moins bonne
            "Film.2020.MULTi.2160p.HDTV.mkv",           // source nettement moins bonne
            "Film.2020.MULTi.2160p.BluRay.CAM.mkv",     // filmé en salle
            "Film.2020.MULTi.LD.2160p.BluRay.mkv",      // son capté
            "Film.2020.MULTi.BluRay.mkv",               // résolution inconnue
            "Film.2020.MULTi.VFQ.2160p.BluRay.mkv",     // doublage québécois seul
        ] {
            assert!(verdict(&old, &v(n, 100)).is_err(), "{n}");
        }
        assert!(verdict(&old, &v("Film.2020.MULTi.2160p.BluRay.mkv", 40)).is_err(), "fichier bien plus petit");
        assert!(verdict(&v("Film (2020).mkv", 10), &v("Film.2020.MULTi.2160p.BluRay.mkv", 90)).is_err(), "ancien sans qualité connue");
        assert!(verdict(&v("Film.2020.1080p.WEB.mkv", 10), &v("Film.2020.FRENCH.2160p.WEB.mkv", 90)).is_err(), "langues de l'ancien inconnues");
        assert!(verdict(&v("Film.2020.EXTENDED.FRENCH.720p.WEB.mkv", 10), &v("Film.2020.FRENCH.1080p.WEB.mkv", 90)).is_err(), "version longue");
        assert!(verdict(&v("Film.2020.VOSTFR.720p.WEB.mkv", 10), &v("Film.2020.1080p.WEB.mkv", 90)).is_err(), "on perd les sous-titres français");
        assert!(verdict(&v("Film.2020.VOSTFR.720p.WEB.mkv", 10), &v("Film.2020.FRENCH.1080p.WEB.mkv", 90)).is_ok());
    }

    #[test]
    fn mot_du_titre_pas_pris_pour_une_mauvaise_source() {
        assert!(!v("Cam.2018.FRENCH.1080p.WEB.mkv", 1).douteux);
        assert!(v("Film.2018.FRENCH.1080p.HDTS.mkv", 1).douteux);
    }
}
