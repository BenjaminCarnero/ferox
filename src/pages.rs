//! Páginas propias: pestaña nueva, privada, historial, marcadores, memoria, ajustes y extensiones. Se sirven desde memoria.

use std::sync::LazyLock;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use crate::{extensions, settings};
use crate::store::Store;

pub const ORIGIN: &str = "https://ferox.internal/";
pub const HISTORY: &str = "https://ferox.internal/historial";
pub const BOOKMARKS: &str = "https://ferox.internal/marcadores";
pub const MEMORY: &str = "https://ferox.internal/memoria";
pub const SETTINGS: &str = "https://ferox.internal/ajustes";
pub const EXTENSIONS: &str = "https://ferox.internal/extensiones";
pub const PRIVATE: &str = "https://ferox.internal/privada";

/// Ninguna web puede incrustar ni leer estas páginas.
pub const HEADERS: &str = "Content-Type: text/html; charset=utf-8\r\n\
    Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store";

static LOGO: LazyLock<String> =
    LazyLock::new(|| BASE64_STANDARD.encode(include_bytes!("../assets/nueva-pestana.png")));

/// `blocked`: anuncios y rastreadores bloqueados desde siempre.
pub fn render(url: &str, store: &Store, blocked: u64, settings: &Value) -> String {
    let mut data = match url {
        HISTORY => json!({
            "page": "historial",
            "items": store.history.iter().rev().take(1000)
                .map(|v| json!([v.url, v.title, v.time])).collect::<Vec<_>>(),
        }),
        BOOKMARKS => json!({"page": "marcadores", "items": store.bookmarks}),
        MEMORY => json!({"page": "memoria", "items": []}),
        SETTINGS => json!({"page": "ajustes", "items": []}),
        EXTENSIONS => {
            let mine = extensions::installed();
            json!({"page": "extensiones", "items": extensions::available(&mine), "mias": mine})
        },
        PRIVATE => json!({"page": "privada", "items": []}),
        _ => json!({
            "page": "inicio",
            "items": store.bookmarks.iter().take(12).collect::<Vec<_>>(),
            "sites": store.top(8, settings["buscador"].as_str().unwrap_or_default()),
            "blocked": blocked,
        }),
    };
    data["ajustes"] = settings.clone();
    data["version"] = crate::update::VERSION.into();
    if url == SETTINGS || settings["fondo"] == "imagen" {
        data["imagen"] = std::fs::read(settings::image_path())
            .map_or(Value::Null, |i| format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(i)).into());
    }
    // `<` escapado: un título con `</script>` no puede salir del bloque de datos.
    themed(include_str!("../assets/pagina.html"))
        .replace("{LOGO}", &LOGO)
        .replace("{DATA}", &data.to_string().replace('<', "\\u003c"))
}

/// Añade a una página propia los colores y formas elegidos.
fn themed(html: &str) -> String {
    html.replace("{TEMA.CSS}", include_str!("../assets/tema.css"))
        .replace("{TEMA.JS}", include_str!("../assets/tema.js"))
}

pub fn bar(settings: &Value) -> String {
    themed(include_str!("../assets/barra.html"))
        .replace("{AJUSTES}", &settings.to_string().replace('<', "\\u003c"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_cannot_break_out_of_the_data() {
        let store = Store {
            history: Vec::new(),
            bookmarks: vec![("https://a.test/".into(), "</script><script>alert(1)</script>".into())],
            hidden: Default::default(),
        };
        assert!(!render(BOOKMARKS, &store, 0, &settings::clean(&Value::Null)).contains("<script>alert"));
    }
}
