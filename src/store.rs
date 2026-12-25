//! Historial, marcadores y sesión, en ficheros sencillos dentro de la carpeta de datos.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, from_value, json};

use crate::disk::{self, Json};
use crate::shields::data_dir;

const HISTORY_MAX: usize = 5000;

pub struct Visit {
    pub time: u64,
    pub url: String,
    pub title: String,
}

pub struct Store {
    pub history: Vec<Visit>,
    pub bookmarks: Bookmarks,
    pub hidden: Hidden,
}

/// Dirección y título, en el orden en que se añadieron.
type Bookmarks = Vec<(String, String)>;
/// Por servidor, lo que el usuario ocultó: selector y, si solo vale en una página, cuál.
type Hidden = HashMap<String, Vec<(String, String)>>;

const BOOKMARKS: Json = Json { name: "marcadores.json", valid: |v| from_value::<Bookmarks>(v.clone()).is_ok() };
const HIDDEN: Json = Json { name: "ocultos.json", valid: |v| from_value::<Hidden>(v.clone()).is_ok() };
const SESSION: Json = Json { name: "sesion.json", valid: Value::is_object };

fn history_path() -> PathBuf {
    data_dir().join("historial.jsonl")
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn line(visit: &Visit) -> String {
    json!({"t": visit.time, "u": visit.url, "n": visit.title}).to_string() + "\n"
}

/// Una línea a medias (corte de luz) o que no es texto se ignora; las demás se conservan.
fn parse_history(data: &[u8]) -> Vec<Visit> {
    data.split(|b| *b == b'\n')
        .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
        .map(|v| Visit { time: v["t"].as_u64().unwrap_or(0), url: text(&v, "u"), title: text(&v, "n") })
        .collect()
}

fn append(text: &str) {
    let file = fs::OpenOptions::new().create(true).append(true).open(history_path());
    if let Err(error) = file.and_then(|mut f| f.write_all(text.as_bytes())) {
        eprintln!("No se guardó el historial: {error}");
    }
}

/// Sin copias, a propósito: lo que se borra del historial tiene que desaparecer.
fn rewrite(history: &[Visit]) {
    disk::write(&history_path(), history.iter().map(line).collect::<String>().as_bytes());
}

impl Store {
    pub fn load() -> Self {
        let saved = disk::read(&history_path()).unwrap_or_default();
        let mut history = parse_history(&saved);
        if saved.last().is_some_and(|b| *b != b'\n') {
            append("\n"); // si no, la próxima visita se pegaría a la línea a medias
        }
        // Cada visita se escribe dos veces, sin y con título: vale la última.
        history.dedup_by(|next, kept| {
            let same = next.url == kept.url;
            if same {
                std::mem::swap(next, kept);
            }
            same
        });
        if history.len() > HISTORY_MAX {
            history.drain(..history.len() - HISTORY_MAX);
            rewrite(&history);
        }
        let bookmarks = BOOKMARKS.load(&data_dir()).and_then(|v| from_value(v).ok()).unwrap_or_default();
        let hidden = HIDDEN.load(&data_dir()).and_then(|v| from_value(v).ok()).unwrap_or_default();
        Self { history, bookmarks, hidden }
    }

    pub fn visit(&mut self, url: &str, title: &str) {
        if !url.starts_with("http") || url.starts_with(crate::pages::ORIGIN) {
            return;
        }
        if self.history.last().is_some_and(|v| v.url == url && v.title == title) {
            return;
        }
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let visit = Visit { time, url: url.to_string(), title: title.to_string() };
        append(&line(&visit));
        // El título suele llegar después de la dirección: se actualiza la misma visita.
        self.history.pop_if(|last| last.url == url);
        self.history.push(visit);
    }

    pub fn forget(&mut self, url: Option<&str>) {
        self.history.retain(|v| url.is_some_and(|u| u != v.url));
        rewrite(&self.history);
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|(u, _)| u == url)
    }

    pub fn toggle_bookmark(&mut self, url: &str, title: &str) {
        if self.is_bookmarked(url) {
            self.bookmarks.retain(|(u, _)| u != url);
        } else {
            self.bookmarks.push((url.to_string(), title.to_string()));
        }
        self.save_bookmarks();
    }

    /// Lo oculto que vale en esta dirección, en el orden en que se ocultó.
    pub fn hidden_in(&self, url: &str) -> Vec<&str> {
        let Some((host, path)) = place(url) else { return Vec::new() };
        let all = self.hidden.get(&host).into_iter().flatten();
        all.filter(|(_, only)| applies(only, &path)).map(|(selector, _)| selector.as_str()).collect()
    }

    /// Con `here`, solo en esta página y no en todo el sitio.
    pub fn hide(&mut self, url: &str, selector: &str, here: bool) {
        let Some((host, path)) = place(url) else { return };
        let entry = (selector.to_string(), if here { path } else { String::new() });
        let list = self.hidden.entry(host).or_default();
        if !list.contains(&entry) {
            list.push(entry);
        }
        self.save_hidden();
    }

    /// Vuelve a mostrar lo último que se ocultó en esta página, o todo.
    pub fn unhide(&mut self, url: &str, all: bool) {
        let Some((host, path)) = place(url) else { return };
        let Some(list) = self.hidden.get_mut(&host) else { return };
        if all {
            list.retain(|(_, only)| !applies(only, &path));
        } else if let Some(last) = list.iter().rposition(|(_, only)| applies(only, &path)) {
            list.remove(last);
        }
        self.hidden.retain(|_, list| !list.is_empty());
        self.save_hidden();
    }

    fn save_hidden(&self) {
        HIDDEN.save(&data_dir(), &json!(self.hidden));
    }

    fn save_bookmarks(&self) {
        BOOKMARKS.save(&data_dir(), &json!(self.bookmarks));
    }

    /// Copia los marcadores de Brave que falten. Solo lee su fichero; no lo modifica.
    pub fn import_brave(&mut self) -> Result<usize, String> {
        let base = std::env::var_os("LOCALAPPDATA").ok_or("falta LOCALAPPDATA")?;
        let path = PathBuf::from(base)
            .join(r"BraveSoftware\Brave-Browser\User Data\Default\Bookmarks");
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let before = self.bookmarks.len();
        for root in data["roots"].as_object().into_iter().flat_map(|r| r.values()) {
            self.import_node(root);
        }
        self.save_bookmarks();
        Ok(self.bookmarks.len() - before)
    }

    fn import_node(&mut self, node: &Value) {
        let url = text(node, "url");
        if url.starts_with("http") && !self.is_bookmarked(&url) {
            self.bookmarks.push((url, text(node, "name")));
        }
        for child in node["children"].as_array().into_iter().flatten() {
            self.import_node(child);
        }
    }

    /// Los sitios con más visitas: dirección y nombre. `search` es el buscador, que no cuenta: ya
    /// está en la barra de direcciones.
    pub fn top(&self, count: usize, search: &str) -> Vec<(&str, &str)> {
        let skip = short(search).map(|(rest, host)| &rest[..host]);
        let mut votes: HashMap<&str, (u32, &str)> = HashMap::new();
        for url in self.history.iter().map(|v| v.url.as_str()) {
            let Some((rest, host)) = short(url).filter(|(rest, host)| skip != Some(&rest[..*host])) else { continue };
            let site = votes.entry(&rest[..host]).or_insert((0, ""));
            *site = (site.0 + 1, &url[..url.len() - rest.len() + host]);
        }
        let mut sites: Vec<_> = votes.into_iter().collect();
        sites.sort_by_key(|(name, (n, _))| (Reverse(*n), *name));
        sites.into_iter().take(count).map(|(name, (_, url))| (url, name)).collect()
    }

    /// Cómo termina lo que se está escribiendo y a qué dirección lleva: primero el sitio y, tras
    /// la barra, la página. Solo con marcadores o direcciones visitadas dos veces o más.
    pub fn complete(&self, typed: &str) -> Option<(String, String)> {
        let start = typed.to_lowercase();
        if start.is_empty() || start.contains(char::is_whitespace) {
            return None;
        }
        let start = start.strip_prefix("www.").unwrap_or(&start);
        let mut votes: HashMap<&str, u32> = HashMap::new();
        let known = self.bookmarks.iter().map(|(u, _)| (u, 2));
        for (url, vote) in known.chain(self.history.iter().map(|v| (&v.url, 1))) {
            let Some((rest, host)) = short(url) else { continue };
            let end = if start.contains('/') { url.len() } else { url.len() - rest.len() + host };
            if rest.get(..start.len()).is_some_and(|r| r.eq_ignore_ascii_case(start)) {
                *votes.entry(&url[..end]).or_default() += vote;
            }
        }
        // A igualdad de visitas, la dirección más corta.
        let best = votes.into_iter().filter(|(_, n)| *n >= 2);
        let (url, _) = best.max_by_key(|(url, n)| (*n, Reverse(url.len()), Reverse(*url)))?;
        let rest = &short(url)?.0[start.len()..];
        Some((format!("{typed}{rest}"), url.to_string()))
    }

    /// Direcciones ya visitadas o guardadas que contienen todas las palabras escritas.
    pub fn suggest(&self, typed: &str) -> Vec<(String, String)> {
        let words: Vec<String> = typed.to_lowercase().split_whitespace().map(str::to_string).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let known = self.bookmarks.iter().map(|(u, t)| (u, t));
        let visited = self.history.iter().rev().map(|v| (&v.url, &v.title));
        let mut found: Vec<(String, String)> = Vec::new();
        for (url, title) in known.chain(visited) {
            let hay = format!("{url} {title}").to_lowercase();
            if words.iter().all(|w| hay.contains(w)) && !found.iter().any(|(u, _)| u == url) {
                found.push((url.clone(), title.clone()));
                if found.len() == 8 {
                    break;
                }
            }
        }
        found
    }
}

/// Servidor y página (la ruta y lo que sigue a `?`) de una web.
fn place(url: &str) -> Option<(String, String)> {
    let url = url::Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    Some((url.host_str()?.to_string(), url[url::Position::BeforePath..url::Position::AfterQuery].to_string()))
}

fn applies(only: &str, path: &str) -> bool {
    only.is_empty() || only == path
}

/// Dirección sin protocolo ni `www.`, y cuánto ocupa su servidor dentro de ella.
fn short(url: &str) -> Option<(&str, usize)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    Some((rest, rest.find(['/', '?', '#']).unwrap_or(rest.len())))
}

pub fn load_session() -> Value {
    SESSION.load(&data_dir()).unwrap_or(Value::Null)
}

pub fn save_session(session: &Value) {
    SESSION.save(&data_dir(), session);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_by_words_without_repeating() {
        let visit = |u: &str, n: &str| Visit { time: 0, url: u.into(), title: n.into() };
        let store = Store {
            history: vec![visit("https://a.test/gatos", "Fotos"), visit("https://b.test/", "Perros"), visit("https://a.test/gatos", "Fotos")],
            bookmarks: vec![("https://c.test/".into(), "Gatos y fotos".into())],
            hidden: HashMap::new(),
        };
        let urls = |t: &str| store.suggest(t).into_iter().map(|s| s.0).collect::<Vec<_>>();
        assert_eq!(urls("fotos GATOS"), ["https://c.test/", "https://a.test/gatos"]);
        assert!(urls("  ").is_empty());
    }

    #[test]
    fn a_broken_line_does_not_hide_the_history() {
        let data = b"{\"t\":1,\"u\":\"https://a.test/\",\"n\":\"A\"}\n{\"t\":2,\"u\":\"\xff\xfe\n{\"t\":3,\"u\":\"https://b.test/\",\"n\":\"B\"}\n{\"t\":4,";
        let urls: Vec<String> = parse_history(data).into_iter().map(|v| v.url).collect();
        assert_eq!(urls, ["https://a.test/", "https://b.test/"]);
    }

    #[test]
    fn completes_known_sites_then_pages() {
        let visit = |u: &str| Visit { time: 0, url: u.into(), title: String::new() };
        let store = Store {
            history: ["https://www.youtube.com/", "https://www.youtube.com/watch?v=Ab", "https://yo.test/", "http://ñu.test/x"]
                .map(visit).into(),
            bookmarks: vec![("http://gatos.test/fotos".into(), String::new())],
            hidden: HashMap::from([("a.test".into(), vec![(".x".into(), String::new()), ("p".into(), "/uno".into())])]),
        };
        let found = |t: &str| store.complete(t);
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(found("Yo"), pair("Youtube.com", "https://www.youtube.com"));
        assert_eq!(found("www.yo"), pair("www.youtube.com", "https://www.youtube.com"));
        assert_eq!(found("gatos.test/f"), pair("gatos.test/fotos", "http://gatos.test/fotos"));
        assert_eq!(store.top(2, "https://gatos.test/?q=%s"), [("https://www.youtube.com", "youtube.com"), ("https://yo.test", "yo.test")]);
        assert_eq!(store.top(9, "https://www.youtube.com/?q=%s")[0].1, "yo.test");
        let hidden = |u: &str| store.hidden_in(u);
        assert_eq!(hidden("https://a.test/uno#z"), [".x", "p"]);
        assert_eq!(hidden("https://a.test/uno?z=1"), [".x"]);
        assert_eq!(hidden("https://a.test/dos"), [".x"], "lo de una página no vale en otra");
        assert!(hidden("https://b.test/uno").is_empty());
        assert_eq!(found("yo."), None, "una sola visita no basta");
        assert_eq!((found(""), found("you tube"), found("n")), (None, None, None));
    }
}
