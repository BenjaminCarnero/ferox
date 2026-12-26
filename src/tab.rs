//! Una página de WebView2 conectada a los escudos. Los eventos se convierten en `Msg` y se
//! atienden después, en el bucle principal: así ninguno se cuela en mitad de otro.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::System::Com::IStream;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{BOOL, HSTRING, Interface, PWSTR, Result, w};
use winit::event_loop::EventLoopProxy;

use crate::pages;
use crate::shields::{PageRules, Shields, Verdict};
use crate::store::Store;
use crate::system::{background, key_down};

pub type TabId = u64;
/// `None` avisa de que hay mensajes en la cola; `Some` trae direcciones de otra ejecución.
pub enum Wake {
    /// Hay mensajes en la cola de `Shared`.
    Queue,
    Open(Vec<String>),
    /// Bajó una extensión de la tienda, o no se pudo.
    Downloaded(String, std::result::Result<(), String>),
    /// Hay una versión nueva de FEROX puesta para el próximo arranque.
    Updated(String),
    /// Terminó la primera preparación de los filtros, bien o mal.
    Filters,
}

pub enum Msg {
    Environment(Result<ICoreWebView2Environment>),
    BarReady(Result<ICoreWebView2Controller>),
    Bar(Value),
    Ready(TabId, Result<ICoreWebView2Controller>),
    /// Una página propia pide algo.
    Page(TabId, Value),
    Title(TabId, String),
    Address(TabId),
    Icon(TabId, String),
    Started(TabId),
    /// Quiso abrir una web y todavía no hay filtros.
    Held(TabId, String),
    /// Terminó de cargar, y con qué error si falló.
    Loaded(TabId, std::result::Result<(), COREWEBVIEW2_WEB_ERROR_STATUS>),
    /// Elegido en el menú de una página.
    OpenLink(TabId, String, Place),
    /// Se pidió la extensión de la página de la tienda que se está viendo.
    Install,
    /// Una extensión se añadió o se quitó, con el error si falló.
    Extensions(Option<String>),
    /// La ventanita de una extensión.
    PopupReady(Result<ICoreWebView2Controller>),
    PopupSize(f64, f64),
    PopupClosed,
    /// El control de volumen: su extensión está cargada, su página está creada y ya admite órdenes.
    VolumeLoaded(Result<()>),
    VolumeReady(Result<ICoreWebView2Controller>),
    VolumeOpen,
    NoVolume(TabId, String),
    /// Se pidió el vídeo flotante y no hay ninguno.
    NoVideo,
    Search(TabId, String),
    /// Elegir algo que ocultar, empezando por un punto de la página (`[x,y]`) o por ninguno (`null`).
    Hide(TabId, String),
    /// Elegido: `selector` y `here`, si solo vale en esa dirección.
    Hidden(TabId, Value),
    /// Volver a mostrar lo último oculto en la página, o todo.
    Unhide(TabId, bool),
    /// Para la página de memoria: cada proceso con las páginas (marcos principales) que aloja.
    Memory(TabId, Vec<(u32, HashSet<u32>)>),
    HideAds(TabId),
    NewWindow(TabId, NewWindow),
    Fullscreen(TabId, bool),
    Key(Shortcut),
    CloseTab(TabId),
    Crashed(TabId),
    EngineDied,
    /// Al salir: las sesiones ya están guardadas, se puede cerrar el motor.
    LoginsKept,
    /// Al salir: el motor terminó de escribir en el disco.
    EngineExited,
    Scroll(TabId, f64),
    Changed,
}

/// Dónde abrir un enlace.
#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    Tab,
    Private,
    Side,
}

pub struct NewWindow {
    pub args: ICoreWebView2NewWindowRequestedEventArgs,
    pub deferral: ICoreWebView2Deferral,
    pub background: bool,
    /// Ventana emergente con tamaño propio (inicios de sesión): la abrió y la espera otra página.
    pub popup: bool,
}

impl NewWindow {
    /// Entrega la página nueva a la que la pidió.
    pub fn accept(self, web: &ICoreWebView2) {
        unsafe {
            let _ = self.args.SetNewWindow(web);
            let _ = self.args.SetHandled(true);
            let _ = self.deferral.Complete();
        }
    }

    pub fn refuse(self) {
        unsafe {
            let _ = self.args.SetHandled(true);
            let _ = self.deferral.Complete();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shortcut {
    NewTab,
    CloseTab,
    Reopen,
    Next,
    Previous,
    /// Ctrl+1 a Ctrl+8; Ctrl+9 va a la última.
    Nth(usize),
    Address,
    Reload,
    Back,
    Forward,
    Bookmark,
    History,
    Fullscreen,
    Private,
    Bookmarks,
    Downloads,
    Memory,
    ClearData,
    /// Cierra y vuelve a abrir, para pasar a la versión nueva.
    Restart,
    Settings,
    Extensions,
    /// Saca el vídeo de la página a una ventana pequeña, siempre visible.
    Float,
    /// Enseña el mando del volumen.
    Volume,
    /// Deja la pestaña a la vista, al lado de las demás.
    Side,
    /// Elegir una parte de la página para no verla más.
    Hide,
    Unhide,
    /// Mueve la pestaña un puesto: izquierda (falso) o derecha.
    Move(bool),
    // Dentro de una página, de estos tres se encarga el motor.
    Find,
    Print,
    /// Acercar (1), alejar (-1) o tamaño normal (0).
    Zoom(i8),
}

/// Sitios donde se han desactivado los escudos.
#[derive(Default)]
pub struct Unprotected {
    pub saved: HashSet<String>,
    /// Donde una pestaña privada los tiene al revés que las demás. Nunca llega al disco.
    pub private: HashSet<String>,
}

impl Unprotected {
    pub fn is_shielded(&self, host: &str, private: bool) -> bool {
        self.saved.contains(host) == (private && self.private.contains(host))
    }
}

/// Lo que comparten todas las páginas.
pub struct Shared {
    /// Vacío mientras se preparan por primera vez: hasta entonces no se abre ninguna web.
    pub shields: OnceCell<std::result::Result<Shields, String>>,
    pub unprotected: RefCell<Unprotected>,
    pub store: RefCell<Store>,
    /// La personalización, ya comprobada por `settings::clean`.
    pub settings: RefCell<Value>,
    /// Bloqueados desde siempre.
    pub blocked: Cell<u64>,
    queue: RefCell<VecDeque<Msg>>,
    proxy: EventLoopProxy<Wake>,
}

impl Shared {
    pub fn new(
        shields: Option<Shields>,
        unprotected: HashSet<String>,
        store: Store,
        proxy: EventLoopProxy<Wake>,
    ) -> Rc<Self> {
        Rc::new(Self {
            shields: shields.map(|s| OnceCell::from(Ok(s))).unwrap_or_default(),
            unprotected: RefCell::new(Unprotected { saved: unprotected, ..Default::default() }),
            store: RefCell::new(store),
            settings: RefCell::new(crate::settings::load()),
            blocked: Cell::new(0),
            queue: RefCell::default(),
            proxy,
        })
    }

    pub fn send(&self, msg: Msg) {
        self.queue.borrow_mut().push_back(msg);
        let _ = self.proxy.send_event(Wake::Queue);
    }

    /// Para avisar desde otro hilo.
    pub fn proxy(&self) -> EventLoopProxy<Wake> {
        self.proxy.clone()
    }

    pub fn next(&self) -> Option<Msg> {
        self.queue.borrow_mut().pop_front()
    }

    pub fn shields_for(&self, page: &PageState) -> Option<&Shields> {
        let url = url::Url::parse(&page.url.borrow()).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let shields = self.shields.get()?.as_ref().ok()?;
        self.unprotected.borrow().is_shielded(url.host_str()?, page.private.get()).then_some(shields)
    }
}

/// Estado de la página actual que usan los eventos inmediatos.
#[derive(Default)]
pub struct PageState {
    /// Dirección principal, fijada al empezar a navegar.
    pub url: RefCell<String>,
    pub blocked: Cell<u32>,
    /// Web que se quiso abrir sin tener aún los filtros.
    held: RefCell<String>,
    private: Cell<bool>,
    rules: RefCell<PageRules>,
    scripts: RefCell<Vec<String>>,
    frames: RefCell<HashSet<String>>,
    /// Clases e ids ya consultados al motor.
    seen: RefCell<HashSet<String>>,
    /// Se ha escrito en la página, o usa micrófono o cámara: no se descarta.
    pub keep: Cell<bool>,
    /// En una llamada, o con permiso para avisar: detenida, se cortaría o no avisaría.
    pub awake: Cell<bool>,
    pub downloads: Cell<u32>,
    /// Cuenta de navegaciones, para retirar scripts registrados tarde para la anterior.
    turn: Cell<u32>,
    /// Lo mismo que se registra, para ponerlo a mano si la página viene de `window.open`.
    late: RefCell<String>,
    /// Página detenida: no ejecuta nada hasta volver a mostrarse.
    pub suspended: Cell<bool>,
    /// Se está viendo, sola o al lado de otra.
    pub visible: Cell<bool>,
    middle_click: Cell<Option<Instant>>,
}

pub struct View {
    pub controller: ICoreWebView2Controller,
    pub web: ICoreWebView2,
    pub environment: ICoreWebView2Environment,
}

/// Qué proceso del motor ha fallado, con los números que usa WebView2.
pub fn process_failure(args: &ICoreWebView2ProcessFailedEventArgs) -> String {
    let (mut kind, mut reason, mut code) = Default::default();
    let _ = unsafe { args.ProcessFailedKind(&mut kind) };
    if let Ok(args) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
        let _ = unsafe { args.Reason(&mut reason) };
        let _ = unsafe { args.ExitCode(&mut code) };
    }
    format!("Falló un proceso del motor: tipo {}, motivo {}, código {code:#x}", kind.0, reason.0)
}

pub fn text(read: impl FnOnce(*mut PWSTR) -> Result<()>) -> String {
    let mut value = PWSTR::null();
    match read(&mut value) {
        Ok(()) if !value.is_null() => take_pwstr(value),
        _ => String::new(),
    }
}

pub fn flag(read: impl FnOnce(*mut BOOL) -> Result<()>) -> bool {
    let mut value = BOOL(0);
    read(&mut value).is_ok() && value.as_bool()
}

/// Avisa de lo que WebView2 no comunica: escritura, clics con el botón central, y si la página
/// usa el micrófono o puede mandar notificaciones con un permiso ya concedido.
const WATCH: &str = "(() => { const say = m => window.chrome?.webview?.postMessage(m);
  if (window.Notification?.permission === 'granted') say('despierta');
  addEventListener('enterpictureinpicture', () => say('despierta'), true);
  const media = window.MediaDevices?.prototype;
  for (const name of media ? ['getUserMedia', 'getDisplayMedia'] : []) media[name] = new Proxy(media[name], {
    apply(call, self, args) { say('despierta'); return Reflect.apply(call, self, args); } });
  addEventListener('input', e => e.isTrusted && say('escrito'), {capture: true, once: true});
  addEventListener('auxclick', e => e.isTrusted && e.button === 1 && say('central'), true);
  const store = location.hostname === 'chromewebstore.google.com' && window.chrome?.webstorePrivate;
  if (store) store.beginInstallWithManifest3 = (_, done) => {
    say('instala'); done?.('user_cancelled'); return Promise.resolve('user_cancelled'); }; })()";

/// Con el vídeo más grande de la página; si ya flota, lo devuelve a su sitio.
const FLOAT: &str = "(async () => {
  if (document.pictureInPictureElement) { await document.exitPictureInPicture(); return true; }
  const size = v => v.offsetWidth * v.offsetHeight;
  const [video] = [...document.querySelectorAll('video')].filter(v => v.videoWidth).sort((a, b) => size(b) - size(a));
  if (!video) return false;
  video.disablePictureInPicture = false;
  await video.requestPictureInPicture();
  return true; })()";

const COLLECT: &str = "(() => { const c = new Set(), i = new Set();
  for (const e of document.querySelectorAll('[class],[id]')) {
    if (e.id) i.add(String(e.id));
    for (const n of e.classList) c.add(n);
  }
  return [[...c], [...i]]; })()";

const HIDE: &str = include_str!("../assets/ocultar.js");

/// Oculta estos selectores y vuelve a mostrar los que ya no estén. La hoja se reconoce por su
/// primera regla, que no afecta a nada.
fn hide_own(selectors: &[&str]) -> String {
    let css: String = selectors.iter().map(|s| format!("{s}{{display:none!important}}\n")).collect();
    format!(
        "(() => {{ let s = document.adoptedStyleSheets.find(s => s.cssRules[0]?.selectorText === 'ferox-oculto'); \
         if (!s) document.adoptedStyleSheets = [...document.adoptedStyleSheets, s = new CSSStyleSheet()]; \
         s.replaceSync('ferox-oculto{{}}' + {}); }})();",
        Value::from(css)
    )
}

fn add_css(css: &str) -> String {
    format!(
        "const s = new CSSStyleSheet(); s.replaceSync({}); \
         document.adoptedStyleSheets = [...document.adoptedStyleSheets, s];",
        Value::from(css)
    )
}

/// Llama a un método de las herramientas de desarrollo del motor.
pub fn devtools(web: &ICoreWebView2, method: &str, params: &Value, then: impl FnOnce(Value) + 'static) {
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |_, json| {
        then(serde_json::from_str(&json).unwrap_or(Value::Null));
        Ok(())
    }));
    let (method, params) = (HSTRING::from(method), HSTRING::from(params.to_string()));
    let _ = unsafe { web.CallDevToolsProtocolMethod(&method, &params, &done) };
}

const KEEP_LOGINS_DAYS: u64 = 90;

/// Orden para que una cookie «de sesión» dure al cerrar. Nada si ya tiene caducidad propia.
fn lasting(cookie: &Value, now: u64) -> Option<Value> {
    if cookie["session"] != true || cookie["partitionKeyOpaque"] == true {
        return None;
    }
    let mut order = cookie.clone();
    let fields = order.as_object_mut()?;
    fields.retain(|name, _| !matches!(name.as_str(), "size" | "session" | "partitionKeyOpaque"));
    let domain = cookie["domain"].as_str()?;
    if !domain.starts_with('.') {
        fields.remove("domain"); // sin dominio, solo vale para ese servidor, como la original
    }
    let scheme = if cookie["secure"] == true { "https" } else { "http" };
    let url = format!("{scheme}://{}{}", domain.trim_start_matches('.'), cookie["path"].as_str()?);
    fields.insert("url".into(), url.into());
    fields.insert("expires".into(), (now + KEEP_LOGINS_DAYS * 24 * 3600).into());
    Some(order)
}

fn only_if(condition: &str, script: &str) -> String {
    format!("(function() {{ if (!({condition})) return;{script}\n}})()")
}

/// Un icono más grande que esto no se enseña.
const ICON_MAX: usize = 256 << 10;

fn read_all(stream: &IStream) -> Option<Vec<u8>> {
    let (mut data, mut block) = (Vec::new(), [0u8; 4096]);
    while data.len() < ICON_MAX {
        let mut count = 0;
        unsafe { stream.Read(block.as_mut_ptr().cast(), block.len() as u32, Some(&mut count)) }.ok().ok()?;
        if count == 0 {
            return Some(data).filter(|d| !d.is_empty());
        }
        data.extend_from_slice(&block[..count as usize]);
    }
    None
}

fn execute(web: &ICoreWebView2, script: &str) {
    let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
    let _ = unsafe { web.ExecuteScript(&HSTRING::from(script), &done) };
}

fn resource_kind(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match context {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "subdocument",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT => "csp_report",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE => "xhr",
        _ => "other",
    }
}

pub fn shortcut(key: u32, ctrl: bool, shift: bool, alt: bool) -> Option<Shortcut> {
    Some(match (key, ctrl, shift, alt) {
        (0x54, true, false, false) => Shortcut::NewTab,
        (0x54, true, true, false) => Shortcut::Reopen,
        (0x57 | 0x73, true, false, false) => Shortcut::CloseTab,
        (0x09, true, false, false) => Shortcut::Next,
        (0x09, true, true, false) => Shortcut::Previous,
        (0x31..=0x39, true, false, false) => Shortcut::Nth((key - 0x30) as usize),
        (0x4C, true, false, false) | (0x44, false, false, true) | (0x75, false, false, false) => {
            Shortcut::Address
        },
        (0x52, true, false, false) | (0x74, _, false, false) => Shortcut::Reload,
        (0x25, false, false, true) => Shortcut::Back,
        (0x27, false, false, true) => Shortcut::Forward,
        (0x44, true, false, false) => Shortcut::Bookmark,
        (0x48, true, false, false) => Shortcut::History,
        (0x4E, true, false, false) => Shortcut::NewTab,
        (0x4E, true, true, false) => Shortcut::Private,
        (0x4F, true, true, false) => Shortcut::Bookmarks,
        (0x4A, true, false, false) => Shortcut::Downloads,
        (0x1B, false, true, false) => Shortcut::Memory,
        (0xBC, true, false, false) => Shortcut::Settings,
        (0x50, false, false, true) => Shortcut::Float,
        (0x4C, false, false, true) => Shortcut::Side,
        (0x2E, true, true, false) => Shortcut::ClearData,
        (0x21, true, false, false) => Shortcut::Previous,
        (0x22, true, false, false) => Shortcut::Next,
        (0x21 | 0x22, true, true, false) => Shortcut::Move(key == 0x22),
        (0x46, true, false, false) => Shortcut::Find,
        (0x50, true, false, false) => Shortcut::Print,
        (0xBB | 0x6B, true, _, false) => Shortcut::Zoom(1),
        (0xBD | 0x6D, true, _, false) => Shortcut::Zoom(-1),
        (0x30 | 0x60, true, false, false) => Shortcut::Zoom(0),
        (0x7A, false, false, false) => Shortcut::Fullscreen,
        _ => return None,
    })
}

/// Atajos del navegador, desde la barra o desde una página.
pub fn watch_keys(shared: &Rc<Shared>, controller: &ICoreWebView2Controller, bar: bool) -> Result<()> {
    let shared = shared.clone();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let (mut kind, mut key) = (COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP, 0);
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
        }
        let down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
        if let Some(found) = shortcut(key, key_down(0x11), key_down(0x10), key_down(0x12))
            && down
            && (bar || !matches!(found, Shortcut::Find | Shortcut::Print | Shortcut::Zoom(_)))
        {
            unsafe { args.SetHandled(true)? };
            shared.send(Msg::Key(found));
        }
        Ok(())
    }));
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut 0) }
}

/// Sirve la barra y no deja que su vista sea otra cosa: para las extensiones es una pestaña más, y
/// podrían llevarla a una web que diera órdenes en su nombre.
pub fn serve_bar(shared: &Rc<Shared>, view: &View) -> Result<()> {
    let (shared, environment) = (shared.clone(), view.environment.clone());
    let only_bar = NavigationStartingEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe { args.SetCancel(text(|out| args.Uri(out)) != pages::BAR) }
    }));
    let serve = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let found = text(|out| unsafe { args.Request()?.Uri(out) }) == pages::BAR;
        let html = if found { pages::bar(&shared.settings.borrow()) } else { String::new() };
        unsafe {
            let stream = SHCreateMemStream(Some(html.as_bytes()));
            let (status, reason) = if found { (200, w!("OK")) } else { (403, w!("Forbidden")) };
            let headers = HSTRING::from(pages::bar_headers());
            args.SetResponse(&environment.CreateWebResourceResponse(stream.as_ref(), status, reason, &headers)?)
        }
    }));
    unsafe {
        view.web.add_NavigationStarting(&only_bar, &mut 0)?;
        let own = HSTRING::from(format!("{}*", pages::ORIGIN));
        view.web.AddWebResourceRequestedFilter(&own, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        view.web.add_WebResourceRequested(&serve, &mut 0)?;
    }
    view.navigate(pages::BAR);
    Ok(())
}

/// Al pasar a esta vista se cierra la ventanita de extensión que hubiera. No vale mirar cuándo
/// pierde ella el foco: también lo pierde al cargar.
pub fn dismiss_popup(shared: &Rc<Shared>, controller: &ICoreWebView2Controller) -> Result<()> {
    let shared = shared.clone();
    let handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
        shared.send(Msg::PopupClosed);
        Ok(())
    }));
    unsafe { controller.add_GotFocus(&handler, &mut 0) }
}

/// Lo que abra una vista que no es una pestaña (la barra o una extensión) va a una pestaña: sin
/// esto WebView2 crea una ventana suelta que sigue viva al cerrar FEROX.
pub fn open_in_tabs(shared: &Rc<Shared>, web: &ICoreWebView2) -> Result<()> {
    let shared = shared.clone();
    let handler = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let deferral = unsafe { args.GetDeferral()? };
        shared.send(Msg::NewWindow(0, NewWindow { args, deferral, background: false, popup: false }));
        Ok(())
    }));
    unsafe { web.add_NewWindowRequested(&handler, &mut 0) }
}

/// Prepara estilos y scriptlets del documento que empieza. Se registran antes de que llegue la
/// respuesta de la red, así que van por delante de los scripts de la página.
fn inject(shared: &Shared, page: &Rc<PageState>, web: &ICoreWebView2, url: &str, main: bool) {
    let rules = shared.shields_for(page).map(|s| s.page_rules(url)).unwrap_or_default();
    let store = shared.store.borrow();
    let own = if main { store.hidden_in(url) } else { Vec::new() };
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string));
    // La hoja de estilos, aunque esté vacía, marca que los escudos ya están puestos.
    let mut body = format!("{}\n{{ {} }}", rules.script, add_css(&rules.css));
    if !own.is_empty() {
        body += &hide_own(&own);
    }
    let empty = rules.script.is_empty() && rules.css.is_empty() && own.is_empty();
    if main {
        page.rules.replace(PageRules { css: String::new(), script: String::new(), ..rules });
    }
    let Some(host) = host.filter(|_| !empty) else { return };
    let here = format!("location.hostname === {}", Value::from(host));
    let script = only_if(&here, &body);
    // Una página abierta con `window.open` hacia el mismo sitio reutiliza la ventana vacía, y
    // Chromium no lanza en ella los scripts registrados.
    if main && text(|out| unsafe { web.Source(out) }) == "about:blank" {
        let late = only_if(&format!("{here} && !document.adoptedStyleSheets.length"), &body);
        execute(web, &late);
        page.late.replace(late); // por si se ejecutó antes de que llegara el documento
    } else if !own.is_empty() {
        // Al recargar, una web muy rápida puede llegar antes que el script registrado.
        page.late.replace(only_if(&here, &hide_own(&own)));
    }
    let (page, registered, turn) = (page.clone(), web.clone(), page.turn.get());
    let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |result, id| {
            if result.is_ok() && page.turn.get() == turn {
                page.scripts.borrow_mut().push(id);
            } else if result.is_ok() {
                let id = HSTRING::from(id);
                let _ = unsafe { registered.RemoveScriptToExecuteOnDocumentCreated(&id) };
            }
            Ok(())
        },
    ));
    let _ = unsafe { web.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &done) };
}

struct OnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(run) = self.0.take() {
            run();
        }
    }
}

/// Pregunta al motor qué páginas aloja cada proceso.
pub fn processes(
    environment: &ICoreWebView2Environment,
    then: impl FnOnce(Vec<(u32, HashSet<u32>)>) + 'static,
) -> Result<()> {
    let done = GetProcessExtendedInfosCompletedHandler::create(Box::new(move |result, found| {
        result?;
        let Some(found) = found else { return Ok(()) };
        let (mut count, mut list) = (0, Vec::new());
        unsafe {
            found.Count(&mut count)?;
            for i in 0..count {
                let process = found.GetValueAtIndex(i)?;
                let mut id = 0;
                process.ProcessInfo()?.ProcessId(&mut id)?;
                let mut pages = HashSet::new();
                let frames = process.AssociatedFrameInfos()?.GetIterator()?;
                while flag(|out| frames.HasCurrent(out)) {
                    // Un marco cuenta para la página que lo contiene.
                    let mut frame = frames.GetCurrent()?.cast::<ICoreWebView2FrameInfo2>()?;
                    while let Ok(parent) = frame.ParentFrameInfo() {
                        frame = parent.cast()?;
                    }
                    let mut page = 0;
                    frame.FrameId(&mut page)?;
                    pages.insert(page);
                    frames.MoveNext(&mut BOOL(0))?;
                }
                list.push((id as u32, pages));
            }
        }
        then(list);
        Ok(())
    }));
    unsafe { environment.cast::<ICoreWebView2Environment13>()?.GetProcessExtendedInfos(&done) }
}

/// Añade al menú de la página lo que se espera de un navegador. `hideable`: es una web, y tiene
/// ya tantas cosas ocultas.
fn extend_menu(
    id: TabId,
    shared: &Rc<Shared>,
    hideable: Option<usize>,
    environment: &ICoreWebView2Environment,
    args: &ICoreWebView2ContextMenuRequestedEventArgs,
) -> Result<()> {
    unsafe {
        let (items, target) = (args.MenuItems()?, args.ContextMenuTarget()?);
        let at = Cell::new(0);
        let add = |label: &str, msg: fn(TabId, String) -> Msg, value: &str| -> Result<()> {
            let item = environment.cast::<ICoreWebView2Environment9>()?.CreateContextMenuItem(
                &HSTRING::from(label.replace('&', "&&")),
                None,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
            )?;
            let (shared, value) = (shared.clone(), value.to_string());
            item.add_CustomItemSelected(
                &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                    shared.send(msg(id, value.clone()));
                    Ok(())
                })),
                &mut 0,
            )?;
            items.InsertValueAtIndex(at.replace(at.get() + 1), &item)
        };
        let link = text(|out| target.LinkUri(out));
        if link.starts_with("http") {
            let mut count = 0;
            items.Count(&mut count)?;
            for i in (0..count).rev() {
                if text(|out| items.GetValueAtIndex(i)?.Name(out)) == "openLinkInNewWindow" {
                    items.RemoveValueAtIndex(i)?;
                }
            }
            add("Abrir enlace en una pestaña nueva", |id, url| Msg::OpenLink(id, url, Place::Tab), &link)?;
            add("Abrir enlace al lado", |id, url| Msg::OpenLink(id, url, Place::Side), &link)?;
            add("Abrir enlace en una pestaña privada", |id, url| Msg::OpenLink(id, url, Place::Private), &link)?;
        }
        let selection = text(|out| target.SelectionText(out));
        let selection = selection.trim();
        if !selection.is_empty() {
            let mut short: String = selection.chars().take(30).collect();
            if short.len() < selection.len() {
                short.push('…');
            }
            add(&format!("Buscar «{short}»"), Msg::Search, selection)?;
        }
        if let Some(hidden) = hideable {
            let (mut point, mut count) = (Default::default(), 0);
            args.Location(&mut point)?;
            items.Count(&mut count)?;
            at.set(count);
            add("Ocultar esto…", Msg::Hide, &json!([point.x, point.y]).to_string())?;
            if hidden > 0 {
                add("Volver a mostrar lo último oculto", |id, _| Msg::Unhide(id, false), "")?;
            }
            if hidden > 1 {
                add(&format!("Volver a mostrar todo lo oculto ({hidden})"), |id, _| Msg::Unhide(id, true), "")?;
            }
        }
        Ok(())
    }
}

/// Color que se ve mientras una página no ha pintado el suyo.
pub fn set_canvas(controller: &ICoreWebView2Controller, [r, g, b]: [u8; 3]) {
    let color = COREWEBVIEW2_COLOR { A: 255, R: r, G: g, B: b };
    let _ = controller
        .cast::<ICoreWebView2Controller2>()
        .and_then(|c| unsafe { c.SetDefaultBackgroundColor(color) });
}

impl View {
    pub fn new(environment: ICoreWebView2Environment, controller: ICoreWebView2Controller) -> Result<Self> {
        let web = unsafe { controller.CoreWebView2()? };
        set_canvas(&controller, background()); // sin esto, destello blanco en el tema oscuro
        Ok(Self { controller, web, environment })
    }

    pub fn run(&self, script: &str) {
        execute(&self.web, script);
    }

    pub fn eval(&self, script: &str, then: impl FnOnce(Value) + 'static) {
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            if result.is_ok() {
                then(serde_json::from_str(&json).unwrap_or(Value::Null));
            }
            Ok(())
        }));
        let _ = unsafe { self.web.ExecuteScript(&HSTRING::from(script), &done) };
    }

    pub fn navigate(&self, url: &str) {
        let _ = unsafe { self.web.Navigate(&HSTRING::from(url)) };
    }

    /// Prepara la vista como ventanita de una extensión y la abre.
    pub fn connect_popup(&self, shared: &Rc<Shared>, script: &str, url: &str) -> Result<()> {
        open_in_tabs(shared, &self.web)?;
        watch_keys(shared, &self.controller, true)?;
        let (sizes, close) = (shared.clone(), shared.clone());
        let (web, url) = (self.web.clone(), HSTRING::from(url));
        unsafe {
            self.web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let message: Value =
                        serde_json::from_str(&text(|out| args.WebMessageAsJson(out))).unwrap_or(Value::Null);
                    if let (Some(width), Some(height)) = (message["ancho"].as_f64(), message["alto"].as_f64()) {
                        sizes.send(Msg::PopupSize(width, height));
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            self.web.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    close.send(Msg::PopupClosed);
                    Ok(())
                })),
                &mut 0,
            )?;
            // Se navega cuando el guion ya está puesto: tiene que ir antes que los de la extensión.
            let ready = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, _| {
                web.Navigate(&url)
            }));
            self.web.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &ready)
        }
    }

    /// Conserva las cookies «de sesión», que el motor tira al cerrar: como FEROX vuelve a abrir
    /// las pestañas, las webs deben seguir con la sesión iniciada (lo mismo hace Chrome).
    pub fn keep_logins(&self, then: impl FnOnce() + 'static) {
        let web = self.web.clone();
        devtools(&self.web, "Network.getAllCookies", &json!({}), move |found| {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            // `then` se llama al soltarse la última copia, o sea, tras la última respuesta.
            let last = Rc::new(OnDrop(Some(then)));
            for order in found["cookies"].as_array().into_iter().flatten().filter_map(|c| lasting(c, now)) {
                let last = last.clone();
                devtools(&web, "Network.setCookie", &order, move |_| drop(last));
            }
        });
    }

    pub fn suspend(&self, page: &Rc<PageState>) {
        let page = page.clone();
        let done = TrySuspendCompletedHandler::create(Box::new(move |_, suspended| {
            page.suspended.set(suspended);
            Ok(())
        }));
        let _ = self.web.cast::<ICoreWebView2_3>().and_then(|web| unsafe { web.TrySuspend(&done) });
    }

    pub fn is_playing(&self) -> bool {
        self.web
            .cast::<ICoreWebView2_8>()
            .is_ok_and(|web| flag(|out| unsafe { web.IsDocumentPlayingAudio(out) }))
    }

    pub fn is_muted(&self) -> bool {
        self.web.cast::<ICoreWebView2_8>().is_ok_and(|web| flag(|out| unsafe { web.IsMuted(out) }))
    }

    pub fn toggle_mute(&self) {
        let muted = self.is_muted();
        let _ = self.web.cast::<ICoreWebView2_8>().and_then(|web| unsafe { web.SetIsMuted(!muted) });
    }

    /// Identifica la página en la lista de `processes`.
    pub fn frame_id(&self) -> u32 {
        let mut id = 0;
        let _ = self.web.cast::<ICoreWebView2_20>().and_then(|web| unsafe { web.FrameId(&mut id) });
        id
    }

    /// Claro u oscuro, también para las webs. Vale para todas las páginas del mismo perfil.
    pub fn set_mode(&self, mode: &str) {
        let scheme = match mode {
            "claro" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            "oscuro" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
            _ => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
        };
        let _ = self
            .web
            .cast::<ICoreWebView2_13>()
            .and_then(|web| unsafe { web.Profile()?.SetPreferredColorScheme(scheme) });
    }

    pub fn float_video(&self, shared: &Rc<Shared>) {
        let shared = shared.clone();
        // Las webs solo pueden hacerlo tras un gesto de la persona, y lo hubo: el botón.
        let order = json!({"expression": FLOAT, "userGesture": true, "awaitPromise": true, "returnByValue": true});
        devtools(&self.web, "Runtime.evaluate", &order, move |answer| {
            if answer["result"]["value"] != true {
                shared.send(Msg::NoVideo);
            }
        });
    }

    /// Deja elegir en la página qué ocultar, empezando por lo que haya en `point`.
    pub fn choose_hidden(&self, id: TabId, shared: &Rc<Shared>, point: &str, private: bool) {
        let shared = shared.clone();
        let mut zoom = 1.0; // el menú da el punto sin contar el zoom de la página
        let _ = unsafe { self.controller.ZoomFactor(&mut zoom) };
        let script = format!("({HIDE})({point}, {zoom}, {private})");
        let order = json!({"expression": script, "awaitPromise": true, "returnByValue": true});
        devtools(&self.web, "Runtime.evaluate", &order, move |answer| {
            let chosen = &answer["result"]["value"];
            if chosen["selector"].is_string() {
                shared.send(Msg::Hidden(id, chosen.clone()));
            }
        });
    }

    pub fn hide_once(&self, selector: &str) {
        self.run(&format!("{{ {} }}", add_css(&format!("{selector}{{display:none!important}}"))));
    }

    pub fn hide_own(&self, selectors: &[&str]) {
        self.run(&hide_own(selectors));
    }

    pub fn find(&self) -> Result<()> {
        let done = FindStartCompletedHandler::create(Box::new(|_| Ok(())));
        unsafe {
            let options = self.environment.cast::<ICoreWebView2Environment15>()?.CreateFindOptions()?;
            self.web.cast::<ICoreWebView2_28>()?.Find()?.Start(&options, &done)
        }
    }

    pub fn print(&self) -> Result<()> {
        let web = self.web.cast::<ICoreWebView2_16>()?;
        unsafe { web.ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER) }
    }

    pub fn zoom(&self, step: i8) -> Result<()> {
        let mut factor = 1.0;
        unsafe {
            if step != 0 {
                self.controller.ZoomFactor(&mut factor)?;
                factor = (factor * 1.1f64.powi(step.into())).clamp(0.25, 5.0);
            }
            self.controller.SetZoomFactor(factor)
        }
    }

    /// Oculta los huecos genéricos que correspondan a las clases e ids nuevos de la página.
    pub fn hide_ads(&self, shared: &Rc<Shared>, page: &Rc<PageState>) {
        if page.rules.borrow().generichide || shared.shields_for(page).is_none() {
            return;
        }
        let (shared, page, web) = (shared.clone(), page.clone(), self.web.clone());
        self.eval(COLLECT, move |names| {
            let Some(shields) = shared.shields_for(&page) else { return };
            let fresh = |kind: usize, mark: char| -> Vec<String> {
                let mut seen = page.seen.borrow_mut();
                names[kind]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_str())
                    .filter(|n| seen.insert(format!("{mark}{n}")))
                    .map(str::to_string)
                    .collect()
            };
            let (classes, ids) = (fresh(0, '.'), fresh(1, '#'));
            let rules = page.rules.borrow();
            let found = shields.generic_selectors(&classes, &ids, &rules.exceptions);
            if !found.is_empty() {
                let css: String =
                    found.iter().map(|s| format!("{s}{{display:none!important}}\n")).collect();
                execute(&web, &format!("(() => {{ {} }})()", add_css(&css)));
            }
        });
    }

    /// Conecta todos los eventos de una pestaña.
    pub fn connect(&self, id: TabId, shared: &Rc<Shared>, page: &Rc<PageState>, private: bool) -> Result<()> {
        let web = &self.web;
        page.private.set(private);
        let token = &mut 0i64;
        watch_keys(shared, &self.controller, false)?;
        unsafe {
            if let Ok(settings) = web.Settings()?.cast::<ICoreWebView2Settings4>() {
                settings.SetIsPasswordAutosaveEnabled(!private)?;
                settings.SetIsGeneralAutofillEnabled(!private)?;
            }
            let ignore =
                AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
            web.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(WATCH), &ignore)?;

            let (s, p) = (shared.clone(), page.clone());
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |web, args| {
                    let (Some(web), Some(args)) = (web, args) else { return Ok(()) };
                    let url = text(|out| args.Uri(out));
                    if s.shields.get().is_none() && url.starts_with("http") {
                        p.url.replace(url.clone());
                        p.held.replace(url);
                        return args.SetCancel(true);
                    }
                    p.turn.set(p.turn.get() + 1);
                    for script in p.scripts.take() {
                        let _ = web.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(script));
                    }
                    p.frames.borrow_mut().clear();
                    p.seen.borrow_mut().clear();
                    p.rules.take();
                    p.late.take();
                    p.blocked.set(0);
                    p.url.replace(url.clone());
                    inject(&s, &p, &web, &url, true);
                    s.send(Msg::Started(id));
                    Ok(())
                })),
                token,
            )?;

            let (p, controller) = (page.clone(), self.controller.clone());
            web.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |web, _| {
                    // Las webs sin fondo propio cuentan con que sea blanco.
                    let own = p.url.borrow().starts_with(pages::ORIGIN);
                    // Aquí y no al empezar a navegar: una descarga no cambia de página.
                    p.keep.set(false);
                    p.awake.set(false);
                    set_canvas(&controller, if own { background() } else { [255; 3] });
                    let late = p.late.take();
                    if let Some(web) = web.filter(|_| !late.is_empty()) {
                        execute(&web, &late);
                    }
                    Ok(())
                })),
                token,
            )?;

            let (s, p) = (shared.clone(), page.clone());
            web.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |web, args| {
                    let (Some(web), Some(args)) = (web, args) else { return Ok(()) };
                    let url = text(|out| args.Uri(out));
                    if url.starts_with("http") && p.frames.borrow_mut().insert(url.clone()) {
                        inject(&s, &p, &web, &url, false);
                    }
                    Ok(())
                })),
                token,
            )?;

            // `*_SOURCE_KINDS_DOCUMENT` incluye los marcos de otros sitios, donde va la publicidad.
            web.cast::<ICoreWebView2_22>()?.AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
            )?;
            let (s, p, environment) = (shared.clone(), page.clone(), self.environment.clone());
            web.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let request = args.Request()?;
                    let url = text(|out| request.Uri(out));
                    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                    args.ResourceContext(&mut context)?;
                    let top = p.url.borrow();
                    let respond = |body: &[u8], status, reason, headers: &str| {
                        let stream = SHCreateMemStream(Some(body));
                        environment
                            .CreateWebResourceResponse(
                                stream.as_ref(),
                                status,
                                reason,
                                &HSTRING::from(headers),
                            )
                            .and_then(|response| args.SetResponse(&response))
                    };
                    let is_main =
                        context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
                            && Some(url.as_str()) == top.split('#').next();
                    if url.starts_with(pages::ORIGIN) {
                        if !is_main {
                            return respond(b"", 403, w!("Forbidden"), "");
                        }
                        let html = pages::render(&url, &s.store.borrow(), s.blocked.get(), &s.settings.borrow());
                        return respond(html.as_bytes(), 200, w!("OK"), pages::HEADERS);
                    }
                    if is_main {
                        // Aunque se cancele la navegación, la petición saldría igual.
                        if !p.held.borrow().is_empty() {
                            return respond(b"", 204, w!("No Content"), "");
                        }
                        return Ok(());
                    }
                    let Some(shields) = s.shields_for(&p) else { return Ok(()) };
                    let method = text(|out| request.Method(out));
                    let verdict = shields.check(&url, &top, resource_kind(context), &method);
                    let (body, status, mime) = match &verdict {
                        Verdict::Allow => return Ok(()),
                        Verdict::Block => (&[][..], 403, "text/plain"),
                        Verdict::Replace(mime, body) => (&body[..], 200, mime.as_str()),
                    };
                    p.blocked.set(p.blocked.get() + 1);
                    s.blocked.set(s.blocked.get() + 1);
                    s.send(Msg::Changed);
                    let reason = if status == 200 { w!("OK") } else { w!("Blocked") };
                    let headers =
                        format!("Content-Type: {mime}\r\nAccess-Control-Allow-Origin: *");
                    respond(body, status, reason, &headers)
                })),
                token,
            )?;

            let s = shared.clone();
            web.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web {
                        s.send(Msg::Title(id, text(|out| web.DocumentTitle(out))));
                    }
                    Ok(())
                })),
                token,
            )?;

            let (s, p) = (shared.clone(), page.clone());
            web.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web {
                        p.url.replace(text(|out| web.Source(out)));
                        s.send(Msg::Address(id));
                    }
                    Ok(())
                })),
                token,
            )?;

            let s = shared.clone();
            web.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                    s.send(Msg::Changed);
                    Ok(())
                })),
                token,
            )?;

            let s = shared.clone();
            web.cast::<ICoreWebView2_2>()?.add_DOMContentLoaded(
                &DOMContentLoadedEventHandler::create(Box::new(move |_, _| {
                    s.send(Msg::HideAds(id));
                    Ok(())
                })),
                token,
            )?;

            let (s, p) = (shared.clone(), page.clone());
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |web, args| {
                    let (Some(web), Some(args)) = (web, args) else { return Ok(()) };
                    // Y no antes: al cerrar la vista a medias, el motor deja salir la petición.
                    let held = p.held.take();
                    if !held.is_empty() {
                        s.send(Msg::Held(id, held));
                        return Ok(());
                    }
                    // Una descarga o un fallo no cambian de página: vuelve a contar la anterior.
                    p.url.replace(text(|out| web.Source(out)));
                    let mut error = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    args.WebErrorStatus(&mut error)?;
                    let ok = flag(|out| args.IsSuccess(out));
                    s.send(Msg::Loaded(id, if ok { Ok(()) } else { Err(error) }));
                    Ok(())
                })),
                token,
            )?;

            let (s, p) = (shared.clone(), page.clone());
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    if !flag(|out| args.IsUserInitiated(out)) {
                        return args.SetHandled(true); // ventana emergente no pedida
                    }
                    let features = args.WindowFeatures()?;
                    let middle =
                        p.middle_click.take().is_some_and(|at| at.elapsed().as_millis() < 1500);
                    let deferral = args.GetDeferral()?;
                    let popup = flag(|out| features.HasSize(out));
                    let background = middle || (key_down(0x11) && !key_down(0x10));
                    s.send(Msg::NewWindow(id, NewWindow { args, deferral, background, popup }));
                    Ok(())
                })),
                token,
            )?;

            let s = shared.clone();
            web.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    s.send(Msg::CloseTab(id));
                    Ok(())
                })),
                token,
            )?;

            let s = shared.clone();
            web.add_ContainsFullScreenElementChanged(
                &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web {
                        let on = flag(|out| web.ContainsFullScreenElement(out));
                        s.send(Msg::Fullscreen(id, on));
                    }
                    Ok(())
                })),
                token,
            )?;

            let p = page.clone();
            web.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION;
                    args.PermissionKind(&mut kind)?;
                    if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE
                        || kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA
                    {
                        p.keep.set(true);
                        p.awake.set(true);
                    }
                    Ok(()) // la pregunta la muestra WebView2
                })),
                token,
            )?;

            let (s, p) = (shared.clone(), page.clone());
            web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let message: Value =
                        serde_json::from_str(&text(|out| args.WebMessageAsJson(out)))
                            .unwrap_or(Value::Null);
                    match message.as_str() {
                        Some("escrito") => p.keep.set(true),
                        Some("despierta") => p.awake.set(true),
                        Some("central") => p.middle_click.set(Some(Instant::now())),
                        // El botón «Añadir a Chrome» de la tienda. Que lo diga otra web no sirve
                        // de nada: se mira la dirección de la pestaña y se pregunta antes.
                        Some("instala") => s.send(Msg::Install),
                        // Las órdenes solo se aceptan de las páginas propias.
                        _ if text(|out| args.Source(out)).starts_with(pages::ORIGIN) => {
                            s.send(Msg::Page(id, message));
                        },
                        _ => {},
                    }
                    Ok(())
                })),
                token,
            )?;

            let p = page.clone();
            web.cast::<ICoreWebView2_4>()?.add_FrameCreated(
                &FrameCreatedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let p = p.clone();
                    args.Frame()?.cast::<ICoreWebView2Frame2>()?.add_WebMessageReceived(
                        &FrameWebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                            let message =
                                args.map(|a| text(|out| a.TryGetWebMessageAsString(out)));
                            match message.as_deref() {
                                Some("escrito") => p.keep.set(true),
                                Some("despierta") => p.awake.set(true),
                                Some("central") => p.middle_click.set(Some(Instant::now())),
                                _ => {},
                            }
                            Ok(())
                        })),
                        &mut 0,
                    )
                })),
                token,
            )?;

            let p = page.clone();
            web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    p.downloads.set(p.downloads.get() + 1);
                    let p = p.clone();
                    let running = Cell::new(true);
                    args.DownloadOperation()?.add_StateChanged(
                        &StateChangedEventHandler::create(Box::new(move |operation, _| {
                            let mut state = COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
                            if let Some(operation) = operation {
                                operation.State(&mut state)?;
                            }
                            if state != COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS
                                && running.replace(false)
                            {
                                p.downloads.set(p.downloads.get() - 1);
                            }
                            Ok(())
                        })),
                        &mut 0,
                    )
                })),
                token,
            )?;

            let (s, p, environment) = (shared.clone(), page.clone(), self.environment.clone());
            web.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                    let url = p.url.borrow();
                    let web = url.starts_with("http");
                    let hideable = web.then(|| s.store.borrow().hidden_in(&url).len());
                    args.map_or(Ok(()), |args| extend_menu(id, &s, hideable, &environment, &args))
                })),
                token,
            )?;

            let s = shared.clone();
            web.cast::<ICoreWebView2_8>()?.add_IsDocumentPlayingAudioChanged(
                &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |_, _| {
                    s.send(Msg::Changed);
                    Ok(())
                })),
                token,
            )?;

            let s = shared.clone();
            web.cast::<ICoreWebView2_15>()?.add_FaviconChanged(
                &FaviconChangedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web {
                        let icon = web.cast::<ICoreWebView2_15>()?;
                        let url = text(|out| icon.FaviconUri(out));
                        if !private || url.is_empty() {
                            s.send(Msg::Icon(id, url));
                            return Ok(());
                        }
                        // La barra es del perfil normal: si la pidiera ella, iría con sus cookies y
                        // quedaría en su caché. Se le da la imagen que ya bajó la pestaña.
                        let s = s.clone();
                        let done = GetFaviconCompletedHandler::create(Box::new(move |result, image| {
                            let image = result.ok().and(image).and_then(|i| read_all(&i));
                            s.send(Msg::Icon(id, image.map_or(String::new(), |i| {
                                format!("data:image/png;base64,{}", BASE64_STANDARD.encode(i))
                            })));
                            Ok(())
                        }));
                        icon.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &done)?;
                    }
                    Ok(())
                })),
                token,
            )?;

            let s = shared.clone();
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED;
                    args.ProcessFailedKind(&mut kind)?;
                    // Los que son del motor entero los anota la barra; una vez basta.
                    if !private && matches!(kind, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED)
                    {
                        crate::log::error(&process_failure(&args));
                    }
                    match kind {
                        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                            s.send(Msg::EngineDied);
                        },
                        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                            s.send(Msg::Crashed(id));
                        },
                        _ => {}, // los demás procesos los repone WebView2
                    }
                    Ok(())
                })),
                token,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cookies_become_lasting() {
        let cookie = |domain: &str, session: bool| {
            json!({"name": "a", "value": "1", "domain": domain, "path": "/x", "expires": -1, "size": 2,
                "httpOnly": true, "secure": true, "session": session, "sameSite": "Lax"})
        };
        assert_eq!(lasting(&cookie("a.test", false), 0), None);
        let own = lasting(&cookie("a.test", true), 100).unwrap();
        assert_eq!(own, json!({"name": "a", "value": "1", "path": "/x", "expires": 100 + 90 * 86400,
            "httpOnly": true, "secure": true, "sameSite": "Lax", "url": "https://a.test/x"}));
        let shared = lasting(&cookie(".a.test", true), 0).unwrap();
        assert_eq!((&shared["domain"], &shared["url"]), (&json!(".a.test"), &json!("https://a.test/x")));
    }

    #[test]
    fn private_tabs_keep_their_own_exceptions() {
        let set = |host: &str| HashSet::from([host.to_string()]);
        let sites = Unprotected { saved: set("sin.test"), private: set("a.test") };
        assert!(sites.is_shielded("a.test", false) && !sites.is_shielded("a.test", true));
        assert!(!sites.is_shielded("sin.test", false) && !sites.is_shielded("sin.test", true));
        let back = Unprotected { saved: set("sin.test"), private: set("sin.test") };
        assert!(!back.is_shielded("sin.test", false) && back.is_shielded("sin.test", true));
    }

    #[test]
    fn altgr_is_not_a_shortcut() {
        assert_eq!(shortcut(0x54, true, false, false), Some(Shortcut::NewTab));
        assert_eq!(shortcut(0x39, true, false, false), Some(Shortcut::Nth(9)));
        // AltGr llega como Ctrl+Alt y sirve para escribir @, #, €.
        assert_eq!(shortcut(0x32, true, false, true), None);
        assert_eq!(shortcut(0x54, false, false, false), None);
        assert_eq!(shortcut(0x1B, true, true, false), None, "Ctrl+Mayús+Esc es de Windows");
        assert_eq!(shortcut(0x4E, true, true, false), Some(Shortcut::Private));
    }
}
