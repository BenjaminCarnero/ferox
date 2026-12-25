//! Los ficheros con datos del usuario: se comprueban al leerlos, se guardan enteros o nada, y
//! llevan copias con las que reponer uno dañado. Uno que no se entiende nunca se pisa ni se borra.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::log;
use crate::shields::replace;

const DAY: Duration = Duration::from_secs(24 * 3600);

#[derive(Default)]
struct Trouble {
    /// No se pudieron leer ni apartar: no se guarda encima hasta reiniciar.
    untouchable: HashSet<PathBuf>,
    /// Ya se avisó de que no se guardan; la sesión lo intenta cada pocos segundos.
    told: HashSet<PathBuf>,
    notices: Vec<String>,
}

thread_local! {
    static TROUBLE: RefCell<Trouble> = RefCell::default();
}

fn tell(text: String) {
    log::error(&text);
    TROUBLE.with_borrow_mut(|t| t.notices.push(text));
}

/// Lo que hay que contarle al usuario desde la última vez.
pub fn notices() -> Vec<String> {
    TROUBLE.with_borrow_mut(|t| std::mem::take(&mut t.notices))
}

fn is_untouchable(path: &Path) -> bool {
    TROUBLE.with_borrow(|t| t.untouchable.contains(path))
}

fn protect(path: &Path, error: &std::io::Error) {
    if TROUBLE.with_borrow_mut(|t| t.untouchable.insert(path.to_path_buf())) {
        tell(format!(
            "No se pudo leer «{}» ({error}).\n\nPara no perder lo que contiene, FEROX no guardará cambios en él hasta que lo reinicies.",
            path.display()
        ));
    }
}

/// `None` si no existe. Si existe pero no se deja leer, tampoco se podrá pisar con `write`.
pub fn read(path: &Path) -> Option<Vec<u8>> {
    // Un antivirus o una copia de seguridad lo sueltan enseguida.
    for _ in 0..4 {
        match fs::read(path) {
            Ok(data) => return Some(data),
            Err(error) if error.kind() == ErrorKind::NotFound => return None,
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    fs::read(path).map_err(|error| protect(path, &error)).ok()
}

pub fn write(path: &Path, data: &[u8]) -> bool {
    if is_untouchable(path) {
        return false;
    }
    let done = replace(path, data);
    if let Err(error) = &done
        && TROUBLE.with_borrow_mut(|t| t.told.insert(path.to_path_buf()))
    {
        tell(format!("No se pudo guardar «{}» ({error}).\n\nSe volverá a intentar con el próximo cambio.", path.display()));
    }
    done.is_ok()
}

/// Un fichero JSON con dos copias al lado: `.copia`, igual al último guardado, y `.diaria`, de
/// hasta un día antes, por si lo último guardado fuera lo que está mal.
pub struct Json {
    pub name: &'static str,
    pub valid: fn(&Value) -> bool,
}

impl Json {
    fn parse(&self, data: &[u8]) -> Option<Value> {
        serde_json::from_slice(data).ok().filter(self.valid)
    }

    pub fn save(&self, dir: &Path, data: &Value) {
        let (path, data) = (dir.join(self.name), data.to_string());
        if write(&path, data.as_bytes()) {
            let _ = replace(&path.with_extension("copia"), data.as_bytes());
        }
    }

    /// `None` si es la primera vez, o si está dañado y no hay copia que valga.
    pub fn load(&self, dir: &Path) -> Option<Value> {
        let path = dir.join(self.name);
        let (copy, daily) = (path.with_extension("copia"), path.with_extension("diaria"));
        let data = read(&path);
        if let Some((data, value)) = data.as_ref().and_then(|d| Some((d, self.parse(d)?))) {
            if fs::read(&copy).ok().as_ref() != Some(data) {
                let _ = replace(&copy, data);
            }
            let age = fs::metadata(&daily).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if age.is_none_or(|age| age > DAY) {
                let _ = replace(&daily, data);
            }
            return Some(value);
        }
        let good = [copy, daily].iter().find_map(|p| self.parse(&fs::read(p).ok()?));
        let aside = data.is_some().then(|| self.set_aside(&path));
        if is_untouchable(&path) {
            return good; // ya está avisado
        }
        let found = match &aside {
            Some(name) => format!("«{}» estaba dañado; se conserva como «{name}» en {}.", self.name, dir.display()),
            None if good.is_some() => format!("Faltaba «{}».", self.name),
            None => return None,
        };
        match &good {
            Some(good) => {
                self.save(dir, good);
                tell(format!("{found}\n\nFEROX ha recuperado la última copia válida."));
            },
            None => tell(format!("{found}\n\nNo había ninguna copia válida, así que se empieza de cero.")),
        }
        good
    }

    fn set_aside(&self, path: &Path) -> String {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        let name = format!("{}-danado-{time}.json", self.name.trim_end_matches(".json"));
        let to = path.with_file_name(&name);
        if let Err(error) = fs::rename(path, &to).or_else(|_| fs::copy(path, &to).map(drop)) {
            protect(path, &error);
        }
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FILE: Json = Json { name: "lista.json", valid: Value::is_array };

    /// Carpeta propia de cada prueba, que se borra al terminar.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ferox-disco-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn put(&self, name: &str, data: &[u8]) {
            fs::write(self.0.join(name), data).unwrap();
        }

        fn damaged(&self) -> Vec<Vec<u8>> {
            let all = fs::read_dir(&self.0).unwrap().flatten();
            all.filter(|e| e.file_name().to_string_lossy().contains("-danado-")).map(|e| fs::read(e.path()).unwrap()).collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_damaged_file_comes_back_and_is_never_lost() {
        let dir = Folder::new("vuelve");
        assert_eq!((FILE.load(&dir.0), notices().len()), (None, 0), "la primera vez no hay nada que avisar");
        FILE.save(&dir.0, &json!(["a"]));
        FILE.save(&dir.0, &json!(["a", "b"]));
        // Cortado, vacío, lleno de ceros (corte de luz), no es texto, y JSON de otra cosa.
        let broken: [&[u8]; 5] = [br#"["a","#, b"", &[0; 40], &[0xff, 0xfe, 0x80], b"{}"];
        for (i, data) in broken.into_iter().enumerate() {
            dir.put("lista.json", data);
            assert_eq!(FILE.load(&dir.0), Some(json!(["a", "b"])), "caso {i}");
            assert_eq!(notices().len(), 1);
            assert!(dir.damaged().contains(&data.to_vec()), "el dañado se conserva");
            assert_eq!((FILE.load(&dir.0), notices().len()), (Some(json!(["a", "b"])), 0), "y queda arreglado");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(dir.damaged().len(), 5);
    }

    #[test]
    fn falls_back_to_the_daily_copy_and_then_to_nothing() {
        let dir = Folder::new("diaria");
        dir.put("lista.json", b"[1]"); // de una versión sin copias
        FILE.load(&dir.0);
        FILE.save(&dir.0, &json!([1, 2]));
        dir.put("lista.json", b"[1,");
        dir.put("lista.copia", b"[1,");
        assert_eq!(FILE.load(&dir.0), Some(json!([1])));
        for name in ["lista.json", "lista.copia", "lista.diaria"] {
            dir.put(name, b"[1,");
        }
        assert_eq!(FILE.load(&dir.0), None);
        assert!(notices()[1].contains("ninguna copia"));
        assert_eq!(dir.damaged().len(), 2);
    }

    #[test]
    fn an_unreadable_file_is_not_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = Folder::new("abierto");
        FILE.save(&dir.0, &json!(["mio"]));
        // Otro programa lo tiene abierto sin compartirlo.
        let other = fs::OpenOptions::new().read(true).share_mode(0).open(dir.0.join("lista.json")).unwrap();
        assert_eq!(FILE.load(&dir.0), Some(json!(["mio"])), "se ve lo de la copia");
        drop(other);
        FILE.save(&dir.0, &json!([]));
        assert_eq!(fs::read(dir.0.join("lista.json")).unwrap(), br#"["mio"]"#);
        assert_eq!(notices().len(), 1);
    }
}
