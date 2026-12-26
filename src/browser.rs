//! La ventana, las pestañas y las órdenes de la barra.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use url::{Host, Url, form_urlencoded};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{HWND, RECT};
use windows::core::{HSTRING, Interface, PCWSTR, Result};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::platform::windows::IconExtWindows;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{CursorIcon, Fullscreen, Icon, ResizeDirection, Theme, Window, WindowId};

use crate::{disk, extensions, log, pages, settings, volume};
use crate::shields::{Shields, data_dir};
use crate::store::{Store, load_session, save_session};
use crate::system;
use crate::tab::{Msg, NewWindow, PageState, Place, Shared, Shortcut, TabId, View, Wake, dismiss_popup, flag, open_in_tabs, process_failure, processes, serve_bar, set_canvas, text,
    watch_keys,
};

/// Separación entre dos páginas a la vista: de ahí se arrastra para repartir el ancho.
const GAP: f64 = 6.0;
const SIDE_MIN: f64 = 280.0;
/// Mientras una extensión no dice cuánto ocupa.
const POPUP_SIZE: (f64, f64) = (380.0, 480.0);
const TICK: Duration = Duration::from_secs(5);
/// Lo más que se espera al motor al salir.
const QUIT_LIMIT: Duration = Duration::from_secs(5);

struct Tab {
    id: TabId,
    url: String,
    title: String,
    icon: String,
    loading: bool,
    /// Sin página cargada: no gasta memoria hasta que se abre.
    view: Option<View>,
    creating: bool,
    state: Rc<PageState>,
    /// La página que pidió abrir esta pestaña y espera respuesta.
    pending: Option<NewWindow>,
    /// Emergente ligada a otra página (inicio de sesión): descargarla rompería a las dos.
    popup: bool,
    /// La pestaña desde la que se abrió: al cerrar esta se vuelve a ella.
    opener: Option<TabId>,
    scroll: f64,
    restore_scroll: bool,
    hidden_since: Instant,
    crashed: Option<Instant>,
    /// Lo escrito sin `https://`, que se supuso: si falla, `after_failure` dice qué hacer.
    guess: Option<String>,
    /// No deja historial ni sesión guardada, y sus cookies se borran al cerrar la última.
    private: bool,
    /// Volumen en tanto por ciento: 100 es el de la página.
    volume: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Mixing {
    Off,
    Opening,
    Open,
}

pub struct App {
    shared: Rc<Shared>,
    /// Direcciones recibidas al arrancar.
    urls: Vec<String>,
    window: Option<Window>,
    environment: Option<ICoreWebView2Environment>,
    engine_started: Instant,
    bar: Option<View>,
    bar_ready: bool,
    bar_state: String,
    tabs: Vec<Tab>,
    active: TabId,
    /// La que se ve: sigue siendo la anterior hasta que la activa tiene página que enseñar.
    shown: TabId,
    /// La que se deja a la vista al lado de la activa, y su ancho.
    side: Option<TabId>,
    side_width: f64,
    /// Se está arrastrando la separación.
    resizing: bool,
    extensions: Vec<Value>,
    /// Página oculta que cambia el volumen de las pestañas; solo mientras hace falta.
    mixer: Option<View>,
    mixing: Mixing,
    /// La que se está bajando de la tienda.
    downloading: Option<String>,
    /// Versión de FEROX que se usará al volver a abrir.
    updated: Option<String>,
    /// Ventanita de una extensión: la vista, cuando está lista, su página y su tamaño.
    popup: Option<View>,
    popup_url: String,
    popup_size: (f64, f64),
    popup_since: Instant,
    /// Los ajustes tal como están en el disco.
    saved_settings: Value,
    last_id: TabId,
    closed: Vec<(String, String)>,
    page_fullscreen: bool,
    /// Al terminar de crear la pestaña activa, escribir en la barra en vez de en la página.
    focus_address: bool,
    ad_checks: Vec<(Instant, TabId)>,
    next_tick: Instant,
    /// Duración de un "minuto" de inactividad; las pruebas la acortan.
    minute: f64,
    unprotected_file: SiteList,
    awake: SiteList,
    session: Value,
    /// Saliendo: hasta cuándo se espera a que el motor termine de guardar.
    quitting: Option<Instant>,
    /// Proceso del motor, al cerrarlo.
    engine_id: u32,
    /// Pidieron abrir FEROX mientras se cerraba.
    pub reopen: Option<Vec<String>>,
    next_keep: Instant,
}

/// Lista de sitios guardada en un fichero, uno por línea.
struct SiteList {
    name: &'static str,
    sites: HashSet<String>,
}

impl SiteList {
    fn load(name: &'static str) -> Self {
        let data = disk::read(&data_dir().join(name)).unwrap_or_default();
        let text = String::from_utf8_lossy(&data);
        Self { name, sites: text.lines().filter(|l| !l.is_empty()).map(str::to_string).collect() }
    }

    fn toggle(&mut self, host: &str) {
        if !self.sites.remove(host) {
            self.sites.insert(host.to_string());
        }
        let mut lines: Vec<&str> = self.sites.iter().map(String::as_str).collect();
        lines.sort_unstable();
        disk::write(&data_dir().join(self.name), lines.join("\n").as_bytes());
    }
}

/// `engine` lleva `%s` donde van las palabras; `settings::clean` ya comprobó que es válido.
fn search_url(engine: &str, words: &str) -> Url {
    let words: String = form_urlencoded::byte_serialize(words.as_bytes()).collect();
    Url::parse(&engine.replace("%s", &words)).expect("el buscador es válido")
}

/// Convierte lo escrito en la barra en una dirección o en una búsqueda.
fn parse_address(engine: &str, input: &str) -> Url {
    let input = input.trim();
    let search = || search_url(engine, input);
    if Path::new(input).is_absolute()
        && let Some(file) = external_address(input).and_then(|f| Url::parse(&f).ok())
    {
        return file;
    }
    if input.contains(char::is_whitespace) {
        return search();
    }
    // El servidor entero: `localhost.otro.com` no es este equipo.
    let local = matches!(input.split(['/', ':', '?', '#']).next(), Some("localhost" | "127.0.0.1"));
    if input.contains("://") || input.starts_with("about:") || input.starts_with("data:") {
        return Url::parse(input).unwrap_or_else(|_| search());
    }
    if !local && !input.contains('.') {
        return search();
    }
    let scheme = if local { "http" } else { "https" };
    let Ok(url) = Url::parse(&format!("{scheme}://{input}")) else { return search() };
    match url.host() {
        // `3.14` también vale como dirección IP abreviada, pero nadie quiere decir eso.
        Some(Host::Ipv4(ip)) if !input.starts_with(&ip.to_string()) => search(),
        // Los routers y equipos de casa no suelen tener cifrado.
        Some(Host::Ipv4(ip)) if ip.is_private() => {
            Url::parse(&format!("http://{input}")).unwrap_or(url)
        },
        _ => url,
    }
}

/// Qué hacer cuando falla una dirección escrita sin protocolo, en la que se supuso `https://`.
#[derive(Debug, PartialEq)]
enum Retry {
    Search,
    /// Nadie contesta con cifrado: preguntar si se abre sin él.
    AskPlain,
    /// Dejar a la vista el error del motor.
    Stay,
}

/// Solo un fallo de conexión permite ofrecer abrirla sin cifrar. Con un certificado malo nunca: es
/// justo lo que vería quien tenga a alguien en medio. Lo que no se conoce cuenta como certificado.
fn after_failure(error: COREWEBVIEW2_WEB_ERROR_STATUS) -> Retry {
    match error {
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => Retry::Search,
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
        | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED => Retry::AskPlain,
        _ => Retry::Stay,
    }
}

/// Lo que Windows u otro programa puede pedir abrir: una web o un documento local existente.
pub fn external_address(argument: &str) -> Option<String> {
    if let Ok(url) = Url::parse(argument)
        && matches!(url.scheme(), "http" | "https" | "file")
    {
        return Some(url.into());
    }
    let path = std::fs::canonicalize(argument).ok().filter(|p| p.is_file())?;
    Url::from_file_path(path).ok().map(Into::into)
}

/// La web de una dirección, sin contar las páginas propias.
fn site(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let web = matches!(url.scheme(), "http" | "https");
    url.host_str().filter(|_| web).map(str::to_string)
}

/// Una pestaña con páginas a las que volver atrás se conserva más: al descargarla se pierden.
/// Volver a cargar se nota: con memoria libre en el equipo se espera mucho más.
fn should_discard(idle_minutes: f64, can_go_back: bool, memory_load: u32) -> bool {
    let limit = match (memory_load, can_go_back) {
        (93.., _) => 1.0,
        (85.., false) => 10.0,
        (85.., true) | (_, false) => 60.0,
        (_, true) => 240.0,
    };
    idle_minutes >= limit
}

impl App {
    pub fn new(
        proxy: EventLoopProxy<Wake>,
        shields: Option<Shields>,
        urls: Vec<String>,
    ) -> Self {
        let unprotected_file = SiteList::load("sin-escudos.txt");
        Self {
            shared: Shared::new(shields, unprotected_file.sites.clone(), Store::load(), proxy),
            urls,
            window: None,
            environment: None,
            engine_started: Instant::now(),
            bar: None,
            bar_ready: false,
            bar_state: String::new(),
            tabs: Vec::new(),
            active: 0,
            shown: 0,
            side: None,
            side_width: 420.0,
            resizing: false,
            extensions: extensions::prepare(),
            mixer: None,
            mixing: Mixing::Off,
            downloading: None,
            updated: None,
            popup: None,
            popup_url: String::new(),
            popup_size: POPUP_SIZE,
            popup_since: Instant::now(),
            saved_settings: settings::load(),
            last_id: 0,
            closed: Vec::new(),
            page_fullscreen: false,
            focus_address: false,
            ad_checks: Vec::new(),
            next_tick: Instant::now() + TICK,
            minute: std::env::var("FEROX_SEGS_POR_MINUTO").ok().and_then(|v| v.parse().ok()).unwrap_or(60.0),
            unprotected_file,
            awake: SiteList::load("siempre-activos.txt"),
            session: Value::Null,
            quitting: None,
            engine_id: 0,
            reopen: None,
            next_keep: Instant::now(),
        }
    }

    fn hwnd(&self) -> HWND {
        let handle = self.window.as_ref().and_then(|w| w.window_handle().ok()).map(|h| h.as_raw());
        match handle {
            Some(RawWindowHandle::Win32(h)) => HWND(h.hwnd.get() as *mut _),
            _ => HWND::default(),
        }
    }

    fn engine(&self) -> String {
        self.shared.settings.borrow()["buscador"].as_str().unwrap_or(settings::DEFAULT_SEARCH).to_string()
    }

    /// Pinta la ventana con el último color de fondo que calculó la barra.
    fn set_background(&self) {
        let dark = self.window.as_ref().and_then(Window::theme) == Some(Theme::Dark);
        let factory = if dark { [0x1a, 0x1c, 0x22] } else { [0xf3, 0xf4, 0xf6] };
        let chosen = settings::rgb(self.shared.settings.borrow()["lienzo"].as_str().unwrap_or_default());
        system::set_background(self.hwnd(), chosen.unwrap_or(factory));
        if let Some(bar) = &self.bar {
            set_canvas(&bar.controller, system::background());
        }
    }

    /// Aplica la personalización a la ventana, la barra y las páginas propias abiertas.
    fn apply_settings(&mut self) {
        let settings = self.shared.settings.borrow().clone();
        let mode = settings["modo"].as_str().unwrap_or_default();
        system::set_menu_theme(mode);
        if let Some(window) = &self.window {
            window.set_theme(match mode {
                "claro" => Some(Theme::Light),
                "oscuro" => Some(Theme::Dark),
                _ => None,
            });
        }
        let message = json!({"ajustes": settings});
        for tab in &self.tabs {
            let Some(view) = &tab.view else { continue };
            view.set_mode(mode);
            if tab.url.starts_with(pages::ORIGIN) {
                let _ = unsafe { view.web.PostWebMessageAsJson(&HSTRING::from(message.to_string())) };
            }
        }
        if let Some(bar) = &self.bar {
            bar.set_mode(mode);
        }
        self.tell_bar(&message);
        self.layout();
    }

    fn bar_height(&self) -> f64 {
        match self.shared.settings.borrow()["tamano"].as_str() {
            Some("compacta") => 72.0,
            Some("amplia") => 98.0,
            _ => 84.0,
        }
    }

    /// Pone o quita una pestaña de la vista al lado.
    fn set_side(&mut self, side: Option<TabId>) {
        if let Some(tab) = self.side.and_then(|id| self.tab(id)) {
            tab.hidden_since = Instant::now();
        }
        self.side = side;
        if let Some(id) = side {
            if id == self.active
                && let Some(next) = self.tabs.iter().find(|t| t.id != id).map(|t| t.id)
            {
                self.focus_address = false;
                self.activate(next); // para que se vean las dos
            } else if id == self.active {
                self.open_new_tab();
            }
            self.wake(id);
        }
        self.layout();
    }

    fn index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn tab(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == self.active)
    }

    fn start_engine(&mut self) {
        self.engine_started = Instant::now();
        let shared = self.shared.clone();
        let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                let ready = result.and(environment.ok_or_else(windows::core::Error::empty));
                shared.send(Msg::Environment(ready));
                Ok(())
            },
        ));
        let folder = HSTRING::from(data_dir().join("Perfil").as_path());
        let options = CoreWebView2EnvironmentOptions::default();
        // Sin esto el motor no deja captar el sonido: espera un clic en un botón que solo tiene Chrome.
        // shortcut: Chromium admite una sola extensión, así que las del usuario no pueden captar.
        let arguments = format!("--allowlisted-extension-id={}", volume::ID);
        unsafe {
            options.set_are_browser_extensions_enabled(true);
            options.set_additional_browser_arguments(arguments);
            // Sin orígenes permitidos: ninguna web puede pedir ni incrustar las páginas propias.
            let own = CoreWebView2CustomSchemeRegistration::new(pages::SCHEME.into());
            own.set_has_authority_component(true);
            options.set_scheme_registrations(vec![Some(own.into())]);
        }
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let started = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &done)
        };
        if let Err(error) = started {
            self.shared.send(Msg::Environment(Err(error)));
        }
    }

    fn create_controller(&self, private: bool, then: impl Fn(Result<ICoreWebView2Controller>) -> Msg + 'static) {
        let Some(environment) = &self.environment else { return };
        let shared = self.shared.clone();
        let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let ready = result.and(controller.ok_or_else(windows::core::Error::empty));
                shared.send(then(ready));
                Ok(())
            },
        ));
        let created = unsafe {
            if private {
                environment.cast::<ICoreWebView2Environment10>().and_then(|e| {
                    let options = e.CreateCoreWebView2ControllerOptions()?;
                    options.SetIsInPrivateModeEnabled(true)?;
                    e.CreateCoreWebView2ControllerWithOptions(self.hwnd(), &options, &done)
                })
            } else {
                environment.CreateCoreWebView2Controller(self.hwnd(), &done)
            }
        };
        if let Err(error) = created {
            log::error(&format!("No se pudo crear la página: {error}"));
        }
    }

    /// Carga la página de una pestaña si aún no la tiene.
    fn wake(&mut self, id: TabId) {
        if self.environment.is_none() {
            return;
        }
        let preparing = self.shared.shields.get().is_none();
        let Some(tab) = self.tab(id) else { return };
        if tab.view.is_some() || tab.creating {
            return;
        }
        tab.loading = true;
        if preparing && site(&tab.url).is_some() {
            return; // la abre `Wake::Filters`
        }
        tab.creating = true;
        let private = tab.private;
        self.create_controller(private, move |ready| Msg::Ready(id, ready));
    }

    fn open(&mut self, url: &str, background: bool) -> TabId {
        self.open_from(None, url, background, false, None)
    }

    /// `opener`: la pestaña de la que sale, si sale de alguna.
    fn open_from(
        &mut self, opener: Option<TabId>, url: &str, background: bool, private: bool, pending: Option<NewWindow>,
    ) -> TabId {
        self.last_id += 1;
        let id = self.last_id;
        let tab = Tab {
            id,
            url: url.to_string(),
            title: String::new(),
            icon: String::new(),
            loading: false,
            view: None,
            creating: false,
            state: Rc::default(),
            popup: pending.as_ref().is_some_and(|p| p.popup),
            opener,
            pending,
            scroll: 0.0,
            restore_scroll: false,
            hidden_since: Instant::now(),
            crashed: None,
            guess: None,
            private,
            volume: 100,
        };
        // Lo abierto desde una página va detrás de ella y de lo que ya abrió; lo demás, al final.
        let at = opener.and_then(|o| self.index(o)).map_or(self.tabs.len(), |i| {
            let children = self.tabs[i + 1..].iter().take_while(|t| t.opener == tab.opener);
            i + 1 + children.count()
        });
        self.tabs.insert(at, tab);
        if background {
            self.wake(id);
        } else {
            self.activate(id);
        }
        id
    }

    fn open_new_tab(&mut self) {
        self.focus_address = true;
        self.open(pages::ORIGIN, false);
    }

    fn open_private_tab(&mut self) {
        self.focus_address = true;
        self.open_from(None, pages::PRIVATE, false, true, None);
    }

    fn activate(&mut self, id: TabId) {
        self.close_popup();
        if self.index(id).is_none() {
            return;
        }
        if id != self.active {
            self.leave_fullscreen();
            let (shared, old) = (self.shared.clone(), self.active);
            if let Some(tab) = self.tab(old) {
                tab.hidden_since = Instant::now();
                if let Some(view) = &tab.view {
                    // La posición se guarda ya: una página en reposo no responde.
                    view.eval("scrollY", move |y| shared.send(Msg::Scroll(old, y.as_f64().unwrap_or(0.0))));
                }
            }
            self.active = id;
        }
        self.wake(id);
        self.layout();
        self.focus();
    }

    /// Lleva el teclado a la barra si se acaba de abrir una pestaña vacía; si no, a la página.
    fn focus(&mut self) {
        if let Some(popup) = &self.popup {
            let _ = unsafe { popup.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
        } else if self.focus_address {
            self.focus_bar();
        } else if let Some(view) = self.active_tab().and_then(|t| t.view.as_ref()) {
            let _ = unsafe { view.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
        }
    }

    fn focus_bar(&self) {
        if let Some(bar) = &self.bar {
            let _ = unsafe { bar.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
            self.tell_bar(&json!({"focus": true}));
        }
    }

    fn tell_bar(&self, message: &Value) {
        if let Some(bar) = self.bar.as_ref().filter(|_| self.bar_ready) {
            let _ = unsafe { bar.web.PostWebMessageAsJson(&HSTRING::from(message.to_string())) };
        }
    }

    fn layout(&mut self) {
        let Some(window) = &self.window else { return };
        let size = window.inner_size();
        let (width, height) = (size.width as i32, size.height as i32);
        if width == 0 || height == 0 {
            return; // minimizada
        }
        let top = if self.page_fullscreen { 0 } else { (self.bar_height() * window.scale_factor()).round() as i32 };
        if let Some(bar) = &self.bar {
            let _ = unsafe { bar.controller.SetBounds(RECT { left: 0, top: 0, right: width, bottom: top.max(1) }) };
            let _ = unsafe { bar.controller.SetIsVisible(!self.page_fullscreen) };
        }
        if self.active_tab().is_some_and(|t| t.view.is_some()) {
            self.shown = self.active;
        }
        let px = |logical: f64| (logical * window.scale_factor()).round() as i32;
        let room = width - px(SIDE_MIN + GAP);
        let side = self.side.filter(|id| {
            let ready = self.tabs.iter().any(|t| t.id == *id && t.view.is_some());
            ready && *id != self.active && *id != self.shown && room >= px(SIDE_MIN) && !self.page_fullscreen
        });
        // Dónde acaba la página principal.
        let split = side.map_or(width, |_| (width - px(self.side_width + GAP)).clamp(px(SIDE_MIN), room));
        window.set_cursor(if side.is_some() { CursorIcon::EwResize } else { CursorIcon::Default });
        for tab in &self.tabs {
            let Some(view) = &tab.view else { continue };
            let (left, right) = match tab.id {
                id if id == self.shown => (0, split),
                id if Some(id) == side => (split + px(GAP), width),
                _ => {
                    if tab.state.visible.replace(false) {
                        let _ = unsafe { view.controller.SetIsVisible(false) };
                    }
                    continue;
                },
            };
            let bounds = RECT { left, top, right, bottom: height.max(top + 1) };
            let _ = unsafe { view.controller.SetBounds(bounds) };
            tab.state.suspended.set(false); // WebView2 la reanuda al mostrarla
            if !tab.state.visible.replace(true) {
                let _ = unsafe { view.controller.SetIsVisible(true) };
            }
        }
    }

    fn leave_fullscreen(&mut self) {
        if std::mem::take(&mut self.page_fullscreen)
            && let Some(window) = &self.window
        {
            window.set_fullscreen(None);
        }
    }

    /// Descarga la página de una pestaña oculta; se vuelve a cargar al abrirla.
    fn discard(&mut self, id: TabId) {
        let Some(tab) = self.tab(id) else { return };
        if let Some(view) = tab.view.take() {
            let _ = unsafe { view.controller.Close() };
        }
        tab.state = Rc::default();
        tab.loading = false;
        tab.restore_scroll = tab.scroll > 0.0;
    }

    fn close_tab(&mut self, id: TabId, event_loop: &ActiveEventLoop) {
        let Some(i) = self.index(id) else { return };
        if self.tabs[i].state.downloads.get() > 0
            && !system::confirm(self.hwnd(), "Hay una descarga en curso en esta pestaña. ¿Cerrarla y cancelar la descarga?")
        {
            return;
        }
        // La pregunta deja pasar eventos: la pestaña puede haberse movido.
        let Some(i) = self.index(id) else { return };
        if self.tabs.len() == 1 {
            self.tabs[i].private = false;
            self.tabs[i].url = pages::ORIGIN.to_string();
            self.tabs[i].title.clear();
            self.tabs[i].icon.clear();
            self.quit(event_loop);
            return;
        }
        if id == self.active {
            let near = if i + 1 < self.tabs.len() { i + 1 } else { i - 1 };
            let next = self.tabs[i].opener.filter(|o| self.index(*o).is_some()).unwrap_or(self.tabs[near].id);
            self.focus_address = false;
            self.activate(next);
        }
        if self.side == Some(id) {
            self.side = None;
        }
        let tab = self.tabs.remove(i);
        if let Some(pending) = tab.pending {
            pending.refuse();
        }
        if let Some(view) = tab.view {
            let _ = unsafe { view.controller.Close() };
        }
        if !self.tabs.iter().any(|t| t.private) {
            self.shared.unprotected.borrow_mut().private.clear();
        }
        if !tab.private && !tab.url.starts_with(pages::ORIGIN) {
            self.closed.push((tab.url, tab.title));
        }
        self.rest_mixer();
        self.layout();
    }

    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        let downloading = self.tabs.iter().any(|t| t.state.downloads.get() > 0);
        if downloading && !system::confirm(self.hwnd(), "Hay descargas en curso. ¿Salir y cancelarlas?") {
            return;
        }
        if self.quitting.is_some() {
            return;
        }
        self.save_session();
        self.close_popup();
        self.close_mixer();
        let Some(bar) = self.bar.as_ref() else { return event_loop.exit() };
        // La ventana desaparece ya; el proceso espera a que el motor guarde lo pendiente.
        self.quitting = Some(Instant::now() + QUIT_LIMIT);
        system::CLOSING.store(true, Ordering::Relaxed);
        if let Some(window) = &self.window {
            window.set_visible(false);
        }
        for view in self.tabs.iter_mut().filter_map(|t| t.view.take()) {
            let _ = unsafe { view.controller.Close() };
        }
        let shared = self.shared.clone();
        bar.keep_logins(move || shared.send(Msg::LoginsKept));
    }

    /// Cierra el motor y espera a que su proceso termine: si no, se pierde lo último guardado.
    fn stop_engine(&mut self) {
        let shared = self.shared.clone();
        let exited = BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
            shared.send(Msg::EngineExited);
            Ok(())
        }));
        if let Some(environment) = &self.environment {
            let _ = environment
                .cast::<ICoreWebView2Environment5>()
                .and_then(|e| unsafe { e.add_BrowserProcessExited(&exited, &mut 0) });
        }
        if let Some(bar) = self.bar.take() {
            let _ = unsafe { bar.web.BrowserProcessId(&mut self.engine_id) };
            system::close_loose_windows(self.engine_id);
            let _ = unsafe { bar.controller.Close() };
        }
    }

    fn save_session(&mut self) {
        {
            let settings = self.shared.settings.borrow();
            if *settings != self.saved_settings {
                settings::save(&settings);
                self.saved_settings = settings.clone();
            }
        }
        let Some(window) = &self.window else { return };
        let mut size = self.session["size"].clone();
        let maximized = window.is_maximized();
        if !maximized && window.fullscreen().is_none() && window.inner_size().width > 0 {
            let logical = window.inner_size().to_logical::<f64>(window.scale_factor());
            // winit cuenta con una barra de título al volver a crear la ventana.
            let title = f64::from(system::title_height(self.hwnd())) / window.scale_factor();
            size = json!([logical.width.round(), (logical.height - title).round()]);
        }
        let saved = || self.tabs.iter().filter(|t| !t.private);
        let tabs: Vec<Value> = saved().map(|t| json!([t.url, t.title, t.icon, t.scroll])).collect();
        let session = json!({
            "tabs": tabs,
            "active": saved().position(|t| t.id == self.active),
            "blocked": self.shared.blocked.get(),
            "side": self.side.and_then(|id| saved().position(|t| t.id == id)),
            "side_width": self.side_width,
            "size": size,
            "maximized": maximized,
        });
        if session != self.session {
            save_session(&session);
            self.session = session;
        }
    }

    fn restore_session(&mut self) {
        self.side_width = self.session["side_width"].as_f64().unwrap_or(self.side_width).clamp(SIDE_MIN, 8000.0);
        self.shared.blocked.set(self.session["blocked"].as_u64().unwrap_or(0));
        let active = self.session["active"].as_u64().unwrap_or(0) as usize;
        for (i, saved) in self.session["tabs"].as_array().cloned().unwrap_or_default().iter().enumerate() {
            // Las pestañas nuevas sin usar no se recuperan, salvo la que se estaba viendo.
            let url = saved[0].as_str().map(pages::current).filter(|u| *u != pages::ORIGIN || i == active);
            let Some(url) = url else { continue };
            self.last_id += 1;
            self.tabs.push(Tab {
                id: self.last_id,
                url,
                title: saved[1].as_str().unwrap_or_default().to_string(),
                icon: saved[2].as_str().unwrap_or_default().to_string(),
                loading: false,
                view: None,
                creating: false,
                state: Rc::default(),
                pending: None,
                popup: false,
                opener: None,
                scroll: saved[3].as_f64().unwrap_or(0.0),
                restore_scroll: true,
                hidden_since: Instant::now(),
                crashed: None,
                guess: None,
                private: false,
                volume: 100,
            });
            if i == active || self.active == 0 {
                self.active = self.last_id;
            }
            if self.session["side"] == i {
                self.side = Some(self.last_id);
            }
        }
    }

    fn open_received(&mut self, urls: Vec<String>) {
        for url in urls.iter().filter_map(|u| external_address(u)) {
            self.focus_address = false;
            self.open(&url, false);
        }
    }

    fn navigate(&mut self, url: &str) {
        self.focus_address = false;
        let id = self.active;
        let Some(tab) = self.tab(id) else { return };
        tab.url = url.to_string();
        tab.restore_scroll = false;
        tab.guess = None;
        match &tab.view {
            Some(view) => view.navigate(url),
            None => self.wake(id),
        }
        self.focus();
    }

    /// Abre una página propia, reutilizando la pestaña si está vacía.
    fn show_page(&mut self, url: &str) {
        self.focus_address = false;
        if self.active_tab().is_some_and(|t| t.url.starts_with(pages::ORIGIN)) {
            self.navigate(url);
        } else {
            self.open(url, false);
        }
    }

    fn refresh_bar(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let web = tab.view.as_ref().map(|v| &v.web);
        let host = site(&tab.url);
        let name = |t: &Tab| {
            let fallback = match t.url.as_str() {
                pages::PRIVATE => "Pestaña privada",
                url if url.starts_with(pages::ORIGIN) => "Nueva pestaña",
                url => url,
            };
            if t.title.is_empty() { fallback.to_string() } else { t.title.clone() }
        };
        let state = json!({
            "tabs": self.tabs.iter().map(|t| json!({
                "id": t.id,
                "title": name(t),
                "icon": t.icon,
                "loading": t.loading,
                "asleep": t.view.is_none() && !t.loading,
                "audio": t.view.as_ref().is_some_and(View::is_playing),
                "muted": t.view.as_ref().is_some_and(View::is_muted),
                "private": t.private,
                "volume": t.volume,
                "side": self.side == Some(t.id),
                "own": t.url.starts_with(pages::ORIGIN),
            })).collect::<Vec<_>>(),
            "active": tab.id,
            "url": if tab.url == pages::ORIGIN || tab.url == pages::PRIVATE { "" } else { &tab.url },
            "back": web.is_some_and(|w| flag(|out| unsafe { w.CanGoBack(out) })),
            "forward": web.is_some_and(|w| flag(|out| unsafe { w.CanGoForward(out) })),
            "starred": self.shared.store.borrow().is_bookmarked(&tab.url),
            "site": host.is_some(),
            "shields": host.is_some_and(|h| self.shared.unprotected.borrow().is_shielded(&h, tab.private)),
            "broken": self.shared.shields.get().is_some_and(|s| s.is_err()),
            "preparing": self.shared.shields.get().is_none(),
            "blocked": tab.state.blocked.get(),
            "maximized": self.window.as_ref().is_some_and(Window::is_maximized),
            "extensiones": !self.extensions.is_empty(),
            "version": self.updated,
            // En la página de una extensión que no está puesta: si ya se está bajando o no.
            "tienda": extensions::store_id(&tab.url)
                .filter(|id| !self.extensions.iter().any(|e| e["id"] == **id))
                .map(|id| self.downloading.as_ref() == Some(&id)),
        });
        if let Some(window) = &self.window {
            window.set_title(&format!("{} - FEROX", name(tab)));
        }
        let text = state.to_string();
        if self.bar_ready && text != self.bar_state {
            self.tell_bar(&state);
            self.bar_state = text;
        }
    }

    fn on_bar(&mut self, message: &Value, event_loop: &ActiveEventLoop) {
        let id = message["id"].as_u64().unwrap_or(0);
        let typed = message["texto"].as_str().unwrap_or_default();
        match message["c"].as_str().unwrap_or_default() {
            "lista" => {
                self.bar_ready = true;
                self.bar_state.clear();
                if self.focus_address {
                    self.focus_bar();
                }
            },
            "orden" => self.bar_state.clear(),
            "nueva" => self.open_new_tab(),
            "activar" => {
                self.focus_address = false;
                self.activate(id);
            },
            "cerrar" => self.close_tab(id, event_loop),
            "mover" => {
                if let Some(from) = self.index(id) {
                    let to = message["a"].as_u64().unwrap_or(0) as usize;
                    let tab = self.tabs.remove(from);
                    self.tabs.insert(to.min(self.tabs.len()), tab);
                }
            },
            "minimizar" => {
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
            },
            "maximizar" => {
                if let Some(window) = &self.window {
                    window.set_maximized(!window.is_maximized());
                }
            },
            "estirar" => {
                if let Some(window) = &self.window {
                    let _ = window.drag_resize_window(ResizeDirection::North);
                }
            },
            "salir" => self.quit(event_loop),
            "sonido" => self.toggle_mute(id),
            "volumen" => self.set_volume(id, message["valor"].as_u64().unwrap_or(100), message["fin"] == true),
            "opciones" => self.tab_menu(id, event_loop),
            "flotar" => self.shortcut(Shortcut::Float, event_loop),
            "lienzo" => {
                if settings::rgb(typed).is_some() {
                    self.shared.settings.borrow_mut()["lienzo"] = typed.into();
                    self.set_background();
                }
            },
            "ir" => {
                // Elegida en la lista una dirección que ya está abierta: se va a ella.
                let open = self.tabs.iter().find(|t| t.url == typed && t.id != self.active).map(|t| t.id);
                if let Some(open) = open.filter(|_| message["elegida"] == true) {
                    let empty = self.active_tab().filter(|t| t.url == pages::ORIGIN).map(|t| t.id);
                    self.focus_address = false;
                    self.activate(open);
                    if let Some(empty) = empty {
                        self.close_tab(empty, event_loop);
                    }
                    return;
                }
                let engine = self.engine();
                let url = parse_address(&engine, typed);
                self.navigate(url.as_str());
                let active = self.active;
                let guessed = url.scheme() == "https" && !typed.contains("://") && url != search_url(&engine, typed.trim());
                if let Some(tab) = self.tab(active).filter(|_| guessed) {
                    tab.guess = Some(typed.trim().to_string());
                }
            },
            "ideas" => {
                let words: Vec<String> = typed.to_lowercase().split_whitespace().map(str::to_string).collect();
                let open = self.tabs.iter().filter(|t| t.id != self.active && site(&t.url).is_some());
                let mut ideas: Vec<(String, String)> = open
                    .filter(|t| {
                        let hay = format!("{} {}", t.url, t.title).to_lowercase();
                        !words.is_empty() && words.iter().all(|w| hay.contains(w))
                    })
                    .map(|t| (t.url.clone(), format!("Ir a la pestaña abierta: {}", t.title)))
                    .collect();
                for idea in self.shared.store.borrow().suggest(typed) {
                    if !ideas.iter().any(|(url, _)| *url == idea.0) {
                        ideas.push(idea);
                    }
                }
                let complete = self.shared.store.borrow().complete(typed);
                self.tell_bar(&json!({"ideas": ideas, "de": typed, "completa": complete}));
            },
            "pagina" => {
                self.focus_address = false;
                self.focus();
            },
            "atras" => self.shortcut(Shortcut::Back, event_loop),
            "adelante" => self.shortcut(Shortcut::Forward, event_loop),
            "recargar" => self.shortcut(Shortcut::Reload, event_loop),
            "estrella" => self.shortcut(Shortcut::Bookmark, event_loop),
            "escudo" => {
                if let Some((host, private)) = self.active_tab().and_then(|t| Some((site(&t.url)?, t.private))) {
                    let mut unprotected = self.shared.unprotected.borrow_mut();
                    if !private {
                        self.unprotected_file.toggle(&host);
                        unprotected.saved = self.unprotected_file.sites.clone();
                    } else if !unprotected.private.remove(&host) {
                        unprotected.private.insert(host);
                    }
                    drop(unprotected);
                    self.shortcut(Shortcut::Reload, event_loop);
                }
            },
            "menu" => self.menu(event_loop),
            "extensiones" => self.extension_menu(),
            "tienda" => self.download_extension(),
            #[cfg(feature = "pruebas")]
            "prueba-abre" => drop(self.open_from(None, typed, false, message["privada"] == true, None)),
            #[cfg(feature = "pruebas")]
            "prueba-borrar" => self.clear_data(),
            #[cfg(feature = "pruebas")]
            "prueba-fallo" => panic!("de prueba en {typed}"),
            #[cfg(feature = "pruebas")]
            "prueba-claves" => {
                let saves = |v: &View| {
                    let settings = unsafe { v.web.Settings() }.and_then(|s| s.cast::<ICoreWebView2Settings4>());
                    settings.is_ok_and(|s| flag(|out| unsafe { s.IsPasswordAutosaveEnabled(out) }))
                };
                let list: Vec<(bool, bool)> = self.tabs.iter().filter_map(|t| Some((t.private, saves(t.view.as_ref()?)))).collect();
                system::message(self.hwnd(), &format!("claves {}", json!(list)));
            },
            _ => {},
        }
    }

    fn menu(&mut self, event_loop: &ActiveEventLoop) {
        let host = self.active_tab().and_then(|t| site(&t.url));
        let awake = match &host {
            Some(h) if self.awake.sites.contains(h) => "Permitir descargar este sitio de la memoria",
            _ => "Mantener este sitio siempre activo",
        };
        let restart = self.updated.as_ref().map(|v| format!("Reiniciar para actualizar a FEROX {v}"));
        let mut orders = vec![
            ("Nueva pestaña\tCtrl+T", Some(Shortcut::NewTab)),
            ("Nueva pestaña privada\tCtrl+Mayús+N", Some(Shortcut::Private)),
            ("Reabrir pestaña cerrada\tCtrl+Mayús+T", Some(Shortcut::Reopen)),
            ("", None),
            ("Historial\tCtrl+H", Some(Shortcut::History)),
            ("Marcadores\tCtrl+Mayús+O", Some(Shortcut::Bookmarks)),
            ("Descargas\tCtrl+J", Some(Shortcut::Downloads)),
            ("Memoria por pestaña\tMayús+Esc", Some(Shortcut::Memory)),
            ("", None),
            ("Vídeo flotante\tAlt+P", Some(Shortcut::Float)),
            ("Volumen de esta pestaña…", Some(Shortcut::Volume)),
            ("Ver esta pestaña al lado\tAlt+L", Some(Shortcut::Side)),
            ("Buscar en la página\tCtrl+F", Some(Shortcut::Find)),
            ("Imprimir…\tCtrl+P", Some(Shortcut::Print)),
            ("Ocultar algo de esta página…", Some(Shortcut::Hide)),
            ("Volver a mostrar lo último oculto", Some(Shortcut::Unhide)),
            ("Pantalla completa\tF11", Some(Shortcut::Fullscreen)),
            ("", None),
            ("Extensiones…", Some(Shortcut::Extensions)),
            ("Borrar cookies, caché y contraseñas guardadas…\tCtrl+Mayús+Supr", Some(Shortcut::ClearData)),
        ];
        let hidden = self.active_tab().map_or(0, |t| self.shared.store.borrow().hidden_in(&t.url).len());
        orders.retain(|(_, order)| match order {
            Some(Shortcut::Hide) => host.is_some(),
            Some(Shortcut::Unhide) => hidden > 0,
            Some(Shortcut::Volume) => host.is_some() && self.active_tab().is_some_and(|t| !t.private),
            _ => true,
        });
        if let Some(restart) = &restart {
            orders.splice(0..0, [(restart.as_str(), Some(Shortcut::Restart)), ("", None)]);
        }
        let mut labels: Vec<&str> = orders.iter().map(|(label, _)| *label).collect();
        labels.push("Personalizar…\tCtrl+,");
        // Las privadas ya no se descargan, y apuntar el sitio dejaría rastro.
        let private = self.active_tab().is_some_and(|t| t.private);
        labels.extend((!private).then_some(awake));
        labels.extend([
            "Importar marcadores de Brave",
            "Usar FEROX como navegador predeterminado…",
            "",
            "Salir",
        ]);
        let picked = system::menu(self.hwnd(), &labels, true);
        if let Some((_, Some(order))) = picked.and_then(|i| orders.get(i)) {
            return self.shortcut(*order, event_loop);
        }
        let last = picked.and_then(|i| i.checked_sub(orders.len()));
        match last.map(|i| i + usize::from(private && i > 0)) {
            Some(0) => self.show_page(pages::SETTINGS),
            Some(1) => {
                if let Some(host) = host {
                    self.awake.toggle(&host);
                }
            },
            Some(2) => {
                let result = self.shared.store.borrow_mut().import_brave();
                system::message(self.hwnd(), &match result {
                    Ok(count) => format!("Marcadores nuevos: {count}. Brave no se ha modificado."),
                    Err(error) => format!("No se pudieron importar los marcadores.\n{error}"),
                });
            },
            Some(3) => system::open_default_apps(),
            Some(5) => self.quit(event_loop),
            _ => {},
        }
    }

    fn ask_plain(&mut self, id: TabId, url: &Url) {
        let question = format!(
            "«{}» no responde con una conexión cifrada (HTTPS).\n\n¿Abrirlo sin cifrar? Otras personas de tu red \
             podrían ver y cambiar lo que envíes y recibas. No escribas contraseñas ni datos de pago.",
            url.host_str().unwrap_or_default(),
        );
        if system::confirm(self.hwnd(), &question)
            // La pregunta deja pasar eventos: la pestaña puede estar ya en otro sitio.
            && let Some(tab) = self.tab(id).filter(|t| t.url == url.as_str())
            && let Some(view) = &tab.view
        {
            view.navigate(&url.as_str().replacen("https", "http", 1));
        }
    }

    fn engine_version(&self) -> String {
        let version = self.environment.as_ref().map(|e| text(|out| unsafe { e.BrowserVersionString(out) }));
        version.unwrap_or_default().split(' ').next().unwrap_or_default().to_string()
    }

    fn download_extension(&mut self) {
        let id = self.active_tab().and_then(|t| extensions::store_id(&t.url));
        let Some(id) = id.filter(|_| self.downloading.is_none()) else { return };
        self.downloading = Some(id.clone());
        let (proxy, engine) = (self.shared.proxy(), self.engine_version());
        std::thread::spawn(move || {
            let result = extensions::download(&id, &engine);
            let _ = proxy.send_event(Wake::Downloaded(id, result));
        });
    }

    fn on_downloaded(&mut self, id: &str, result: std::result::Result<(), String>) {
        self.downloading = None;
        match result.and_then(|()| extensions::question(id).ok_or("No se entiende su manifest.json.".into())) {
            Ok(question) if system::confirm(self.hwnd(), &question) => self.change_extension(id, false),
            Ok(_) => extensions::refuse(id),
            Err(error) => system::failure(self.hwnd(), &error),
        }
    }

    fn change_extension(&mut self, id: &str, remove: bool) {
        // Si nada tiene el foco, el motor abre aparte la página de bienvenida.
        self.focus_address = false;
        self.focus();
        let Some(bar) = &self.bar else { return };
        let act = if remove { extensions::remove } else { extensions::add };
        if let Err(error) = act(&self.shared, &bar.web, id) {
            self.shared.send(Msg::Extensions(Some(error)));
        }
    }

    /// Cambia el volumen de una pestaña. `done`: es el definitivo, no un paso mientras se arrastra el mando.
    fn set_volume(&mut self, id: TabId, percent: u64, done: bool) {
        // El motor no deja captar las privadas.
        let Some(tab) = self.tab(id).filter(|t| !t.private) else { return };
        tab.volume = percent.min(volume::MAX);
        self.mix(id, done);
        if done {
            self.rest_mixer();
        }
    }

    fn toggle_mute(&mut self, id: TabId) {
        if let Some(view) = self.tab(id).and_then(|t| t.view.as_ref()) {
            view.toggle_mute();
            self.mix(id, false);
        }
    }

    /// Aplica el volumen de una pestaña; la primera vez prepara la página que lo hace.
    fn mix(&mut self, id: TabId, done: bool) {
        let Some(tab) = self.index(id).map(|i| &self.tabs[i]) else { return };
        match (&self.mixer, &tab.view, &self.bar) {
            (Some(mixer), Some(view), _) if self.mixing == Mixing::Open => {
                // Silenciada, el motor la calla solo a ella, no a lo que se capta.
                let percent = if view.is_muted() { 0 } else { tab.volume };
                volume::set(&self.shared, mixer, view, id, percent, done);
            },
            (None, _, Some(bar)) if self.mixing == Mixing::Off && tab.volume != 100 => {
                self.mixing = Mixing::Opening;
                if let Err(error) = volume::load(&self.shared, &bar.web) {
                    self.shared.send(Msg::VolumeLoaded(Err(error)));
                }
            },
            _ => {}, // al abrirse se ponen todas
        }
    }

    fn on_mixer_ready(&mut self, controller: ICoreWebView2Controller) -> Result<()> {
        let Some(environment) = self.environment.clone() else { return Ok(()) };
        let view = View::new(environment, controller)?;
        volume::open(&self.shared, &view)?;
        self.mixer = Some(view);
        Ok(())
    }

    /// Sin ninguna pestaña con el volumen cambiado, la página que lo hace no gasta memoria.
    fn rest_mixer(&mut self) {
        if self.mixing == Mixing::Open && self.tabs.iter().all(|t| t.volume == 100) {
            self.close_mixer();
        }
    }

    fn close_mixer(&mut self) {
        if let Some(mixer) = self.mixer.take() {
            let _ = unsafe { mixer.controller.Close() };
        }
        self.mixing = Mixing::Off;
    }

    fn no_volume(&mut self, error: &str) {
        self.close_mixer();
        self.tabs.iter_mut().for_each(|t| t.volume = 100);
        system::failure(self.hwnd(), &format!("No se pudo cambiar el volumen.\n{error}"));
    }

    fn extension_menu(&mut self) {
        let list: Vec<(&str, &str)> = self.extensions.iter()
            .filter_map(|e| Some((e["nombre"].as_str()?, e["pagina"].as_str()?)))
            .collect();
        let mut labels: Vec<&str> = list.iter().map(|(name, _)| *name).collect();
        labels.extend(["", "Administrar extensiones…"]);
        let Some(picked) = system::menu(self.hwnd(), &labels, true) else { return };
        let Some(url) = list.get(picked).map(|(_, url)| url.to_string()) else {
            return self.show_page(pages::EXTENSIONS);
        };
        self.popup_url = url;
        self.close_popup();
        self.create_controller(false, Msg::PopupReady);
    }

    fn close_popup(&mut self) {
        if let Some(view) = self.popup.take() {
            let _ = unsafe { view.controller.Close() };
        }
    }

    fn on_popup_ready(&mut self, controller: ICoreWebView2Controller) -> Result<()> {
        let Some(environment) = self.environment.clone() else { return Ok(()) };
        self.close_popup(); // dos pedidas seguidas
        let view = View::new(environment, controller)?;
        view.set_mode(self.shared.settings.borrow()["modo"].as_str().unwrap_or_default());
        set_canvas(&view.controller, [255; 3]); // las extensiones cuentan con fondo blanco
        let active = self.active_tab().map(|t| t.url.as_str()).unwrap_or_default();
        view.connect_popup(&self.shared, &extensions::popup_script(active), &self.popup_url)?;
        self.popup = Some(view);
        self.popup_size = POPUP_SIZE;
        self.popup_since = Instant::now();
        self.place_popup();
        if let Some(view) = &self.popup {
            unsafe {
                view.controller.SetIsVisible(true)?;
                view.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)?;
            }
        }
        Ok(())
    }

    /// Bajo la barra, a la derecha, con los límites de tamaño de Chrome.
    fn place_popup(&self) {
        let (Some(window), Some(view)) = (&self.window, &self.popup) else { return };
        let (scale, inside) = (window.scale_factor(), window.inner_size());
        let px = |logical: f64| (logical * scale).round() as i32;
        let (right, top) = (inside.width as i32 - px(8.0), px(self.bar_height() + 2.0));
        let left = (right - px(self.popup_size.0.clamp(160.0, 800.0))).max(0);
        let bottom = (top + px(self.popup_size.1.clamp(60.0, 600.0))).min(inside.height as i32 - px(8.0));
        let _ = unsafe { view.controller.SetBounds(RECT { left, top, right, bottom: bottom.max(top + 1) }) };
    }

    fn tab_menu(&mut self, id: TabId, event_loop: &ActiveEventLoop) {
        let Some(tab) = self.tab(id) else { return };
        let muted = tab.view.as_ref().is_some_and(View::is_muted);
        let (url, private) = (tab.url.clone(), tab.private);
        let picked = system::menu(self.hwnd(), &[
            "Recargar",
            "Duplicar",
            if muted { "Activar el sonido" } else { "Silenciar" },
            if self.side == Some(id) { "Dejar de ver al lado" } else { "Ver al lado" },
            "",
            "Cerrar",
            "Cerrar las demás",
            "Cerrar las de la derecha",
            "",
            "Reabrir pestaña cerrada\tCtrl+Mayús+T",
        ], false);
        let ids = |app: &Self| app.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        match picked {
            Some(0) => {
                self.focus_address = false;
                self.activate(id);
                self.shortcut(Shortcut::Reload, event_loop);
            },
            Some(1) => {
                self.focus_address = false;
                self.open_from(Some(id), &url, false, private, None);
            },
            Some(2) => self.toggle_mute(id),
            Some(3) => self.set_side(Some(id).filter(|_| self.side != Some(id))),
            Some(5) => self.close_tab(id, event_loop),
            Some(6) => ids(self).into_iter().filter(|i| *i != id).for_each(|i| self.close_tab(i, event_loop)),
            Some(7) => {
                ids(self).into_iter().skip_while(|i| *i != id).skip(1).for_each(|i| self.close_tab(i, event_loop));
            },
            Some(9) => self.shortcut(Shortcut::Reopen, event_loop),
            _ => {},
        }
    }

    /// Contesta a la página de memoria cuánto ocupa cada pestaña.
    fn report_memory(&self, page: TabId, processes: &[(u32, HashSet<u32>)]) {
        let owners: HashMap<u32, TabId> =
            self.tabs.iter().filter_map(|t| Some((t.view.as_ref()?.frame_id(), t.id))).collect();
        let own = system::process_memory(std::process::id()) as f64;
        let (mut shared, mut used) = (own, HashMap::<TabId, f64>::new());
        for (process, pages) in processes {
            let memory = system::process_memory(*process) as f64;
            let tabs: Vec<TabId> = pages.iter().filter_map(|p| owners.get(p).copied()).collect();
            if tabs.is_empty() {
                shared += memory; // la barra, los gráficos, la red…
            }
            for tab in &tabs {
                *used.entry(*tab).or_default() += memory / tabs.len() as f64;
            }
        }
        let mb = |bytes: f64| (bytes / 1048576.0).round();
        let tabs: Vec<Value> = self.tabs.iter().filter(|t| t.id != page).map(|t| json!({
            "id": t.id,
            "title": if t.title.is_empty() { &t.url } else { &t.title },
            "mb": mb(used.get(&t.id).copied().unwrap_or(0.0)),
            "loaded": t.view.is_some(),
            "paused": t.state.suspended.get(),
            "busy": self.is_busy(t) || t.state.keep.get(),
        })).collect();
        let total = shared + used.values().sum::<f64>();
        let answer = json!({"tabs": tabs, "shared": mb(shared), "total": mb(total)});
        if let Some(tab) = self.tabs.iter().find(|t| t.id == page && t.url == pages::MEMORY)
            && let Some(view) = &tab.view
        {
            let _ = unsafe { view.web.PostWebMessageAsJson(&HSTRING::from(answer.to_string())) };
        }
    }

    /// Está haciendo algo que se cortaría al detenerla o descargarla.
    fn is_busy(&self, tab: &Tab) -> bool {
        tab.loading
            || self.side == Some(tab.id)
            || tab.popup
            || tab.private // descargarla cerraría sus sesiones
            || tab.state.awake.get()
            || tab.state.downloads.get() > 0
            || site(&tab.url).is_some_and(|h| self.awake.sites.contains(&h))
            || tab.view.as_ref().is_some_and(View::is_playing)
    }

    fn clear_data(&self) {
        // La barra siempre es del perfil normal, que es del que habla la pregunta.
        let Some(bar) = &self.bar else { return };
        if !system::confirm(self.hwnd(), "Se cerrarán tus sesiones en las webs y se borrarán cookies, caché y contraseñas guardadas en FEROX. No se puede deshacer. ¿Continuar?") {
            return;
        }
        let window = self.hwnd();
        let done = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
            if let Err(error) = result {
                system::failure(window, &format!("No se pudo borrar todo: {error}"));
            }
            Ok(())
        }));
        let private = self.active_tab().filter(|t| t.private).and_then(|t| t.view.as_ref());
        for view in [bar].into_iter().chain(private) {
            let cleared = view.web.cast::<ICoreWebView2_13>().and_then(|web| unsafe {
                web.Profile()?.cast::<ICoreWebView2Profile2>()?.ClearBrowsingDataAll(&done)
            });
            if let Err(error) = cleared {
                system::failure(window, &format!("No se pudo borrar: {error}"));
            }
        }
    }

    fn shortcut(&mut self, shortcut: Shortcut, event_loop: &ActiveEventLoop) {
        let count = self.tabs.len();
        let at = self.index(self.active).unwrap_or(0);
        let go = |app: &mut Self, i: usize| {
            app.focus_address = false;
            app.activate(app.tabs[i].id);
        };
        let web = self.active_tab().and_then(|t| t.view.as_ref()).map(|v| v.web.clone());
        match shortcut {
            Shortcut::NewTab => self.open_new_tab(),
            Shortcut::CloseTab => self.close_tab(self.active, event_loop),
            Shortcut::Reopen => {
                if let Some((url, _)) = self.closed.pop() {
                    self.focus_address = false;
                    self.open(&url, false);
                }
            },
            Shortcut::Next => go(self, (at + 1) % count),
            Shortcut::Previous => go(self, (at + count - 1) % count),
            Shortcut::Nth(9) => go(self, count - 1),
            Shortcut::Nth(n) if n <= count => go(self, n - 1),
            Shortcut::Nth(_) => {},
            Shortcut::Address => self.focus_bar(),
            Shortcut::Reload => match web {
                Some(web) => {
                    let _ = unsafe { web.Reload() };
                },
                None => self.wake(self.active),
            },
            Shortcut::Back => {
                let _ = web.map(|w| unsafe { w.GoBack() });
            },
            Shortcut::Forward => {
                let _ = web.map(|w| unsafe { w.GoForward() });
            },
            Shortcut::Bookmark => {
                if let Some(tab) = self.active_tab().filter(|t| site(&t.url).is_some()) {
                    self.shared.store.borrow_mut().toggle_bookmark(&tab.url, &tab.title);
                }
            },
            Shortcut::History => self.show_page(pages::HISTORY),
            Shortcut::Bookmarks => self.show_page(pages::BOOKMARKS),
            Shortcut::Memory => self.show_page(pages::MEMORY),
            Shortcut::Settings => self.show_page(pages::SETTINGS),
            Shortcut::Restart => {
                self.quit(event_loop);
                // Con descargas a medias se puede haber dicho que no.
                self.reopen = self.quitting.map(|_| Vec::new());
            },
            Shortcut::Extensions => self.show_page(pages::EXTENSIONS),
            Shortcut::Side => self.set_side(if self.side.is_some() { None } else { Some(self.active) }),
            Shortcut::Float => {
                if let Some(view) = self.active_tab().and_then(|t| t.view.as_ref()) {
                    view.float_video(&self.shared);
                }
            },
            Shortcut::Volume => {
                if let Some(bar) = &self.bar {
                    let _ = unsafe { bar.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
                }
                self.tell_bar(&json!({"volumen": true}));
            },
            Shortcut::Hide => self.shared.send(Msg::Hide(self.active, "null".into())),
            Shortcut::Unhide => self.shared.send(Msg::Unhide(self.active, false)),
            Shortcut::Private => self.open_private_tab(),
            Shortcut::ClearData => self.clear_data(),
            Shortcut::Move(right) => {
                let to = if right { at + 1 } else { at.wrapping_sub(1) };
                if to < count {
                    self.tabs.swap(at, to);
                }
            },
            Shortcut::Downloads => {
                let _ = web.map(|w| w.cast::<ICoreWebView2_9>().and_then(|w| unsafe { w.OpenDefaultDownloadDialog() }));
            },
            Shortcut::Find | Shortcut::Print | Shortcut::Zoom(_) => {
                self.focus_address = false;
                self.focus();
                if let Some(view) = self.active_tab().and_then(|t| t.view.as_ref()) {
                    let done = match shortcut {
                        Shortcut::Zoom(step) => view.zoom(step),
                        Shortcut::Find => view.find(),
                        _ => view.print(),
                    };
                    if let Err(error) = done {
                        log::error(&format!("{shortcut:?}: {error}"));
                    }
                }
            },
            Shortcut::Fullscreen => {
                if let Some(window) = &self.window {
                    let on = window.fullscreen().is_none();
                    window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                }
            },
        }
    }

    fn on_ready(&mut self, id: TabId, ready: Result<ICoreWebView2Controller>) {
        let Some(environment) = self.environment.clone() else { return };
        let shared = self.shared.clone();
        let active = id == self.active;
        let Some(tab) = self.tab(id) else {
            // Se cerró mientras se creaba.
            if let Ok(controller) = ready {
                let _ = unsafe { controller.Close() };
            }
            return;
        };
        tab.creating = false;
        let connected = ready.and_then(|controller| View::new(environment, controller)).and_then(|view| {
            unsafe { view.controller.SetIsVisible(false)? }; // la muestra `layout`
            view.set_mode(shared.settings.borrow()["modo"].as_str().unwrap_or_default());
            view.connect(id, &shared, &tab.state, tab.private)?;
            dismiss_popup(&shared, &view.controller)?;
            Ok(view)
        });
        let view = match connected {
            Ok(view) => view,
            Err(error) => {
                tab.loading = false;
                if let Some(pending) = tab.pending.take() {
                    pending.refuse();
                }
                log::error(&format!("No se pudo abrir la página: {error}"));
                if active {
                    self.shown = 0; // no dejar otra página bajo esta pestaña
                    self.layout();
                }
                return;
            },
        };
        match tab.pending.take() {
            Some(pending) => pending.accept(&view.web),
            None => view.navigate(&tab.url),
        }
        tab.view = Some(view);
        if tab.volume != 100 {
            self.mix(id, true); // se había descargado de la memoria
        }
        self.layout();
        if active {
            self.focus();
        }
    }

    fn on_bar_ready(&mut self, controller: ICoreWebView2Controller) -> Result<()> {
        let Some(environment) = self.environment.clone() else { return Ok(()) };
        let view = View::new(environment, controller)?;
        watch_keys(&self.shared, &view.controller, true)?;
        let shared = self.shared.clone();
        unsafe {
            let settings = view.web.Settings()?.cast::<ICoreWebView2Settings3>()?;
            settings.SetIsZoomControlEnabled(false)?;
            settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
            // La franja de pestañas hace de barra de título: arrastrar, doble clic y menú.
            settings.cast::<ICoreWebView2Settings9>()?.SetIsNonClientRegionSupportEnabled(true)?;
            // Los botones de la ventana están en la barra: si su proceso falla, se repone.
            view.web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |web, args| {
                    let (Some(web), Some(args)) = (web, args) else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED;
                    args.ProcessFailedKind(&mut kind)?;
                    log::error(&process_failure(&args)); // aquí llegan también los del motor entero
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                        web.Navigate(&HSTRING::from(pages::BAR))?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            view.web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args.filter(|a| text(|out| a.Source(out)) == pages::BAR) {
                        let message = text(|out| args.WebMessageAsJson(out));
                        shared.send(Msg::Bar(serde_json::from_str(&message).unwrap_or(Value::Null)));
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            view.set_mode(self.shared.settings.borrow()["modo"].as_str().unwrap_or_default());
        }
        serve_bar(&self.shared, &view)?;
        open_in_tabs(&self.shared, &view.web)?;
        dismiss_popup(&self.shared, &view.controller)?;
        extensions::start(&self.shared, &view.web, &self.extensions);
        self.bar = Some(view);
        self.layout();
        Ok(())
    }

    fn handle(&mut self, msg: Msg, event_loop: &ActiveEventLoop) {
        if self.quitting.is_some() {
            match msg {
                Msg::LoginsKept => self.stop_engine(),
                Msg::EngineExited => event_loop.exit(),
                _ => {},
            }
            return;
        }
        match msg {
            Msg::Environment(Ok(environment)) => {
                self.environment = Some(environment);
                extensions::look_for_updates(&self.extensions, &self.engine_version());
                self.create_controller(false, Msg::BarReady);
                self.wake(self.active);
                if let Some(side) = self.side {
                    self.wake(side);
                }
            },
            Msg::Environment(Err(error)) | Msg::BarReady(Err(error)) => {
                system::failure(self.hwnd(), &format!(
                    "FEROX no pudo iniciar WebView2, el motor web de Windows.\n\n{error}"
                ));
                event_loop.exit();
            },
            Msg::BarReady(Ok(controller)) => {
                if let Err(error) = self.on_bar_ready(controller) {
                    self.shared.send(Msg::BarReady(Err(error)));
                }
            },
            Msg::Bar(message) => self.on_bar(&message, event_loop),
            Msg::Page(id, message) if message["medir"] == true => {
                let shared = self.shared.clone();
                if let Some(environment) = &self.environment
                    && let Err(error) = processes(environment, move |list| shared.send(Msg::Memory(id, list)))
                {
                    log::error(&format!("No se pudo medir la memoria: {error}"));
                }
            },
            Msg::Page(_, message) if message["extension"].is_string() => {
                let id = message["extension"].as_str().unwrap_or_default();
                if message["orden"] == "quitar" {
                    return self.change_extension(id, true);
                }
                // La pregunta es de Windows: ninguna página puede contestarla.
                match extensions::question(id) {
                    Some(question) if system::confirm(self.hwnd(), &question) => self.change_extension(id, false),
                    Some(_) => self.shared.send(Msg::Extensions(None)),
                    None => self.shared.send(Msg::Extensions(Some("No se encuentra o no se entiende.".into()))),
                }
            },
            Msg::Install => self.download_extension(),
            Msg::Extensions(error) => {
                if let Some(error) = error {
                    system::failure(self.hwnd(), &format!("La extensión ha dado un error.\n{error}"));
                }
                self.extensions = extensions::installed();
                for view in self.tabs.iter().filter(|t| t.url == pages::EXTENSIONS).filter_map(|t| t.view.as_ref()) {
                    view.navigate(pages::EXTENSIONS);
                }
            },
            Msg::PopupReady(ready) => {
                if let Err(error) = ready.and_then(|controller| self.on_popup_ready(controller)) {
                    self.close_popup();
                    system::failure(self.hwnd(), &format!("No se pudo abrir la extensión.\n{error}"));
                }
            },
            Msg::PopupSize(width, height) => {
                self.popup_size = (width, height);
                self.place_popup();
            },
            // Al cambiar una por otra, el aviso de la vieja llega con la nueva ya puesta.
            Msg::PopupClosed if self.popup_since.elapsed() < Duration::from_millis(300) => {},
            Msg::PopupClosed => self.close_popup(),
            Msg::VolumeLoaded(Ok(())) => self.create_controller(false, Msg::VolumeReady),
            Msg::VolumeReady(ready) if self.quitting.is_none() => {
                if let Err(error) = ready.and_then(|controller| self.on_mixer_ready(controller)) {
                    self.no_volume(&error.to_string());
                }
            },
            Msg::VolumeReady(ready) => {
                let _ = ready.map(|controller| unsafe { controller.Close() });
            },
            Msg::VolumeOpen => {
                if let Some(mixer) = &self.mixer {
                    volume::start(mixer);
                    self.mixing = Mixing::Open;
                }
                let changed: Vec<TabId> = self.tabs.iter().filter(|t| t.volume != 100).map(|t| t.id).collect();
                changed.into_iter().for_each(|id| self.mix(id, true));
                self.rest_mixer();
            },
            Msg::VolumeLoaded(Err(error)) => self.no_volume(&error.to_string()),
            // Al arrastrar el mando fallan varias seguidas: basta un aviso.
            Msg::NoVolume(id, error) if self.tab(id).is_some_and(|t| t.volume != 100) => self.no_volume(&error),
            Msg::NoVolume(..) => {},
            Msg::NoVideo => system::message(self.hwnd(), "No hay ningún vídeo que se pueda sacar de esta página."),
            Msg::Page(_, message) if message["ajustes"].is_object() => {
                let mut chosen = settings::clean(&message["ajustes"]);
                // El color de la ventana lo calcula la barra, no la página.
                chosen["lienzo"] = self.shared.settings.borrow()["lienzo"].clone();
                self.shared.settings.replace(chosen);
                self.apply_settings();
            },
            Msg::Page(_, message) if message.get("imagen").is_some() => {
                if let Err(error) = settings::save_image(message["imagen"].as_str()) {
                    system::failure(self.hwnd(), &format!("No se pudo guardar la imagen.\n{error}"));
                }
            },
            Msg::Memory(id, list) => self.report_memory(id, &list),
            Msg::Page(_, message) if message["ver"].is_u64() => {
                self.focus_address = false;
                self.activate(message["ver"].as_u64().unwrap_or(0));
            },
            Msg::Page(_, message) if message.get("liberar").is_some() => {
                let only = message["liberar"].as_u64();
                let free: Vec<TabId> = self.tabs.iter()
                    .filter(|t| t.id != self.active && t.view.is_some() && !self.is_busy(t) && !t.state.keep.get())
                    .map(|t| t.id).filter(|id| only.is_none_or(|o| o == *id)).collect();
                free.into_iter().for_each(|id| self.discard(id));
            },
            Msg::Page(_, message) => {
                let mut store = self.shared.store.borrow_mut();
                if let Some(url) = message.get("borrar") {
                    store.forget(url.as_str());
                } else if let Some(url) = message["marcador"].as_str().filter(|u| store.is_bookmarked(u)) {
                    store.toggle_bookmark(url, "");
                }
            },
            Msg::Ready(id, ready) => self.on_ready(id, ready),
            Msg::Started(id) => {
                if let Some(tab) = self.tab(id) {
                    tab.loading = true;
                    let url = tab.state.url.borrow().clone();
                    if site(&url) != site(&tab.url) {
                        tab.icon.clear();
                    }
                    tab.url = url;
                }
            },
            Msg::Held(id, url) => {
                self.discard(id);
                if let Some(tab) = self.tab(id) {
                    tab.url = url;
                }
                self.wake(id);
            },
            Msg::Address(id) => {
                let shared = self.shared.clone();
                if let Some(tab) = self.tab(id).filter(|t| t.view.is_some()) {
                    let before = std::mem::replace(&mut tab.url, tab.state.url.borrow().clone());
                    // Webs que cambian de página sin cargar otra: lo oculto puede ser distinto.
                    let store = shared.store.borrow();
                    let own = store.hidden_in(&tab.url);
                    if !tab.loading
                        && own != store.hidden_in(&before)
                        && let Some(view) = &tab.view
                    {
                        view.hide_own(&own);
                    }
                    self.ad_checks.push((Instant::now() + Duration::from_secs(1), id));
                }
            },
            Msg::Title(id, title) => {
                let shared = self.shared.clone();
                if let Some(tab) = self.tab(id) {
                    tab.title = title;
                    if !tab.loading && !tab.private {
                        shared.store.borrow_mut().visit(&tab.url, &tab.title);
                    }
                }
            },
            Msg::Icon(id, icon) => {
                if let Some(tab) = self.tab(id) {
                    tab.icon = icon;
                }
            },
            Msg::Loaded(id, result) => {
                let engine = self.engine();
                let shared = self.shared.clone();
                let mut plain = None;
                // Sin vista es lo que queda de una página ya descargada.
                if let Some(tab) = self.tab(id).filter(|t| t.view.is_some()) {
                    tab.url = tab.state.url.borrow().clone();
                    let guess = tab.guess.clone().map(|g| (parse_address(&engine, &g), g));
                    // Solo si lo que falla es eso, y no una descarga o la página de antes.
                    if let (Err(error), Some((url, typed)), Some(view)) = (&result, guess, &tab.view)
                        && url.as_str() == tab.url
                    {
                        tab.guess = None;
                        match after_failure(*error) {
                            Retry::Search => return view.navigate(search_url(&engine, &typed).as_str()),
                            Retry::AskPlain => plain = Some(url),
                            Retry::Stay => {},
                        }
                    }
                    tab.loading = false;
                    if result.is_ok() {
                        if !tab.private {
                            shared.store.borrow_mut().visit(&tab.url, &tab.title);
                        }
                        if let Some(view) = &tab.view {
                            view.hide_ads(&shared, &tab.state);
                            if std::mem::take(&mut tab.restore_scroll) {
                                view.run(&format!("scrollTo(0, {})", tab.scroll));
                            }
                        }
                    }
                }
                if let Some(url) = plain {
                    self.ask_plain(id, &url);
                }
            },
            Msg::HideAds(id) => {
                self.hide_ads(id);
                let now = Instant::now();
                self.ad_checks.extend([2, 5].map(|s| (now + Duration::from_secs(s), id)));
            },
            Msg::NewWindow(opener, request) => {
                let url = text(|out| unsafe { request.args.Uri(out) });
                if request.popup
                    && let Some(tab) = self.tab(opener)
                {
                    tab.state.keep.set(true); // espera la respuesta de la emergente
                }
                self.focus_address = false;
                let background = request.background;
                let private = self.tab(opener).is_some_and(|t| t.private);
                self.open_from(Some(opener), &url, background, private, Some(request));
            },
            Msg::OpenLink(from, url, place) => {
                let private = place == Place::Private || self.tab(from).is_some_and(|t| t.private);
                let id = self.open_from(Some(from), &url, true, private, None);
                if place == Place::Side {
                    self.set_side(Some(id));
                }
            },
            Msg::Search(from, words) => {
                let private = self.tab(from).is_some_and(|t| t.private);
                self.focus_address = false;
                self.open_from(Some(from), search_url(&self.engine(), &words).as_str(), false, private, None);
            },
            Msg::Hide(id, point) => {
                let shared = self.shared.clone();
                if let Some(tab) = self.tab(id)
                    && site(&tab.url).is_some()
                    && let Some(view) = &tab.view
                {
                    view.choose_hidden(id, &shared, &point, tab.private);
                }
            },
            Msg::Hidden(id, chosen) => {
                let shared = self.shared.clone();
                if let Some(tab) = self.tab(id)
                    && let Some(selector) = chosen["selector"].as_str()
                {
                    let Some(view) = &tab.view else { return };
                    if tab.private {
                        return view.hide_once(selector); // sin dejar rastro en el disco
                    }
                    shared.store.borrow_mut().hide(&tab.url, selector, chosen["here"] == true);
                    view.hide_own(&shared.store.borrow().hidden_in(&tab.url));
                }
            },
            Msg::Unhide(id, all) => {
                let shared = self.shared.clone();
                if let Some(tab) = self.tab(id) {
                    shared.store.borrow_mut().unhide(&tab.url, all);
                    if let Some(view) = &tab.view {
                        view.hide_own(&shared.store.borrow().hidden_in(&tab.url));
                    }
                }
            },
            Msg::Fullscreen(id, on) => {
                if id == self.active && on != self.page_fullscreen {
                    self.page_fullscreen = on;
                    if let Some(window) = &self.window {
                        window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                    }
                    self.layout();
                }
            },
            Msg::Key(shortcut) => self.shortcut(shortcut, event_loop),
            Msg::CloseTab(id) => self.close_tab(id, event_loop),
            Msg::Crashed(id) => {
                let active = id == self.active;
                self.discard(id);
                if let Some(tab) = self.tab(id) {
                    // Si vuelve a fallar enseguida se queda en reposo, en vez de reintentar sin fin.
                    let again = tab.crashed.replace(Instant::now()).is_some_and(|t| t.elapsed().as_secs() < 30);
                    if active && !again {
                        self.wake(id);
                    }
                }
            },
            Msg::EngineDied => {
                if self.environment.take().is_none() {
                    return; // cada página avisa del mismo fallo
                }
                self.bar = None;
                self.bar_ready = false;
                self.close_mixer();
                for id in self.tabs.iter().map(|t| t.id).collect::<Vec<_>>() {
                    self.discard(id);
                    self.tab(id).expect("pestaña").creating = false;
                }
                if self.engine_started.elapsed().as_secs() < 10 {
                    self.shared.send(Msg::Environment(Err(windows::core::Error::empty())));
                } else {
                    self.start_engine();
                }
            },
            Msg::Scroll(id, y) => {
                if let Some(tab) = self.tab(id) {
                    tab.scroll = y;
                }
            },
            Msg::Changed | Msg::LoginsKept | Msg::EngineExited => {},
        }
    }

    fn hide_ads(&self, id: TabId) {
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id)
            && let Some(view) = &tab.view
        {
            view.hide_ads(&self.shared, &tab.state);
        }
    }

    /// Reposo: primero se detienen las páginas ocultas y después se descargan de la memoria.
    fn rest_tabs(&mut self) {
        let memory = system::memory_load();
        // Con un juego delante no se espera: las ocultas dejan de gastar procesador ya.
        let patience = if system::game_running(self.hwnd()) { 0.0 } else { 5.0 };
        let mut idle: Vec<(f64, TabId)> = Vec::new();
        for tab in self.tabs.iter().filter(|t| t.id != self.active && Some(t.id) != self.side) {
            let Some(view) = &tab.view else { continue };
            let minutes = tab.hidden_since.elapsed().as_secs_f64() / self.minute;
            if self.is_busy(tab) {
                continue;
            }
            if minutes >= patience && !tab.state.suspended.get() {
                view.suspend(&tab.state);
            }
            let back = flag(|out| unsafe { view.web.CanGoBack(out) });
            if !tab.state.keep.get() && should_discard(minutes, back, memory) {
                idle.push((minutes, tab.id));
            }
        }
        // De una en una, empezando por la más olvidada: así se puede ver si ya basta.
        idle.sort_by(|a, b| b.0.total_cmp(&a.0));
        if let Some((_, id)) = idle.first() {
            self.discard(*id);
        }
    }

    fn drain(&mut self, event_loop: &ActiveEventLoop) {
        while let Some(msg) = self.shared.next() {
            self.handle(msg, event_loop);
        }
        self.refresh_bar();
        if self.bar_ready && self.quitting.is_none() {
            disk::notices().iter().for_each(|notice| system::message(self.hwnd(), notice));
        }
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        self.session = load_session();
        let side = |i: usize, default: f64| self.session["size"][i].as_f64().unwrap_or(default).clamp(480.0, 8000.0);
        let icon = Icon::from_resource(1, None).ok();
        let attributes = Window::default_attributes()
            .with_title("FEROX")
            .with_window_icon(icon)
            .with_min_inner_size(LogicalSize::new(480.0, 320.0))
            .with_inner_size(LogicalSize::new(side(0, 1280.0), side(1, 800.0)))
            .with_maximized(self.session["maximized"].as_bool().unwrap_or(false));
        match event_loop.create_window(attributes) {
            Ok(window) => self.window = Some(window),
            Err(error) => {
                system::failure(HWND::default(), &format!("No se pudo crear la ventana: {error}"));
                event_loop.exit();
                return;
            },
        }
        system::extend_into_title(self.hwnd());
        self.set_background();
        self.apply_settings();
        self.restore_session();
        let urls = std::mem::take(&mut self.urls);
        self.open_received(urls);
        if self.tabs.is_empty() {
            self.open_new_tab();
        }
        self.start_engine();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, wake: Wake) {
        match wake {
            Wake::Queue => {},
            Wake::Open(urls) => {
                if self.quitting.is_some() {
                    self.reopen = Some(urls);
                    return;
                }
                self.open_received(urls);
                if let Some(window) = &self.window {
                    window.set_minimized(false);
                    window.focus_window();
                }
            },
            Wake::Downloaded(id, result) if self.quitting.is_none() => self.on_downloaded(&id, result),
            Wake::Updated(version) => self.updated = Some(version),
            Wake::Filters if self.quitting.is_none() => {
                let _ = self.shared.shields.set(Shields::load());
                let held: Vec<TabId> = self.tabs.iter().filter(|t| t.loading).map(|t| t.id).collect();
                held.into_iter().for_each(|id| self.wake(id));
            },
            Wake::Filters => {},
            Wake::Downloaded(..) => {}, // `prepare` la borra al volver a abrir
        }
        self.drain(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.quit(event_loop),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.layout();
                self.refresh_bar(); // el botón de maximizar cambia de dibujo
            },
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                // De la ventana solo se ve la separación entre las dos páginas.
                self.resizing = state == ElementState::Pressed && self.side.is_some();
            },
            WindowEvent::CursorMoved { position, .. } if self.resizing => {
                if let Some(window) = &self.window {
                    let scale = window.scale_factor();
                    let right = f64::from(window.inner_size().width) / scale - position.x / scale - GAP / 2.0;
                    self.side_width = right.max(SIDE_MIN);
                    self.layout();
                }
            },
            WindowEvent::Moved(_) => {
                // Los menús y listas de la página se colocan según la posición de la ventana.
                let active = self.active_tab().and_then(|t| t.view.as_ref());
                for view in self.bar.iter().chain(active) {
                    let _ = unsafe { view.controller.NotifyParentWindowPositionChanged() };
                }
            },
            WindowEvent::Focused(true) => self.focus(),
            _ => {},
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(limit) = self.quitting {
            if now >= limit {
                event_loop.exit();
            }
            if self.engine_id != 0 {
                system::close_loose_windows(self.engine_id); // una extensión puede abrir otra al final
            }
            let again = now + Duration::from_millis(300);
            return event_loop.set_control_flow(ControlFlow::WaitUntil(limit.min(again)));
        }
        if now >= self.next_keep {
            // Cada dos minutos, por si se apaga el PC sin cerrar FEROX.
            self.next_keep = now + Duration::from_secs_f64(2.0 * self.minute);
            if let Some(bar) = &self.bar {
                bar.keep_logins(|| ());
            }
        }
        let (due, later) = std::mem::take(&mut self.ad_checks).into_iter().partition(|(at, _)| *at <= now);
        self.ad_checks = later;
        let due: Vec<(Instant, TabId)> = due;
        for (_, id) in due {
            self.hide_ads(id);
        }
        if now >= self.next_tick {
            self.next_tick = now + TICK;
            self.rest_tabs();
            self.save_session();
            self.refresh_bar();
        }
        let next = self.ad_checks.iter().map(|(at, _)| *at).chain([self.next_tick]).min();
        event_loop.set_control_flow(ControlFlow::WaitUntil(next.unwrap_or(self.next_tick)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_or_search() {
        for (input, expected) in [
            ("example.com", "https://example.com/"),
            ("http://a.b/c", "http://a.b/c"),
            ("localhost:3000", "http://localhost:3000/"),
            ("localhost.otro.com", "https://localhost.otro.com/"),
            ("about:blank", "about:blank"),
            ("192.168.1.1/admin", "http://192.168.1.1/admin"),
            ("1.1.1.1", "https://1.1.1.1/"),
            ("3.14", "https://search.brave.com/search?q=3.14"),
            (r"C:\Windows\win.ini", "file:///C:/Windows/win.ini"),
            ("rust", "https://search.brave.com/search?q=rust"),
            ("qué es a.b & c", "https://search.brave.com/search?q=qu%C3%A9+es+a.b+%26+c"),
        ] {
            assert_eq!(parse_address(settings::DEFAULT_SEARCH, input).as_str(), expected);
        }
    }

    #[test]
    fn a_bad_certificate_never_leads_to_plain_http() {
        for status in 0..=18 {
            let error = COREWEBVIEW2_WEB_ERROR_STATUS(status);
            let asks = matches!(status, 6 | 7 | 9 | 10 | 12); // sin respuesta o conexión cortada
            assert_eq!(after_failure(error) == Retry::AskPlain, asks, "error {status}");
        }
        assert_eq!(after_failure(COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED), Retry::Search);
    }

    #[test]
    fn other_programs_can_only_open_webs_and_files() {
        assert_eq!(external_address("https://a.test/x?y"), Some("https://a.test/x?y".into()));
        assert_eq!(external_address("javascript:alert(1)"), None);
        assert_eq!(external_address("--update-filters"), None);
        assert!(external_address("Cargo.toml").is_some_and(|u| u.starts_with("file:///")));
    }

    #[test]
    fn tabs_with_history_are_kept_longer() {
        assert!(!should_discard(59.0, false, 84) && should_discard(60.0, false, 84));
        assert!(!should_discard(239.0, true, 84) && should_discard(240.0, true, 84));
        assert!(!should_discard(9.0, false, 90) && should_discard(10.0, false, 90));
        assert!(!should_discard(30.0, true, 90) && should_discard(60.0, true, 90));
        assert!(should_discard(2.0, true, 95) && !should_discard(0.5, true, 95));
    }
}
