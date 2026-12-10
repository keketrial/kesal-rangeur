//! Éléments « mis de côté » : l'utilisateur a dit « ne me les propose plus ».
//! Cas typique : des séries remises dans le dossier d'arrivée uniquement pour être partagées (qBittorrent) alors
//! qu'elles sont déjà dans la bibliothèque. L'original n'est jamais touché ; l'élément n'est simplement plus affiché.
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ignore {
    pub nom: String,
    /// Dossier d'arrivée d'où vient l'élément.
    pub entree: PathBuf,
    pub t: u64,
}

pub struct Ignores {
    path: PathBuf,
    liste: Mutex<Vec<Ignore>>,
}

impl Ignores {
    pub fn load(data_dir: &Path) -> Ignores {
        let path = data_dir.join("ignores.json");
        let liste = match fs::read_to_string(&path) {
            Ok(t) => match serde_json::from_str(&t) {
                Ok(v) => v,
                Err(e) => {
                    // fichier abîmé : gardé de côté, jamais écrasé
                    let bak = path.with_extension(format!("json.corrompu-{}", crate::web::now()));
                    let _ = fs::rename(&path, &bak);
                    eprintln!("[erreur] ignores.json illisible ({e}) : conservé dans {}", bak.display());
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        Ignores { path, liste: Mutex::new(liste) }
    }

    fn save(&self, v: &[Ignore]) {
        if let Some(d) = self.path.parent() {
            let _ = fs::create_dir_all(d);
        }
        if let Ok(t) = serde_json::to_string_pretty(v) {
            let tmp = self.path.with_extension("json.tmp");
            if let Err(e) = fs::write(&tmp, t).and_then(|_| fs::rename(&tmp, &self.path)) {
                eprintln!("[erreur] ignores.json non enregistré : {e}");
            }
        }
    }

    pub fn all(&self) -> Vec<Ignore> {
        self.liste.lock().unwrap().clone()
    }

    pub fn contient(&self, nom: &str, entree: &Path) -> bool {
        self.liste.lock().unwrap().iter().any(|i| i.nom == nom && i.entree == entree)
    }

    /// Ajoute (sans doublon). Renvoie vrai si c'était nouveau.
    pub fn ajouter(&self, nom: &str, entree: &Path, t: u64) -> bool {
        let mut v = self.liste.lock().unwrap();
        if v.iter().any(|i| i.nom == nom && i.entree == entree) {
            return false;
        }
        v.push(Ignore { nom: nom.into(), entree: entree.to_path_buf(), t });
        self.save(&v);
        true
    }

    /// Retire l'élément de la liste (il sera de nouveau proposé à la prochaine analyse). Renvoie vrai s'il y était.
    pub fn retirer(&self, nom: &str, entree: &Path) -> bool {
        let mut v = self.liste.lock().unwrap();
        let avant = v.len();
        v.retain(|i| !(i.nom == nom && i.entree == entree));
        let change = v.len() != avant;
        if change {
            self.save(&v);
        }
        change
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mis_de_cote_se_souvient_et_se_retire() {
        let t = tempfile::tempdir().unwrap();
        let arr = PathBuf::from("/arrivee");
        let ig = Ignores::load(t.path());
        assert!(!ig.contient("Show.S01", &arr));
        assert!(ig.ajouter("Show.S01", &arr, 1));
        assert!(!ig.ajouter("Show.S01", &arr, 2), "pas de doublon dans la liste");
        assert!(ig.contient("Show.S01", &arr));
        assert!(!ig.contient("Show.S01", Path::new("/autre")), "propre à chaque dossier d'arrivée");
        // survit à un redémarrage
        let ig2 = Ignores::load(t.path());
        assert!(ig2.contient("Show.S01", &arr));
        assert!(ig2.retirer("Show.S01", &arr));
        assert!(!ig2.retirer("Show.S01", &arr));
        assert!(!Ignores::load(t.path()).contient("Show.S01", &arr));
    }

    #[test]
    fn fichier_abime_est_garde_de_cote() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("ignores.json"), "pas du json").unwrap();
        let ig = Ignores::load(t.path());
        assert!(ig.all().is_empty());
        assert!(std::fs::read_dir(t.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("corrompu")));
    }
}
