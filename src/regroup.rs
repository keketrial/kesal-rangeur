//! Regroupement : un dossier de saison posé à la racine d'une bibliothèque (« Titre.S01.MULTi.1080p-GROUPE ») est
//! déplacé dans le dossier de sa série (« Titre (Année) »), comme les séries déjà bien rangées.
//!
//! Rien n'est supprimé ni renommé : on ne fait que déplacer un dossier entier d'un cran vers le bas (même disque,
//! donc instantané), et le journal permet de tout remettre comme avant.

use crate::config::Category;
use crate::exec::unique_id;
use crate::parser;
use crate::plan::Planner;
use crate::tmdb;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize)]
pub struct Deplacement {
    pub de: PathBuf,
    pub vers: PathBuf,
    pub saisons: Vec<u16>,
    pub videos: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Groupe {
    /// Identifiant stable : le dossier de la série.
    pub id: String,
    pub categorie: Category,
    pub titre: String,
    pub annee: Option<u16>,
    pub tmdb_id: u64,
    pub dossier: PathBuf,
    /// Le dossier de la série existe déjà (on n'y ajoute que les saisons).
    pub existe: bool,
    pub deplacements: Vec<Deplacement>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ecarte {
    pub chemin: PathBuf,
    pub raison: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Rapport {
    pub groupes: Vec<Groupe>,
    pub ecartes: Vec<Ecarte>,
    pub dossiers_lus: usize,
}

/// Prépare le regroupement (lecture seule). `filtre` : ne regarder que les séries dont le nom contient ce texte.
/// `progres` est appelé après chaque dossier traité (fait, total).
pub async fn plan(p: &Planner, filtre: Option<&str>, progres: &(dyn Fn(usize, usize) + Sync)) -> Rapport {
    let want = filtre.map(|f| crate::norm::key(f)).filter(|f| !f.is_empty());
    let mut rap = Rapport::default();
    let mut todo = Vec::new();
    for (cat, list) in &p.series {
        let Some(root) = p.cfg.destinations.get(cat) else { continue };
        rap.dossiers_lus += list.len();
        for e in list.iter().filter(|e| e.bare) {
            if let Some(w) = &want {
                if !crate::norm::key(&e.name).contains(w.as_str()) {
                    continue;
                }
            }
            todo.push((*cat, root.clone(), e.clone()));
        }
    }
    let total = todo.len();
    let mut groupes: Vec<Groupe> = Vec::new();
    for (n, (cat, root, e)) in todo.into_iter().enumerate() {
        progres(n, total);
        if e.videos == 0 {
            rap.ecartes.push(Ecarte { chemin: e.path, raison: "dossier sans vidéo : laissé tel quel".into() });
            continue;
        }
        let rel = parser::parse(&e.name);
        // Une fiche choisie à la main pour cette série passe avant la reconnaissance automatique.
        let cands = match p.series_choice(&rel).filter(|c| c.media == tmdb::Media::Tv) {
            Some(ch) => match p.tmdb.details(ch.media, ch.id).await {
                Ok(mut c) => {
                    c.sim = 1.0;
                    c.score = 1.0;
                    Ok(vec![c])
                }
                Err(er) => Err(er),
            },
            None => p.tmdb.identify(&rel).await,
        };
        let cands = match cands {
            Ok(c) => c,
            Err(er) => {
                rap.ecartes.push(Ecarte { chemin: e.path, raison: format!("TMDB : {er}") });
                continue;
            }
        };
        if cands.is_empty() || !tmdb::is_confident(&cands) {
            rap.ecartes.push(Ecarte { chemin: e.path, raison: "fiche TMDB incertaine : à regrouper à la main".into() });
            continue;
        }
        let c = &cands[0];
        if c.media != tmdb::Media::Tv {
            rap.ecartes.push(Ecarte { chemin: e.path, raison: format!("la fiche « {} » est un film", c.title) });
            continue;
        }
        let show = p.show_folder(c, &root);
        let to = show.join(&e.name);
        if to.exists() {
            rap.ecartes.push(Ecarte { chemin: e.path, raison: format!("« {} » existe déjà dans le dossier de la série", e.name) });
            continue;
        }
        let dep = Deplacement { de: e.path.clone(), vers: to, saisons: e.seasons.iter().copied().collect(), videos: e.videos };
        match groupes.iter_mut().find(|g| g.tmdb_id == c.id && g.categorie == cat) {
            Some(g) => g.deplacements.push(dep),
            None => groupes.push(Groupe {
                id: show.to_string_lossy().to_string(),
                categorie: cat,
                titre: c.title.clone(),
                annee: c.year,
                tmdb_id: c.id,
                existe: show.is_dir(),
                dossier: show,
                deplacements: vec![dep],
            }),
        }
    }
    progres(total, total);
    for g in &mut groupes {
        g.deplacements.sort_by(|a, b| a.de.cmp(&b.de));
    }
    groupes.sort_by(|a, b| crate::norm::key(&a.titre).cmp(&crate::norm::key(&b.titre)));
    rap.groupes = groupes;
    rap.ecartes.sort_by(|a, b| a.chemin.cmp(&b.chemin));
    rap
}

/// Arbre « avant → après » d'un groupe (texte, noms exacts).
pub fn arbre(g: &Groupe) -> String {
    let racine = g.dossier.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let nom = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut s = format!("{racine}/\n└── {}/{}\n", nom(&g.dossier), if g.existe { "" } else { "   (nouveau dossier)" });
    let n = g.deplacements.len();
    for (i, d) in g.deplacements.iter().enumerate() {
        let (br, suite) = if i + 1 == n { ("└──", "   ") } else { ("├──", "│  ") };
        let _ = suite;
        s.push_str(&format!("    {br} {}/   ← déplacé depuis {racine}/\n", nom(&d.vers)));
    }
    s
}

// ---------- Exécution et journal ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paire {
    pub de: PathBuf,
    pub vers: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trace {
    pub id: String,
    pub t: u64,
    pub titre: String,
    pub dossier: PathBuf,
    /// Le dossier de la série a été créé par ce regroupement.
    pub cree: bool,
    pub paires: Vec<Paire>,
    /// « fait » ou « annule »
    pub statut: String,
}

pub struct Journal {
    path: PathBuf,
}

impl Journal {
    pub fn new(data_dir: &Path) -> Journal {
        Journal { path: data_dir.join("regroupements.json") }
    }
    pub fn all(&self) -> Vec<Trace> {
        fs::read_to_string(&self.path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
    fn save(&self, v: &[Trace]) {
        if let Ok(t) = serde_json::to_string_pretty(v) {
            let tmp = self.path.with_extension("tmp");
            if fs::write(&tmp, t).is_ok() {
                let _ = fs::rename(&tmp, &self.path);
            }
        }
    }
    fn add(&self, t: Trace) {
        let mut v = self.all();
        v.push(t);
        self.save(&v);
    }
    fn set(&self, id: &str, statut: &str) {
        let mut v = self.all();
        if let Some(t) = v.iter_mut().find(|t| t.id == id) {
            t.statut = statut.into();
        }
        self.save(&v);
    }
}

fn est_lien(p: &Path) -> bool {
    fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

/// Déplace les dossiers d'un groupe dans le dossier de leur série. Tout est vérifié avant le premier déplacement ;
/// en cas d'échec en cours de route, ce qui a déjà été déplacé est remis en place.
pub fn appliquer(g: &Groupe, journal: &Journal) -> Result<Trace, String> {
    if g.deplacements.is_empty() {
        return Err("rien à déplacer".into());
    }
    let racine = g.dossier.parent().ok_or("dossier de série sans parent")?;
    for d in &g.deplacements {
        if !d.de.is_dir() || est_lien(&d.de) {
            return Err(format!("« {} » n'existe plus ou n'est pas un dossier", d.de.display()));
        }
        if d.de.parent() != Some(racine) {
            return Err(format!("« {} » n'est pas à la racine de la bibliothèque : refusé", d.de.display()));
        }
        if d.vers.exists() {
            return Err(format!("« {} » existe déjà", d.vers.display()));
        }
        if d.vers.parent() != Some(g.dossier.as_path()) {
            return Err("destination hors du dossier de la série : refusé".into());
        }
    }
    if est_lien(&g.dossier) {
        return Err("le dossier de la série est un lien : refusé".into());
    }
    let cree = !g.dossier.exists();
    if cree {
        fs::create_dir(&g.dossier).map_err(|e| format!("création de {} : {e}", g.dossier.display()))?;
    }
    let mut faits: Vec<Paire> = Vec::new();
    for d in &g.deplacements {
        if let Err(e) = fs::rename(&d.de, &d.vers) {
            for p in faits.iter().rev() {
                let _ = fs::rename(&p.vers, &p.de);
            }
            if cree {
                let _ = fs::remove_dir(&g.dossier);
            }
            return Err(format!("déplacement de {} : {e} (tout a été remis comme avant)", d.de.display()));
        }
        faits.push(Paire { de: d.de.clone(), vers: d.vers.clone() });
    }
    let t = Trace {
        id: format!("g-{}", unique_id()),
        t: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        titre: match g.annee {
            Some(a) => format!("{} ({a})", g.titre),
            None => g.titre.clone(),
        },
        dossier: g.dossier.clone(),
        cree,
        paires: faits,
        statut: "fait".into(),
    };
    journal.add(t.clone());
    Ok(t)
}

/// Remet chaque dossier à sa place d'origine ; retire le dossier de la série s'il a été créé et qu'il est vide.
pub fn annuler(id: &str, journal: &Journal) -> Result<(), String> {
    let t = journal.all().into_iter().find(|t| t.id == id).ok_or("regroupement introuvable")?;
    if t.statut != "fait" {
        return Err("ce regroupement n'est pas actif".into());
    }
    for p in &t.paires {
        if !p.vers.is_dir() {
            return Err(format!("« {} » n'est plus là : annulation refusée", p.vers.display()));
        }
        if p.de.exists() {
            return Err(format!("« {} » existe déjà : annulation refusée", p.de.display()));
        }
    }
    for p in &t.paires {
        fs::rename(&p.vers, &p.de).map_err(|e| format!("remise en place de {} : {e}", p.de.display()))?;
    }
    if t.cree {
        let _ = fs::remove_dir(&t.dossier); // seulement s'il est vide
    }
    journal.set(id, "annule");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groupe(root: &Path, noms: &[&str]) -> Groupe {
        let show = root.join("Vrais voisins, faux amis (2025)");
        Groupe {
            id: show.to_string_lossy().to_string(),
            categorie: Category::Serie,
            titre: "Vrais voisins, faux amis".into(),
            annee: Some(2025),
            tmdb_id: 1,
            existe: show.is_dir(),
            deplacements: noms.iter().map(|n| Deplacement { de: root.join(n), vers: show.join(n), saisons: vec![1], videos: 1 }).collect(),
            dossier: show,
        }
    }

    #[test]
    fn regroupe_puis_annule() {
        let t = tempfile::tempdir().unwrap();
        let s1 = "Your.Friends.and.Neighbors.S01.MULTi.1080p.WEB.H265-FW";
        fs::create_dir_all(t.path().join(s1)).unwrap();
        fs::write(t.path().join(s1).join("e01.mkv"), "x").unwrap();
        let j = Journal::new(t.path());
        let g = groupe(t.path(), &[s1]);
        let tr = appliquer(&g, &j).unwrap();
        assert!(tr.cree);
        assert!(t.path().join("Vrais voisins, faux amis (2025)").join(s1).join("e01.mkv").exists());
        assert!(!t.path().join(s1).exists());
        annuler(&tr.id, &j).unwrap();
        assert!(t.path().join(s1).join("e01.mkv").exists());
        assert!(!t.path().join("Vrais voisins, faux amis (2025)").exists(), "dossier créé puis retiré");
        assert_eq!(j.all()[0].statut, "annule");
        // on ne peut pas annuler deux fois
        assert!(annuler(&tr.id, &j).is_err());
    }

    #[test]
    fn dossier_de_serie_existant_conserve_a_l_annulation() {
        let t = tempfile::tempdir().unwrap();
        let show = t.path().join("Vrais voisins, faux amis (2025)");
        fs::create_dir_all(show.join("S02")).unwrap();
        fs::write(show.join("S02/x.mkv"), "x").unwrap();
        let s1 = "Your.Friends.and.Neighbors.S01.MULTi.1080p.WEB.H265-FW";
        fs::create_dir_all(t.path().join(s1)).unwrap();
        let j = Journal::new(t.path());
        let tr = appliquer(&groupe(t.path(), &[s1]), &j).unwrap();
        assert!(!tr.cree);
        annuler(&tr.id, &j).unwrap();
        assert!(show.join("S02/x.mkv").exists(), "le dossier de la série n'est pas touché");
    }

    #[test]
    fn refuse_destination_existante_et_ne_touche_a_rien() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = ("Show.S01.1080p-A", "Show.S02.1080p-A");
        fs::create_dir_all(t.path().join(a)).unwrap();
        fs::create_dir_all(t.path().join(b)).unwrap();
        let show = t.path().join("Vrais voisins, faux amis (2025)");
        fs::create_dir_all(show.join(b)).unwrap(); // déjà là
        let j = Journal::new(t.path());
        let r = appliquer(&groupe(t.path(), &[a, b]), &j);
        assert!(r.is_err());
        assert!(t.path().join(a).is_dir() && t.path().join(b).is_dir(), "rien n'a bougé");
        assert!(j.all().is_empty());
    }

    #[test]
    fn refuse_un_dossier_qui_n_est_pas_a_la_racine() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("autre/Show.S01-A")).unwrap();
        let mut g = groupe(t.path(), &["Show.S01-A"]);
        g.deplacements[0].de = t.path().join("autre/Show.S01-A");
        assert!(appliquer(&g, &Journal::new(t.path())).is_err());
    }

    #[test]
    fn arbre_avec_noms_exacts() {
        let g = groupe(Path::new("/nonexistent-test-root/series"), &["Your.Friends.and.Neighbors.S01.MULTi.1080p.WEB.H265-FW"]);
        let a = arbre(&g);
        assert!(a.contains("Vrais voisins, faux amis (2025)/") && a.contains("(nouveau dossier)"));
        assert!(a.contains("Your.Friends.and.Neighbors.S01.MULTi.1080p.WEB.H265-FW/"));
    }
}
