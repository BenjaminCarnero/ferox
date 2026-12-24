//! La personalización: colores, formas y buscador. La elige `ferox.internal/ajustes` y la aplican
//! `tema.js` y `tema.css` en la barra y en las páginas propias.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};
use url::Url;

use crate::shields::{data_dir, replace};

pub const DEFAULT_SEARCH: &str = "https://search.brave.com/search?q=%s";
/// Una imagen ya reducida por la página ocupa mucho menos.
const IMAGE_MAX: usize = 6 << 20;

fn path() -> PathBuf {
    data_dir().join("ajustes.json")
}

pub fn image_path() -> PathBuf {
    data_dir().join("fondo.jpg")
}

fn is_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Un buscador lleva `%s` donde van las palabras.
fn is_search(text: &str) -> bool {
    text.contains("%s")
        && Url::parse(&text.replace("%s", "a")).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

/// Deja solo valores válidos; lo que falte o esté mal queda como de fábrica.
pub fn clean(given: &Value) -> Value {
    let text = |key: &str| given[key].as_str().unwrap_or_default();
    let one = |key: &str, options: &[&str]| {
        options.iter().copied().find(|o| *o == text(key)).unwrap_or(options[0]).to_string()
    };
    let color = |key: &str, default: &str| {
        if is_color(text(key)) { text(key).to_lowercase() } else { default.to_string() }
    };
    let on = |key: &str| given[key].as_bool().unwrap_or(true);
    json!({
        "modo": one("modo", &["sistema", "claro", "oscuro"]),
        "tinte": color("tinte", "#5b6170"),
        "acento": color("acento", "#ff7d47"),
        "fuerza": given["fuerza"].as_u64().unwrap_or(40).min(100),
        "forma": one("forma", &["redonda", "recta", "pastilla"]),
        "tamano": one("tamano", &["normal", "compacta", "amplia"]),
        "letra": one("letra", &["Segoe UI", "Bahnschrift", "Georgia", "Cascadia Mono"]),
        "fondo": one("fondo", &["liso", "degradado", "imagen"]),
        "buscador": if is_search(text("buscador")) { text("buscador") } else { DEFAULT_SEARCH },
        "logo": on("logo"),
        "reloj": given["reloj"].as_bool().unwrap_or(false),
        "sitios": on("sitios"),
        "marcadores": on("marcadores"),
        "contador": on("contador"),
        // Color de fondo ya calculado, para pintar la ventana antes de que haya páginas.
        "lienzo": color("lienzo", ""),
    })
}

pub fn load() -> Value {
    let saved = fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok());
    clean(&saved.unwrap_or(Value::Null))
}

pub fn save(settings: &Value) {
    if let Err(error) = replace(&path(), settings.to_string().as_bytes()) {
        eprintln!("No se guardaron los ajustes: {error}");
    }
}

/// Guarda la imagen de fondo que manda la página de ajustes, o la quita.
pub fn save_image(data: Option<&str>) -> Result<(), String> {
    use base64::Engine as _;
    let Some(data) = data else {
        return match fs::remove_file(image_path()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        };
    };
    let data = data.strip_prefix("data:image/jpeg;base64,").filter(|d| d.len() < IMAGE_MAX);
    let data = data.ok_or("La imagen no es válida o es demasiado grande.")?;
    let bytes = base64::prelude::BASE64_STANDARD.decode(data).map_err(|e| e.to_string())?;
    replace(&image_path(), &bytes)
}

/// `#rrggbb` en sus tres componentes.
pub fn rgb(color: &str) -> Option<[u8; 3]> {
    let value = u32::from_str_radix(color.strip_prefix('#')?, 16).ok().filter(|_| is_color(color))?;
    let [_, r, g, b] = value.to_be_bytes();
    Some([r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_valid_settings_survive() {
        let factory = clean(&Value::Null);
        assert_eq!(clean(&factory), factory);
        let odd = clean(&json!({
            "tinte": "red;}", "acento": "#ABCDEF", "fuerza": 900, "forma": "otra",
            "buscador": "javascript:%s", "reloj": true, "sobra": 1, "logo": false,
        }));
        assert_eq!((&odd["tinte"], &odd["acento"], &odd["fuerza"]), (&factory["tinte"], &json!("#abcdef"), &json!(100)));
        assert_eq!((&odd["forma"], &odd["buscador"]), (&json!("redonda"), &json!(DEFAULT_SEARCH)));
        assert_eq!((&odd["reloj"], &odd["logo"], odd.get("sobra")), (&json!(true), &json!(false), None));
        assert!(is_search("https://duckduckgo.com/?q=%s") && !is_search("https://duckduckgo.com/"));
        assert_eq!((rgb("#1a1c22"), rgb("")), (Some([0x1a, 0x1c, 0x22]), None));
    }
}
