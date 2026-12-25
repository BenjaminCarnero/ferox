//! Registro de errores en `errores.log`, dentro de la carpeta de datos. La versión instalada no
//! tiene consola. No sale del equipo y no guarda qué webs se visitan.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::shields::data_dir;

/// Al pasarse, lo anterior queda en `errores.antes.log` y se empieza otro.
const LIMIT: u64 = 256 * 1024;

static LAST: Mutex<String> = Mutex::new(String::new());

pub fn error(text: &str) {
    eprintln!("{text}");
    if cfg!(test) {
        return; // las pruebas no escriben en los datos del usuario
    }
    let text = clean(text, &std::env::var("USERPROFILE").unwrap_or_default());
    // Hay fallos que se repiten cada pocos segundos. `try_lock`: un pánico puede llegar aquí dentro.
    if let Ok(mut last) = LAST.try_lock() {
        if *last == text {
            return;
        }
        last.clone_from(&text);
    }
    let _ = append(&data_dir(), &text);
}

/// También los cierres inesperados.
pub fn watch_panics() {
    std::panic::set_hook(Box::new(|info| error(&format!("FEROX se cerró por un fallo: {info}"))));
}

/// En una línea, sin direcciones ni el nombre del usuario.
fn clean(text: &str, home: &str) -> String {
    let mut rest = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !home.is_empty() {
        rest = rest.replace(home, "~");
    }
    let mut out = String::new();
    while let Some(at) = rest.find("://") {
        out += &rest[..at + 3];
        out.push('…');
        let end = rest[at + 3..].find([' ', '"', '\'', '«', '»', '<', '>']).map_or(rest.len(), |n| at + 3 + n);
        rest.drain(..end);
    }
    (out + &rest).chars().take(500).collect()
}

fn append(dir: &Path, text: &str) -> std::io::Result<()> {
    let path = dir.join("errores.log");
    fs::create_dir_all(dir)?;
    if fs::metadata(&path).is_ok_and(|m| m.len() > LIMIT) {
        fs::rename(&path, dir.join("errores.antes.log"))?;
    }
    let t = unsafe { GetLocalTime() };
    let line = format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02} {} {text}\n",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, crate::update::VERSION
    );
    fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_names_are_left_out() {
        let text = "No se abrió «https://banco.test/cuenta?id=7»\nni http://otro.test:80/a (error 5) en C:\\Users\\ana\\x.json";
        assert_eq!(clean(text, "C:\\Users\\ana"), "No se abrió «https://…» ni http://… (error 5) en ~\\x.json");
        assert_eq!(clean("ñandú", ""), "ñandú");
        assert_eq!(clean(&"ñ".repeat(900), "").chars().count(), 500);
    }

    #[test]
    fn it_does_not_grow_forever() {
        let dir = std::env::temp_dir().join(format!("ferox-registro-{}", std::process::id()));
        append(&dir, "uno").unwrap();
        append(&dir, "dos").unwrap();
        assert_eq!(fs::read_to_string(dir.join("errores.log")).unwrap().lines().count(), 2);
        fs::write(dir.join("errores.log"), vec![b'x'; LIMIT as usize + 1]).unwrap();
        append(&dir, "tres").unwrap();
        assert!(fs::read_to_string(dir.join("errores.log")).unwrap().ends_with(" tres\n"));
        assert_eq!(fs::metadata(dir.join("errores.antes.log")).unwrap().len(), LIMIT + 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
