//! Escudos: el motor `adblock` de Brave con las listas que Brave activa por defecto en escritorio.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use std::{env, fs};

use adblock::cosmetic_filter_cache::ProceduralOrActionFilter;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::{PermissionMask, Resource};
use adblock::Engine;
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::log;

const UASSETS: &str = "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/";
const BRAVE: &str = "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/";
const RESOURCES: &str =
    "https://raw.githubusercontent.com/brave/adblock-resources/master/dist/resources.json";

/// Scripts y sustitutos de uBlock Origin (GPL-3.0). Brave los añade al empaquetar su componente
/// (de ahí salen, versión 1.0.174) y no están en el fichero público de `RESOURCES`.
/// shortcut: copia fija, renovarla de un Brave al día si una web empieza a colar anuncios.
const UBLOCK_RESOURCES: &str = include_str!("../assets/recursos-ublock.json");

/// Listas que Brave activa en escritorio y, por idioma, las dos del español. Con los escudos
/// normales Brave no las aplica a lo que una web sirve desde su propio dominio: rompería páginas.
const GENERAL: &[(&str, &str)] = &[
    ("https://easylist.to/easylist/", "easylist.txt easyprivacy.txt"),
    (
        UASSETS,
        "filters.txt filters-2020.txt filters-2021.txt filters-2022.txt filters-2023.txt \
         filters-2024.txt filters-2025.txt filters-2026.txt filters-general.txt badware.txt \
         resource-abuse.txt unbreak.txt quick-fixes.txt ubo-link-shorteners.txt privacy.txt",
    ),
    ("https://malware-filter.gitlab.io/malware-filter/", "urlhaus-filter-agh-online.txt"),
    ("https://raw.githubusercontent.com/brave/adblock-lists/master/", "brave-unbreak.txt"),
    (BRAVE, "brave-specific.txt brave-social.txt brave-unbreak.txt brave-sugarcoat.txt"),
    ("https://easylist-downloads.adblockplus.org/", "easylistspanish.txt"),
    ("https://filters.adtidy.org/extension/ublock/filters/", "9.txt"),
];

/// Las que sí valen también para lo que sirve la propia web.
const FIRST_PARTY: &[(&str, &str)] = &[
    (
        BRAVE,
        "brave-firstparty.txt brave-firstparty-regional.txt brave-cookie-specific.txt \
         brave-elc-resources.txt brave-cookie-notice-blocker-exceptions.txt",
    ),
    (UASSETS, "annoyances-cookies.txt"),
    ("https://secure.fanboy.co.nz/", "fanboy-cookiemonster_ubo.txt fanboy-mobile-notifications.txt"),
];

/// Al pasar de un vídeo a otro, YouTube pide `get_watch`, con las pausas publicitarias dentro.
/// uBlock las quita con reglas `replace=`, que el motor de Brave no admite: esto es lo mismo.
const OWN_RULES: &str = r#"
youtube.com##+js(trusted-rpfr, '"adPlacements"', '"no_ads"', /youtubei\/v1\/get_watch\?/)
youtube.com##+js(trusted-rpfr, '"adSlots"', '"no_ads"', /youtubei\/v1\/get_watch\?/)
"#;

fn addresses(lists: &[(&str, &str)]) -> Vec<String> {
    let one = |(base, names): &(&str, &str)| {
        names.split_whitespace().map(|name| format!("{base}{name}")).collect::<Vec<_>>()
    };
    lists.iter().flat_map(one).collect()
}

/// Permiso 1: el que Brave concede a sus listas para usar scriptlets de confianza.
fn trusted_options() -> ParseOptions {
    ParseOptions { permissions: PermissionMask::from_bits(1), ..ParseOptions::default() }
}

const UPDATE_EVERY: Duration = Duration::from_secs(4 * 24 * 3600);

/// Envoltorio que Brave pone alrededor de los scriptlets (extraído de chrome.dll 159.1.101.68).
const SCRIPTLET_PRELUDE: &str = r#"
  const scriptletGlobals = (() => {
    const forwardedMapMethods = ["has", "get", "set"];
    const handler = {
      get(target, prop) {
        if (forwardedMapMethods.includes(prop)) {
          return Map.prototype[prop].bind(target)
        }
        return target.get(prop);
      },
      set(target, prop, value) {
        if (!forwardedMapMethods.includes(prop)) {
          target.set(prop, value);
        }
      }
    };
    return new Proxy(new Map(), handler);
  })();
  let deAmpEnabled = false;
"#;

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Allow,
    Block,
    /// Sustituto inocuo del recurso bloqueado: tipo MIME y contenido.
    Replace(String, Vec<u8>),
}

#[derive(Default)]
pub struct PageRules {
    pub css: String,
    pub script: String,
    pub exceptions: HashSet<String>,
    pub generichide: bool,
}

pub struct Shields {
    /// Todas las listas.
    engine: Engine,
    /// Solo `FIRST_PARTY`, para lo que una web pide a su propio dominio.
    first_party: Engine,
}

pub fn data_dir() -> PathBuf {
    env::var_os("FEROX_DATA").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env::var_os("LOCALAPPDATA").expect("falta LOCALAPPDATA")).join("Ferox")
    })
}

fn engine_path() -> PathBuf {
    data_dir().join("engine.dat")
}

fn first_party_path() -> PathBuf {
    data_dir().join("engine-propio.dat")
}

pub fn is_stale() -> bool {
    fs::metadata(engine_path())
        .and_then(|m| m.modified())
        .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > UPDATE_EVERY)
        .unwrap_or(true)
}

/// Ruta entera de un programa de Windows. Con solo el nombre se ejecutaría antes el que hubiera
/// junto a `ferox.exe`, y FEROX se puede abrir desde Descargas.
pub fn windows_program(name: &str) -> PathBuf {
    let mut dir = [0; 260];
    let length = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    PathBuf::from(OsString::from_wide(&dir[..length])).join(name)
}

/// Un programa, sin que aparezca una consola.
pub fn quiet(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

/// curl.exe viene con Windows: evita meter un cliente HTTP más en el binario.
pub fn curl() -> Command {
    let mut curl = quiet(&windows_program("curl.exe"));
    curl.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https"]);
    curl
}

fn file_name(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

/// Descarga y compila las listas. Se ejecuta en un proceso aparte (`--update-filters`) para que
/// el pico de memoria de la compilación no se quede en el navegador.
pub fn update() -> Result<(), String> {
    let dir = data_dir();
    let tmp = dir.join("descarga");
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    // FEROX se puede cerrar y volver a abrir a medias: dos a la vez se pisarían las listas.
    let lock = fs::File::create(dir.join("descarga.lock")).map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() {
        lock.lock().map_err(|e| e.to_string())?;
        if !is_stale() {
            return Ok(()); // las dejó puestas la otra
        }
        fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    }
    let first_party = addresses(FIRST_PARTY);
    let general = addresses(GENERAL);
    let urls = [&first_party[..], &general, &[RESOURCES.to_string()]].concat();
    let path = |i: usize| tmp.join(format!("{i}.txt"));

    let mut curl = curl();
    // Un servidor que no contesta no debe retener el primer arranque.
    curl.args(["--parallel", "--retry", "2", "--connect-timeout", "10", "--max-time", "120"]);
    for (i, url) in urls.iter().enumerate() {
        let _ = fs::remove_file(path(i));
        curl.arg("-o").arg(path(i)).arg(url);
    }
    // El código de salida no basta: una sola lista caída no debe impedir actualizar el resto.
    curl.status().map_err(|e| format!("curl.exe: {e}"))?;

    let mut all = FilterSet::new(false);
    all.add_filter_list(OWN_RULES.to_string(), trusted_options());
    let mut own = FilterSet::new(false);
    for (i, url) in urls[..urls.len() - 1].iter().enumerate() {
        let text = fs::read_to_string(path(i)).unwrap_or_default();
        if text.is_empty() {
            if url.ends_with("/easylist.txt") {
                return Err(format!("no se pudo bajar {}", file_name(url)));
            }
            log::error(&format!("No se bajó una lista de filtros, se omite: {}", file_name(url)));
            continue;
        }
        // A las listas de idioma Brave no les da ese permiso.
        let trusted = !url.contains("adblockplus.org") && !url.contains("adtidy.org");
        let options = if trusted { trusted_options() } else { ParseOptions::default() };
        let text = preprocess(&text);
        if i < first_party.len() {
            own.add_filter_list(text.clone(), options);
        }
        all.add_filter_list(text, options);
    }
    let resources = fs::read_to_string(path(urls.len() - 1)).map_err(|e| e.to_string())?;
    let resources = with_ublock(&resources).map_err(|e| format!("resources.json: {e}"))?;

    replace(&first_party_path(), &Engine::new_with_filter_set(own).serialize())?;
    let engine = Engine::new_with_filter_set(all);
    replace(&dir.join("resources.json"), resources.as_bytes())?;
    replace(&engine_path(), &engine.serialize())?;
    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}

/// Une los recursos bajados de Brave con los de uBlock; si coinciden, vale el bajado.
fn with_ublock(downloaded: &str) -> serde_json::Result<String> {
    let mut all: Vec<Resource> = serde_json::from_str(downloaded)?;
    let names: HashSet<String> = all.iter().map(|r| r.name.clone()).collect();
    let ublock: Vec<Resource> = serde_json::from_str(UBLOCK_RESOURCES)?;
    all.extend(ublock.into_iter().filter(|r| !names.contains(&r.name)));
    serde_json::to_string(&all)
}

/// Escribe y renombra, para que un corte a medias no deje un fichero corrupto.
pub fn replace(path: &Path, data: &[u8]) -> Result<(), String> {
    let new = path.with_extension("new");
    let written = fs::File::create(&new).and_then(|mut file| {
        file.write_all(data)?;
        file.sync_all() // si no, tras un corte de luz el nombre nuevo puede apuntar a ceros
    });
    written.and_then(|_| fs::rename(&new, path)).map_err(|e| e.to_string())
}

/// Resuelve los bloques `!#if` de las listas de uBlock, que el motor de Brave no interpreta.
fn preprocess(text: &str) -> String {
    let holds = |cond: &str| {
        cond.split("||").any(|any| {
            any.split("&&").all(|term| {
                let term = term.trim().trim_matches(['(', ')']);
                match term.strip_prefix('!') {
                    Some(name) => name != "ext_ublock",
                    None => term == "ext_ublock",
                }
            })
        })
    };
    let mut stack: Vec<bool> = Vec::new();
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if let Some(cond) = line.strip_prefix("!#if") {
            stack.push(holds(cond));
        } else if line.starts_with("!#else") {
            if let Some(top) = stack.last_mut() {
                *top = !*top;
            }
        } else if line.starts_with("!#endif") {
            stack.pop();
        } else if stack.iter().all(|on| *on) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let (mime, body) = url.strip_prefix("data:")?.split_once(";base64,")?;
    Some((mime.to_string(), BASE64_STANDARD.decode(body).ok()?))
}

fn hide(selector: &str) -> String {
    format!("{selector}{{display:none!important}}\n")
}

impl Shields {
    pub fn load() -> Result<Self, String> {
        let resources =
            fs::read_to_string(data_dir().join("resources.json")).map_err(|e| e.to_string())?;
        let resources: Vec<Resource> =
            serde_json::from_str(&resources).map_err(|e| e.to_string())?;
        let read = |path: PathBuf| {
            let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut engine = Engine::new_with_filter_set(FilterSet::new(false));
            engine.deserialize(&data).map_err(|e| format!("{}: {e:?}", path.display()))?;
            engine.use_resources(resources.clone());
            Ok::<_, String>(engine)
        };
        Ok(Self { engine: read(engine_path())?, first_party: read(first_party_path())? })
    }

    pub fn check(&self, url: &str, page: &str, kind: &str, method: &str) -> Verdict {
        let Ok(request) = Request::new(url, page, kind, method) else {
            return Verdict::Allow;
        };
        let engine = if request.is_third_party { &self.engine } else { &self.first_party };
        let result = engine.check_network_request(&request);
        if !result.should_block() {
            return Verdict::Allow;
        }
        match result.redirect.as_deref().and_then(decode_data_url) {
            Some((mime, body)) => Verdict::Replace(mime, body),
            None => Verdict::Block,
        }
    }

    pub fn page_rules(&self, url: &str) -> PageRules {
        let found = self.engine.url_cosmetic_resources(url);
        // Una regla por selector: así uno inválido no anula los demás.
        let mut css: String = found.hide_selectors.iter().map(|s| hide(s)).collect();
        for action in &found.procedural_actions {
            // shortcut: solo filtros expresables en CSS; los procedurales (:has-text, :upward...)
            // necesitan un intérprete en JS, añadirlo si quedan huecos visibles.
            if let Some((selector, style)) =
                serde_json::from_str::<ProceduralOrActionFilter>(action).ok().and_then(|f| f.as_css())
            {
                css.push_str(&format!("{selector}{{{style}}}\n"));
            }
        }
        let script = match found.injected_script.as_str() {
            "" => String::new(),
            found => format!("{SCRIPTLET_PRELUDE}{found}"),
        };
        PageRules { css, script, exceptions: found.exceptions, generichide: found.generichide }
    }

    /// Selectores genéricos que afectan a las clases e ids presentes en la página.
    pub fn generic_selectors(
        &self,
        classes: &[String],
        ids: &[String],
        skip: &HashSet<String>,
    ) -> Vec<String> {
        self.engine.hidden_class_id_selectors(classes, ids, skip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_programs_have_their_full_path() {
        for name in ["curl.exe", "tar.exe"] {
            let path = windows_program(name);
            assert!(path.is_absolute() && path.is_file(), "{path:?}");
        }
    }

    fn shields(rules: &str) -> Shields {
        Shields { engine: engine(rules), first_party: engine("/propio.js") }
    }

    fn engine(rules: &str) -> Engine {
        let mut set = FilterSet::new(false);
        set.add_filter_list(rules.to_string(), ParseOptions::default());
        let mut engine = Engine::new_with_filter_set(set);
        engine.use_resources(
            serde_json::from_str::<Vec<Resource>>(
                r#"[{"name":"noop.js","kind":{"mime":"application/javascript"},"content":"KCgpPT57fSkoKQ=="}]"#,
            )
            .unwrap(),
        );
        engine
    }

    #[test]
    fn blocks_replaces_and_allows() {
        let s = shields("||ads.test^\n||lib.test/a.js$script,redirect=noop.js\n@@||ads.test/ok.js");
        let page = "https://news.example/";
        assert_eq!(s.check("https://ads.test/x.js", page, "script", "get"), Verdict::Block);
        assert_eq!(s.check("https://ads.test/ok.js", page, "script", "get"), Verdict::Allow);
        assert_eq!(s.check("https://ads.test/x.js", "https://ads.test/", "script", "get"), Verdict::Allow);
        let own = "https://ads.test/";
        assert_eq!(s.check("https://sub.ads.test/propio.js", own, "script", "get"), Verdict::Block);
        assert_eq!(s.check("https://cdn.test/x.js", page, "script", "get"), Verdict::Allow);
        assert_eq!(
            s.check("https://lib.test/a.js", page, "script", "get"),
            Verdict::Replace("application/javascript".into(), b"(()=>{})()".to_vec())
        );
    }

    #[test]
    fn ublock_scripts_are_available() {
        let mut s = shields("a.test##+js(set-constant, ads, false)\n||b.test/x.js$script,redirect=noopjs");
        assert!(s.page_rules("https://a.test/").script.is_empty());
        let resources: Vec<Resource> = serde_json::from_str(&with_ublock("[]").unwrap()).unwrap();
        s.engine.use_resources(resources);
        assert!(s.page_rules("https://a.test/").script.contains("ads"));
        let verdict = s.check("https://b.test/x.js", "https://a.test/", "script", "get");
        assert!(matches!(verdict, Verdict::Replace(..)));
    }

    #[test]
    fn own_rules_compile() {
        let mut set = FilterSet::new(false);
        set.add_filter_list(OWN_RULES.to_string(), trusted_options());
        let mut engine = Engine::new_with_filter_set(set);
        engine.use_resources(serde_json::from_str::<Vec<Resource>>(&with_ublock("[]").unwrap()).unwrap());
        let s = Shields { engine, first_party: self::engine("") };
        let script = s.page_rules("https://www.youtube.com/").script;
        assert!(script.contains("adPlacements") && script.contains("adSlots"));
    }

    #[test]
    fn hides_specific_and_generic() {
        let s = shields("news.example##.promo\n##.banner-ad\nnews.example#@#.banner-ok\n##.banner-ok");
        let rules = s.page_rules("https://news.example/a");
        assert!(rules.css.contains(".promo{display:none!important}"));
        assert!(!s.page_rules("https://other.example/").css.contains(".promo"));
        let classes = ["banner-ad".to_string(), "banner-ok".to_string()];
        assert_eq!(s.generic_selectors(&classes, &[], &rules.exceptions), [".banner-ad"]);
    }

    #[test]
    fn preprocesses_conditionals() {
        let text = "a\n!#if env_mobile\nb\n!#else\nc\n!#endif\n!#if ext_ublock && !env_mobile\nd\n!#if env_firefox\ne\n!#endif\n!#endif\nf";
        assert_eq!(preprocess(text), "a\nc\nd\nf\n");
    }
}
