//! Extensiones: se bajan de la Chrome Web Store o se copian de los navegadores ya instalados, y las
//! ejecuta WebView2. Aquí se listan, se ponen, se actualizan y se quitan; la ventanita de cada una la pone `browser.rs`.

use std::collections::{BTreeSet, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use url::Url;
use windows::core::{HSTRING, Interface, Result};

use crate::log;
use crate::shields::{curl, data_dir, quiet, replace, windows_program};
use crate::system::sha256;
use crate::tab::{Msg, Shared, text};

/// Las que conviene no usar, y por qué.
const WARNINGS: [(&str, &str); 1] = [(
    "eppiocemhmnlbhjplcgkofciiegomcon",
    "Investigadores de Koi Security denunciaron en 2025 que esta VPN copiaba las conversaciones con ChatGPT, Claude y otras IA y las vendía. Mejor no usarla.",
)];

/// Piezas internas de Chrome y Edge, que no son extensiones del usuario.
const INTERNAL: [&str; 1] = ["nmmhkkegccagdldgiimedpiccmgmieda"];

const STORE: &str = "https://clients2.google.com/service/update2/crx";
const STORE_NAME: &str = "Chrome Web Store";
const LOOK_EVERY: Duration = Duration::from_secs(24 * 3600);

fn folder() -> PathBuf {
    data_dir().join("extensiones")
}

/// Bajada de la tienda y aún sin poner: espera el permiso del usuario o el próximo arranque.
fn staged(id: &str) -> PathBuf {
    folder().join(format!("{id}.bajada"))
}

/// El identificador acaba siendo el nombre de una carpeta: nada de `..`.
fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn version(text: &str) -> Vec<u32> {
    text.split(['.', '_']).map(|n| n.parse().unwrap_or(0)).collect()
}

/// `__MSG_nombre__` se traduce con los textos de la propia extensión.
fn translate(dir: &Path, manifest: &Value, raw: &str) -> String {
    let Some(key) = raw.strip_prefix("__MSG_").and_then(|k| k.strip_suffix("__")) else { return raw.into() };
    ["es", manifest["default_locale"].as_str().unwrap_or("en"), "en"]
        .iter()
        .filter_map(|language| read_json(&dir.join("_locales").join(language).join("messages.json")))
        .find_map(|texts| {
            let (_, found) = texts.as_object()?.iter().find(|(name, _)| name.eq_ignore_ascii_case(key))?;
            found["message"].as_str().map(str::to_string)
        })
        .unwrap_or_else(|| key.to_string())
}

fn strings(list: &Value) -> impl Iterator<Item = &str> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// Lo que podrá hacer, en palabras corrientes.
fn powers(manifest: &Value) -> Vec<String> {
    let scripts = manifest["content_scripts"].as_array().into_iter().flatten();
    let mut sites: Vec<&str> = scripts
        .flat_map(|script| strings(&script["matches"]))
        .chain(strings(&manifest["host_permissions"]))
        .chain(strings(&manifest["permissions"]).filter(|p| p.contains("://") || *p == "<all_urls>"))
        .map(|site| {
            let host = site.split_once("://").map_or("*", |(_, rest)| rest.split('/').next().unwrap_or("*"));
            host.trim_start_matches("*.").trim_start_matches('.')
        })
        .collect();
    sites.sort_unstable();
    sites.dedup();
    let mut found = Vec::new();
    if sites.contains(&"*") {
        found.push("Leer y cambiar todas las webs que visitas".to_string());
    } else if !sites.is_empty() {
        found.push(format!("Leer y cambiar {}", sites.join(", ")));
    }
    let known = [
        ("cookies", "Usar tus sesiones iniciadas (cookies)"),
        ("tabCapture", "Capturar el sonido y la imagen de las pestañas sin preguntar"),
        ("proxy", "Desviar toda tu conexión"),
        ("nativeMessaging", "Hablar con otros programas del equipo"),
        ("tabs", "Ver qué páginas tienes abiertas"),
    ];
    let asked: HashSet<&str> = strings(&manifest["permissions"]).collect();
    found.extend(known.iter().filter(|(name, _)| asked.contains(name)).map(|(_, words)| words.to_string()));
    found
}

/// Todo lo que pide, tal cual: si una versión nueva pide más, hay que preguntar.
fn asks(dir: &Path) -> BTreeSet<String> {
    let manifest = read_json(&dir.join("manifest.json")).unwrap_or_default();
    let scripts = manifest["content_scripts"].as_array().into_iter().flatten();
    scripts
        .flat_map(|script| strings(&script["matches"]))
        .chain(strings(&manifest["permissions"]))
        .chain(strings(&manifest["host_permissions"]))
        .filter(|p| !DENIED.contains(p))
        .map(str::to_string)
        .collect()
}

fn describe(id: &str, dir: &Path) -> Option<Value> {
    let manifest = read_json(&dir.join("manifest.json"))?;
    let words = |key: &str| translate(dir, &manifest, manifest[key].as_str().unwrap_or_default());
    let icons = manifest["icons"].as_object();
    let icon = icons.and_then(|all| all.get("48").or_else(|| all.values().last())).and_then(Value::as_str);
    let icon = icon.filter(|name| name.ends_with(".png")).and_then(|name| fs::read(dir.join(name.trim_start_matches('/'))).ok());
    // Lo que se abre al pulsarla: su ventanita, o si no su panel lateral o sus opciones.
    let page = [&manifest["action"]["default_popup"], &manifest["side_panel"]["default_path"], &manifest["options_ui"]["page"], &manifest["options_page"]]
        .into_iter()
        .find_map(Value::as_str)
        .map(|page| format!("chrome-extension://{id}/{}", page.trim_start_matches('/')));
    Some(json!({
        "id": id,
        "nombre": words("name"),
        "descripcion": words("description"),
        "version": manifest["version"],
        "icono": icon.map(|bytes| format!("data:image/png;base64,{}", BASE64_STANDARD.encode(bytes))),
        "pagina": page,
        "permisos": powers(&manifest),
        "aviso": WARNINGS.iter().find(|(known, _)| *known == id).map(|(_, why)| why),
        "captura": strings(&manifest["permissions"]).any(|p| p == "tabCapture"),
        "depura": strings(&manifest["permissions"]).any(|p| p == "debugger"),
    }))
}

fn by_name(mut list: Vec<Value>) -> Vec<Value> {
    list.sort_by_key(|e| e["nombre"].as_str().unwrap_or_default().to_lowercase());
    list
}

fn entries(dir: &Path) -> impl Iterator<Item = (String, PathBuf)> + use<> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
}

/// Al arrancar, antes que el motor: pone las versiones nuevas que no piden más permisos. Las que sí
/// los piden esperan en la página de extensiones.
pub fn prepare() -> Vec<Value> {
    for (name, dir) in entries(&folder()) {
        let Some(id) = name.strip_suffix(".bajada").filter(|id| is_id(id)) else { continue };
        let mine = folder().join(id);
        if mine.exists() && !asks(&dir).is_subset(&asks(&mine)) {
            continue;
        }
        if mine.exists() && let Err(error) = install(&dir, &mine) {
            log::error(&format!("No se actualizó la extensión {id}: {error}"));
        }
        let _ = fs::remove_dir_all(&dir); // también las que se bajaron y no se llegaron a aceptar
    }
    // Las que puso una versión anterior de FEROX, que quitaba menos permisos.
    for (id, dir) in entries(&folder()).filter(|(id, _)| is_id(id)) {
        let path = dir.join("manifest.json");
        let Some(old) = read_json(&path) else { continue };
        let mut new = old.clone();
        adapt(&mut new);
        if new != old && let Err(error) = replace(&path, new.to_string().as_bytes()) {
            log::error(&format!("No se pudieron quitar permisos a la extensión {id}: {error}"));
        }
    }
    installed()
}

pub fn installed() -> Vec<Value> {
    by_name(entries(&folder()).filter(|(id, _)| is_id(id)).filter_map(|(id, dir)| describe(&id, &dir)).collect())
}

/// Las bajadas de la tienda y la versión más nueva de cada una en los otros navegadores del usuario.
fn sources() -> Vec<(String, &'static str, PathBuf)> {
    let mut found: Vec<(String, &str, PathBuf)> = entries(&folder())
        .filter_map(|(name, dir)| Some((name.strip_suffix(".bajada")?.to_string(), STORE_NAME, dir)))
        .filter(|(id, ..)| is_id(id))
        .collect();
    let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return found };
    let browsers = [("Brave", "BraveSoftware/Brave-Browser"), ("Chrome", "Google/Chrome"), ("Edge", "Microsoft/Edge")];
    for (browser, path) in browsers {
        let data = local.join(path).join("User Data");
        let profiles = entries(&data);
        for (_, profile) in profiles.filter(|(name, _)| name == "Default" || name.starts_with("Profile ")) {
            for (id, dir) in entries(&profile.join("Extensions")).filter(|(id, _)| is_id(id) && !INTERNAL.contains(&id.as_str())) {
                let Some((_, newest)) = entries(&dir).max_by_key(|(name, _)| version(name)) else { continue };
                if !found.iter().any(|(known, ..)| *known == id) {
                    found.push((id, browser, newest));
                }
            }
        }
    }
    found
}

/// Las que se pueden añadir, y las añadidas de las que hay una versión más nueva.
pub fn available(installed: &[Value]) -> Vec<Value> {
    let newer = |e: &Value| {
        let mine = installed.iter().find(|m| m["id"] == e["id"]);
        let number = |e: &Value| version(e["version"].as_str().unwrap_or_default());
        mine.is_none_or(|mine| number(e) > number(mine))
    };
    by_name(
        sources()
            .iter()
            .filter_map(|(id, browser, dir)| {
                let mut found = describe(id, dir)?;
                found["origen"] = (*browser).into();
                if installed.iter().any(|mine| mine["id"] == found["id"]) {
                    let more: Vec<String> = asks(dir).difference(&asks(&folder().join(id))).cloned().collect();
                    found["nuevos"] = more.into();
                }
                Some(found)
            })
            .filter(newer)
            .collect(),
    )
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        // `_metadata` son las firmas de la tienda: el motor no admite esa carpeta.
        if entry.file_name() == "_metadata" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() { copy(&entry.path(), &target)? } else { fs::copy(entry.path(), target).map(drop)? }
    }
    Ok(())
}

/// Permisos que FEROX no da. `background` mantiene vivo el motor al cerrar la ventana. Con `debugger`
/// una extensión se engancha a una pestaña antes de que cargue y llega a las páginas propias.
/// shortcut: deja sin su función a las que depuran, devolverlo si las páginas propias pasan a un
/// perfil sin extensiones.
const DENIED: [&str; 2] = ["background", "debugger"];

/// Adapta el manifiesto a FEROX.
fn adapt(manifest: &mut Value) {
    for list in ["permissions", "optional_permissions"] {
        // `get_mut`: indexar crearía un campo nulo, y el motor rechaza la extensión.
        if let Some(asked) = manifest.get_mut(list).and_then(Value::as_array_mut) {
            asked.retain(|p| !p.as_str().is_some_and(|p| DENIED.contains(&p)));
        }
    }
}

fn install(from: &Path, to: &Path) -> std::result::Result<(), String> {
    let new = to.with_extension("nueva");
    let _ = fs::remove_dir_all(&new);
    let done = copy(from, &new).map_err(|e| e.to_string()).and_then(|()| {
        let path = new.join("manifest.json");
        let mut manifest = read_json(&path).ok_or("No se entiende su manifest.json.")?;
        adapt(&mut manifest);
        fs::write(&path, manifest.to_string()).map_err(|e| e.to_string())?;
        if to.exists() {
            fs::remove_dir_all(to).map_err(|e| e.to_string())?;
        }
        fs::rename(&new, to).map_err(|e| e.to_string())
    });
    if done.is_err() {
        let _ = fs::remove_dir_all(&new);
    }
    done
}

pub fn profile(web: &ICoreWebView2) -> Result<ICoreWebView2Profile7> {
    unsafe { web.cast::<ICoreWebView2_13>()?.Profile()?.cast() }
}

/// `fresh`: recién puesta; si el motor no la admite, no se deja a medias.
fn load(shared: &Rc<Shared>, web: &ICoreWebView2, id: &str, fresh: bool) -> Result<()> {
    let (shared, dir) = (shared.clone(), folder().join(id));
    let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |result, _| {
        if fresh && result.is_err() {
            let _ = fs::remove_dir_all(&dir);
        }
        shared.send(Msg::Extensions(result.err().map(|e| e.to_string())));
        Ok(())
    }));
    unsafe { profile(web)?.AddBrowserExtension(&HSTRING::from(folder().join(id).as_path()), &done) }
}

/// Pasa a `then` cada extensión que tiene cargada el motor.
pub fn loaded(web: &ICoreWebView2, then: impl Fn(Vec<(String, ICoreWebView2BrowserExtension)>) + 'static) -> Result<()> {
    let done = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |result, list| {
        result?;
        let Some(list) = list else { return Ok(()) };
        let mut count = 0;
        unsafe { list.Count(&mut count)? };
        let all = (0..count).filter_map(|i| unsafe { list.GetValueAtIndex(i) }.ok());
        then(all.map(|e| (text(|out| unsafe { e.Id(out) }), e)).collect());
        Ok(())
    }));
    unsafe { profile(web)?.GetBrowserExtensions(&done) }
}

/// El motor recuerda las que tenía; al arrancar solo se cargan las que le falten.
pub fn start(shared: &Rc<Shared>, web: &ICoreWebView2, installed: &[Value]) {
    let ids: Vec<String> = installed.iter().filter_map(|e| e["id"].as_str().map(str::to_string)).collect();
    if ids.is_empty() {
        return;
    }
    let (shared, web) = (shared.clone(), web.clone());
    let _ = loaded(&web.clone(), move |found| {
        for id in ids.iter().filter(|id| !found.iter().any(|(known, _)| known == *id)) {
            let _ = load(&shared, &web, id, false);
        }
    });
}

pub fn add(shared: &Rc<Shared>, web: &ICoreWebView2, id: &str) -> std::result::Result<(), String> {
    let (_, _, from) = sources().into_iter().find(|(known, ..)| known == id).ok_or("Ya no está en el otro navegador.")?;
    let to = folder().join(id);
    let fresh = !to.exists();
    install(&from, &to)?;
    refuse(id);
    load(shared, web, id, fresh).map_err(|e| e.to_string())
}

/// La extensión de la que habla una página de la tienda.
pub fn store_id(page: &str) -> Option<String> {
    let page = Url::parse(page).ok().filter(|u| u.host_str() == Some("chromewebstore.google.com"))?;
    let mut parts = page.path_segments()?;
    (parts.next()? == "detail").then(|| parts.find(|part| is_id(part)).map(str::to_string))?
}

/// Descarta una bajada.
pub fn refuse(id: &str) {
    let _ = fs::remove_dir_all(staged(id));
}

/// Lo que se pregunta antes de poner una extensión, o una versión nueva de ella.
pub fn question(id: &str) -> Option<String> {
    let (_, _, from) = sources().into_iter().find(|(known, ..)| known == id)?;
    let found = describe(id, &from)?;
    let what = if folder().join(id).exists() { "Actualizar" } else { "Añadir" };
    let powers: Vec<String> = strings(&found["permisos"]).map(|p| format!("• {p}")).collect();
    let powers = if powers.is_empty() { "No pide permisos especiales.".into() } else { format!("Podrá:\n{}", powers.join("\n")) };
    let warning = found["aviso"].as_str().map_or(String::new(), |w| format!("CUIDADO: {w}\n\n"));
    let later = if found["captura"] == true { "\n\nNo podrá captar el sonido: solo puede hacerlo el control de volumen que FEROX ya lleva." } else { "" };
    let limited = if found["depura"] == true { "\n\nPide depurar las pestañas y FEROX no lo permite: puede que no funcione del todo." } else { "" };
    Some(format!("¿{what} «{}» en FEROX?\n\n{warning}{powers}{later}{limited}", found["nombre"].as_str()?))
}

/// Campos de un mensaje protobuf cuyos valores son todos bloques de bytes, como la cabecera CRX.
fn fields(mut data: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    fn number(data: &mut &[u8]) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = data.split_first()?;
            *data = rest;
            value |= u64::from(byte & 127) << shift;
            if byte & 128 == 0 {
                return Some(value);
            }
        }
        None
    }
    std::iter::from_fn(move || {
        let tag = number(&mut data)?;
        let size = usize::try_from(number(&mut data)?).ok()?;
        let (value, rest) = data.split_at_checked(size)?;
        data = rest;
        Some((tag >> 3, value))
    })
}

/// El identificador sale de la clave pública: 16 bytes de su resumen, escritos de la «a» a la «p».
fn id_of(key: &[u8]) -> String {
    sha256(key)[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| char::from(b'a' + n)).collect()
}

/// Clave pública y ZIP de un paquete CRX3, si es de esa extensión.
/// shortcut: no se comprueba la firma, se confía en que lo sirve Google por HTTPS; habría que
/// hacerlo si algún día se admiten paquetes de otros sitios.
fn open_package<'a>(id: &str, data: &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let number = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    if data.get(..4)? != b"Cr24" || number(4)? != 3 {
        return None;
    }
    let (header, zip) = data.get(12..)?.split_at_checked(number(8)? as usize)?;
    let proofs = fields(header).filter(|(kind, _)| matches!(kind, 2 | 3));
    let mut keys = proofs.filter_map(|(_, proof)| fields(proof).find(|(kind, _)| *kind == 1).map(|(_, key)| key));
    Some((keys.find(|key| id_of(key) == id)?, zip))
}

/// Baja una extensión y la deja preparada en `staged`. Tarda: se llama desde otro hilo.
pub fn download(id: &str, engine: &str) -> std::result::Result<(), String> {
    if !is_id(id) {
        return Err("No es una extensión.".into());
    }
    let failed = |e: std::io::Error| e.to_string();
    fs::create_dir_all(folder()).map_err(failed)?;
    let (package, to) = (folder().join(format!("{id}.crx")), staged(id));
    let done = (|| {
        let url = format!("{STORE}?response=redirect&acceptformat=crx3&prodversion={engine}&x=id%3D{id}%26uc");
        let limits = ["--retry", "2", "--max-time", "180", "--max-filesize", "314572800"];
        if !curl().args(limits).arg("-o").arg(&package).arg(url).status().map_err(failed)?.success() {
            return Err("No se pudo bajar de la Chrome Web Store. Comprueba la conexión; también puede que ya no esté publicada.".into());
        }
        let data = fs::read(&package).map_err(failed)?;
        let (key, zip) = open_package(id, &data).ok_or("El paquete de la tienda no es válido.")?;
        fs::write(&package, zip).map_err(failed)?;
        let _ = fs::remove_dir_all(&to);
        fs::create_dir_all(&to).map_err(failed)?;
        // tar.exe viene con Windows, abre ZIP y no deja escribir fuera de la carpeta.
        if !quiet(&windows_program("tar.exe")).arg("-xf").arg(&package).arg("-C").arg(&to).status().map_err(failed)?.success() {
            return Err("No se pudo abrir el paquete de la tienda.".into());
        }
        let path = to.join("manifest.json");
        let mut manifest = read_json(&path).ok_or("No se entiende su manifest.json.")?;
        if manifest["theme"].is_object() {
            return Err("Es un tema de Chrome. En FEROX los colores se cambian en Personalizar.".into());
        }
        manifest["key"] = BASE64_STANDARD.encode(key).into(); // conserva su identificador de la tienda
        fs::write(&path, manifest.to_string()).map_err(failed)
    })();
    let _ = fs::remove_file(&package);
    if done.is_err() {
        refuse(id);
    }
    done
}

/// De la respuesta de la tienda, las que tienen una versión más nueva.
fn outdated(answer: &str) -> Vec<String> {
    answer
        .split("<app ")
        .skip(1)
        .filter(|app| app.contains(" codebase="))
        .filter_map(|app| app.split_once("appid=\"")?.1.split('"').next())
        .filter(|id| is_id(id))
        .map(str::to_string)
        .collect()
}

/// Una vez al día baja en otro hilo las versiones nuevas; `prepare` las pone al arrancar.
pub fn look_for_updates(installed: &[Value], engine: &str) {
    let stamp = folder().join("comprobado");
    let recent = fs::metadata(&stamp).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e < LOOK_EVERY));
    let asked: String = installed
        .iter()
        .filter_map(|e| Some((e["id"].as_str()?, e["version"].as_str()?)))
        .filter(|(_, version)| version.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .map(|(id, version)| format!("&x=id%3D{id}%26v%3D{version}%26uc"))
        .collect();
    if recent || asked.is_empty() {
        return;
    }
    let engine = engine.to_string();
    std::thread::spawn(move || {
        let url = format!("{STORE}?response=updatecheck&acceptformat=crx3&prodversion={engine}{asked}");
        let Some(answer) = curl().args(["--max-time", "60"]).arg(url).output().ok().filter(|o| o.status.success()) else { return };
        for id in outdated(&String::from_utf8_lossy(&answer.stdout)) {
            if let Err(error) = download(&id, &engine) {
                log::error(&format!("No se bajó la versión nueva de {id}: {error}"));
            }
        }
        let _ = fs::write(&stamp, format!("{:?}", SystemTime::now()));
    });
}

pub fn remove(shared: &Rc<Shared>, web: &ICoreWebView2, id: &str) -> std::result::Result<(), String> {
    if !is_id(id) {
        return Err("No es una extensión.".into());
    }
    let (shared, wanted) = (shared.clone(), id.to_string());
    loaded(web, move |found| {
        let shared = shared.clone();
        let dir = folder().join(&wanted);
        let done = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |result| {
            let result = result.map_err(|e| e.to_string()).and_then(|()| fs::remove_dir_all(&dir).map_err(|e| e.to_string()));
            shared.send(Msg::Extensions(result.err()));
            Ok(())
        }));
        match found.iter().find(|(known, _)| *known == wanted) {
            Some((_, extension)) => drop(unsafe { extension.Remove(&done) }),
            None => drop(unsafe { done.Invoke(windows::core::HRESULT(0)) }), // no llegó a cargarse
        }
    })
    .map_err(|e| e.to_string())
}

/// Para la ventanita de una extensión: avisa de su tamaño, y al preguntar por la pestaña activa se
/// le da la que se está viendo, no la propia ventanita.
pub fn popup_script(active: &str) -> String {
    format!(
        "(() => {{
  const url = {}, tabs = window.chrome?.tabs, ask = tabs?.query?.bind(tabs);
  if (ask) tabs.query = (what, then) => {{
    const answer = (async () => {{
      if (!what?.active) return ask(what);
      const {{active, currentWindow, lastFocusedWindow, windowId, ...rest}} = what;
      const same = (await ask(rest)).filter(t => t.url === url);
      return same.length ? [same.sort((a, b) => b.lastAccessed - a.lastAccessed)[0]] : ask(what);
    }})();
    if (then) answer.then(then); else return answer;
  }};
  const size = () => {{
    const page = document.documentElement, body = document.body.getBoundingClientRect();
    const fit = (end, all, now) => Math.ceil(all > now ? all : end > 40 ? end : now);
    window.chrome.webview.postMessage({{ancho: fit(body.right, page.scrollWidth, innerWidth), alto: fit(body.bottom, page.scrollHeight, innerHeight)}});
  }};
  addEventListener('keydown', e => {{ if (e.key === 'Escape' && !e.defaultPrevented) window.close(); }});
  addEventListener('DOMContentLoaded', () => {{ new ResizeObserver(size).observe(document.body); new MutationObserver(size).observe(document.body, {{childList: true, subtree: true}}); }});
}})()",
        Value::from(active)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_without_signatures_and_explains_permissions() {
        let base = env::temp_dir().join(format!("ferox-extension-{}", std::process::id()));
        let (from, to) = (base.join("1.0_0"), base.join("copia"));
        fs::create_dir_all(from.join("_metadata")).unwrap();
        fs::create_dir_all(from.join("_locales/en")).unwrap();
        fs::write(from.join("_locales/en/messages.json"), r#"{"Nombre":{"message":"Prueba"}}"#).unwrap();
        let manifest = r#"{"name":"__MSG_nombre__","version":"1.0","default_locale":"en","permissions":["cookies","background","debugger"],"optional_permissions":["tabs","debugger"],
            "action":{"default_popup":"p.html"},"content_scripts":[{"matches":["*://*.twitch.tv/*"],"js":["a.js"]}]}"#;
        fs::write(from.join("manifest.json"), format!("\u{feff}{manifest}")).unwrap();
        install(&from, &to).unwrap();
        let found = describe(&"a".repeat(32), &to).unwrap();
        let copied = read_json(&to.join("manifest.json")).unwrap();
        let clean = !to.join("_metadata").exists();
        fs::remove_dir_all(&base).unwrap();
        assert!(clean);
        assert_eq!(found["nombre"], "Prueba");
        assert_eq!(found["pagina"], format!("chrome-extension://{}/p.html", "a".repeat(32)));
        assert_eq!(found["permisos"], json!(["Leer y cambiar twitch.tv", "Usar tus sesiones iniciadas (cookies)"]));
        let mut plain = json!({"name": "a"});
        adapt(&mut plain);
        assert_eq!(plain, json!({"name": "a"}));
        assert_eq!(copied["permissions"], json!(["cookies"]));
        assert_eq!(copied["optional_permissions"], json!(["tabs"]));
        assert_eq!(copied["content_scripts"], json!([{"matches": ["*://*.twitch.tv/*"], "js": ["a.js"]}]));
    }

    #[test]
    fn store_packages() {
        let block = |kind: u8, value: &[u8]| [&[kind << 3 | 2, value.len() as u8], value].concat();
        let header = [block(2, &block(1, b"otra")), block(2, &block(1, b"clave"))].concat();
        let package = [b"Cr24\x03\0\0\0", &(header.len() as u32).to_le_bytes()[..], &header, b"PK.."].concat();
        let id = id_of(b"clave");
        assert!(is_id(&id));
        assert_eq!(open_package(&id, &package), Some((&b"clave"[..], &b"PK.."[..])));
        assert_eq!(open_package(&"a".repeat(32), &package), None);
        assert!((0..package.len() - 4).all(|end| open_package(&id, &package[..end]).is_none()));

        let (one, two) = ("a".repeat(32), "b".repeat(32));
        let answer = format!("<app appid=\"{one}\"><updatecheck codebase=\"https://x\" version=\"2\"/></app><app appid=\"{two}\"><updatecheck status=\"noupdate\"/></app>");
        assert_eq!(outdated(&answer), [one.clone()]);
        assert_eq!(store_id(&format!("https://chromewebstore.google.com/detail/algo/{one}/reviews?hl=es")), Some(one.clone()));
        assert_eq!(store_id(&format!("https://chromewebstore.google.com.malo.test/detail/{one}")), None);
    }

    #[test]
    fn ids_and_versions() {
        assert!(is_id("ammjkodgmmoknidbanneddgankgfejfh") && !is_id("..") && !is_id(&"z".repeat(32)));
        assert!(version("3.1.27_0") > version("3.1.9_0"));
        assert_eq!(powers(&json!({"host_permissions": ["<all_urls>"]})), ["Leer y cambiar todas las webs que visitas"]);
    }
}
