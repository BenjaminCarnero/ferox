//! Lo propio de Windows: una sola ventana por perfil, menú nativo e instalación.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::{CloseHandle, COLORREF, ERROR_PIPE_CONNECTED, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, HDC, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA, DefSubclassProc,
    IShellLinkW, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, SHAppBarMessage,
    SHQueryUserNotificationState, SetWindowSubclass, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, DestroyMenu, EnumWindows, GWL_STYLE,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, IDYES, IsZoomed, MB_DEFBUTTON2,
    MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MF_SEPARATOR, MF_STRING, MessageBoxW,
    NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER, SM_CYCAPTION, SM_CYSIZEFRAME, SW_SHOWNORMAL,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetWindowPos, TPM_RETURNCMD, TPM_RIGHTALIGN, TRACK_POPUP_MENU_FLAGS, TrackPopupMenu, WM_ERASEBKGND, WM_NCCALCSIZE,
    WS_CAPTION,
};
use windows::core::{BOOL, HSTRING, Interface, PCSTR, PCWSTR, Result, w};

use crate::shields::data_dir;

fn pipe_name() -> String {
    let mut hash = DefaultHasher::new();
    data_dir().hash(&mut hash);
    std::env::var_os("USERNAME").hash(&mut hash);
    format!(r"\\.\pipe\ferox-{:016x}", hash.finish())
}

/// Entrega las direcciones al FEROX que ya esté abierto. Falso si no hay ninguno.
pub fn hand_over(urls: &[String]) -> bool {
    for _ in 0..20 {
        match std::fs::OpenOptions::new().write(true).open(pipe_name()) {
            Ok(mut pipe) => {
                // Permite que la ventana existente pase al frente.
                let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
                return pipe.write_all(urls.join("\n").as_bytes()).is_ok();
            },
            // 231: ocupada atendiendo a otro enlace; se reintenta un momento.
            Err(error) if error.raw_os_error() == Some(231) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            },
            Err(_) => return false,
        }
    }
    false
}

/// FEROX se está cerrando: lo que llegue lo abrirá una ejecución nueva.
pub static CLOSING: AtomicBool = AtomicBool::new(false);

/// Escucha las direcciones que manden otras ejecuciones de `ferox.exe`.
pub fn listen(open: impl Fn(Vec<String>) + Send + 'static) {
    std::thread::spawn(move || {
        let name = HSTRING::from(pipe_name());
        let pipe = unsafe {
            CreateNamedPipeW(
                &name,
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                65536,
                0,
                None,
            )
        };
        if pipe.is_invalid() {
            return;
        }
        // SAFETY: el descriptor es válido y pertenece solo a este hilo.
        let mut file = unsafe { std::fs::File::from_raw_handle(pipe.0) };
        loop {
            let connected = unsafe { ConnectNamedPipe(pipe, None) };
            if connected.is_err_and(|e| e.code() != ERROR_PIPE_CONNECTED.to_hresult()) {
                return;
            }
            let mut text = Vec::new();
            // Al cerrar el otro extremo, Windows avisa con un error en vez de fin de fichero.
            let _ = Read::by_ref(&mut file).take(65536).read_to_end(&mut text);
            open(String::from_utf8_lossy(&text).lines().map(str::to_string).collect());
            let _ = unsafe { DisconnectNamedPipe(pipe) };
            if CLOSING.load(Ordering::Relaxed) {
                return; // suelta el canal para esa ejecución nueva
            }
        }
    });
}

pub fn key_down(key: u16) -> bool {
    unsafe { GetKeyState(key.into()) < 0 }
}

/// Color (0xRRGGBB) de la ventana mientras no hay una página encima.
static BACKGROUND: AtomicU32 = AtomicU32::new(0);

pub fn set_background(window: HWND, [r, g, b]: [u8; 3]) {
    BACKGROUND.store(u32::from_be_bytes([0, r, g, b]), Ordering::Relaxed);
    let _ = unsafe { InvalidateRect(Some(window), None, true) };
}

pub fn background() -> [u8; 3] {
    let [_, r, g, b] = BACKGROUND.load(Ordering::Relaxed).to_be_bytes();
    [r, g, b]
}

/// Grosor del borde superior invisible con el que Windows deja estirar la ventana.
fn frame_height(window: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(window);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Lo que ocupaba la barra de título que quita `extend_into_title`.
pub fn title_height(window: HWND) -> i32 {
    frame_height(window) + unsafe { GetSystemMetricsForDpi(SM_CYCAPTION, GetDpiForWindow(window)) }
}

/// Quita la barra de título y conserva los bordes, la sombra y el acople de Windows.
pub fn extend_into_title(window: HWND) {
    unsafe {
        let _ = SetWindowSubclass(window, Some(frame_events), 1, 0);
        let keep = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(window, None, 0, 0, 0, 0, keep);
    }
}

/// Una barra de tareas que se oculta sola no reaparece si la ventana tapa todo su borde.
fn leave_taskbar_edge(window: HWND, area: &mut RECT) {
    const GAP: i32 = 2;
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor) };
    let hides = |edge| {
        let mut bar = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            uEdge: edge,
            rc: monitor.rcMonitor,
            ..Default::default()
        };
        unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0 }
    };
    area.left += if hides(ABE_LEFT) { GAP } else { 0 };
    area.top += if hides(ABE_TOP) { GAP } else { 0 };
    area.right -= if hides(ABE_RIGHT) { GAP } else { 0 };
    area.bottom -= if hides(ABE_BOTTOM) { GAP } else { 0 };
}

unsafe extern "system" fn frame_events(
    window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize,
) -> LRESULT {
    unsafe {
        // A pantalla completa la ventana no tiene título que quitar.
        let titled = GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        if message == WM_NCCALCSIZE && wparam.0 != 0 && titled {
            // SAFETY: con `wparam` distinto de cero, Windows pasa aquí un NCCALCSIZE_PARAMS.
            let area = lparam.0 as *mut NCCALCSIZE_PARAMS;
            let top = (*area).rgrc[0].top;
            let result = DefSubclassProc(window, message, wparam, lparam);
            (*area).rgrc[0].top = top;
            if IsZoomed(window).as_bool() {
                // Maximizada, el borde superior queda fuera de la pantalla.
                (*area).rgrc[0].top += frame_height(window);
                leave_taskbar_edge(window, &mut (*area).rgrc[0]);
            }
            return result;
        }
        if message == WM_ERASEBKGND {
            let [r, g, b] = background();
            let mut area = RECT::default();
            let _ = GetClientRect(window, &mut area);
            let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([r, g, b, 0])));
            FillRect(HDC(wparam.0 as *mut _), &area, brush);
            let _ = DeleteObject(brush.into());
            return LRESULT(1);
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

/// Menús nativos claros u oscuros. Windows no documenta esta función, pero la usan sus propios
/// programas; si un día falta, los menús salen claros.
pub fn set_menu_theme(mode: &str) {
    let mode = match mode {
        "oscuro" => 2,
        "claro" => 3,
        _ => 1, // como el sistema
    };
    unsafe {
        let Ok(theme) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        let find = |number: usize| GetProcAddress(theme, PCSTR(number as *const u8));
        if let (Some(set), Some(flush)) = (find(135), find(136)) {
            // SAFETY: SetPreferredAppMode(int) -> int y FlushMenuThemes(), desde Windows 10 1903.
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            set(mode);
            flush();
        }
    }
}

/// Menú nativo junto al cursor, hacia la izquierda si `left`. Devuelve el índice elegido; un
/// texto vacío es un separador.
pub fn menu(window: HWND, items: &[&str], left: bool) -> Option<usize> {
    #[cfg(feature = "pruebas")]
    if std::env::var_os("FEROX_PRUEBA").is_some() {
        answer(&format!("menú {items:?}"));
        let chosen = std::fs::read_to_string(crate::shields::data_dir().join("elige.txt")).ok()?;
        return items.iter().position(|item| item.starts_with(&chosen));
    }
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (i, item) in items.iter().enumerate() {
            let flags = if item.is_empty() { MF_SEPARATOR } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(*item));
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window);
        let side = if left { TPM_RIGHTALIGN } else { TRACK_POPUP_MENU_FLAGS(0) };
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | side, at.x, at.y, None, window, None);
        let _ = DestroyMenu(menu);
        usize::try_from(picked.0).ok()?.checked_sub(1)
    }
}

/// Cierra las ventanas sueltas del motor (las abren las extensiones): con una viva, no termina.
pub fn close_loose_windows(engine: u32) {
    unsafe extern "system" fn close(window: HWND, engine: LPARAM) -> BOOL {
        let mut owner = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut owner));
            if owner as isize == engine.0 && IsWindowVisible(window).as_bool() {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    let _ = unsafe { EnumWindows(Some(close), LPARAM(engine as isize)) };
}

/// En las pruebas no hay quien pulse: anota el aviso y contesta lo que diga `respuesta.txt`.
#[cfg(feature = "pruebas")]
fn answer(text: &str) -> bool {
    use std::io::Write;
    let dir = crate::shields::data_dir();
    let log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("avisos.txt"));
    let _ = log.and_then(|mut f| writeln!(f, "{}", text.replace('\n', " ")));
    std::fs::read_to_string(dir.join("respuesta.txt")).is_ok_and(|t| t.trim() == "si")
}

pub fn message(window: HWND, text: &str) {
    #[cfg(feature = "pruebas")]
    if std::env::var_os("FEROX_PRUEBA").is_some() {
        answer(text);
        return;
    }
    unsafe { MessageBoxW(Some(window), &HSTRING::from(text), w!("FEROX"), MB_OK | MB_ICONINFORMATION) };
}

/// Un aviso de que algo ha fallado: además queda en el registro.
pub fn failure(window: HWND, text: &str) {
    crate::log::error(text);
    message(window, text);
}

pub fn confirm(window: HWND, text: &str) -> bool {
    #[cfg(feature = "pruebas")]
    if std::env::var_os("FEROX_PRUEBA").is_some() {
        return answer(text);
    }
    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
    unsafe { MessageBoxW(Some(window), &HSTRING::from(text), w!("FEROX"), style) == IDYES }
}

/// Porcentaje de memoria física en uso en todo el equipo.
pub fn memory_load() -> u32 {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    match unsafe { GlobalMemoryStatusEx(&mut status) } {
        Ok(()) => status.dwMemoryLoad,
        Err(_) => 0,
    }
}

/// Memoria física propia de un proceso, en bytes: la que se libera al cerrarlo.
pub fn process_memory(id: u32) -> usize {
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS_EX2 { cb: size, ..Default::default() };
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) else { return 0 };
        let _ = K32GetProcessMemoryInfo(process, (&raw mut memory).cast(), size);
        let _ = CloseHandle(process);
    }
    memory.PrivateWorkingSetSize
}

/// Hay un juego u otro programa a pantalla completa delante de FEROX.
pub fn game_running(own: HWND) -> bool {
    unsafe {
        let front = GetForegroundWindow();
        !front.is_invalid() // sin ninguna delante: equipo bloqueado
            && front != own
            && SHQueryUserNotificationState()
                .is_ok_and(|s| s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN)
    }
}

/// Abre Configuración en la ficha de FEROX: Windows solo deja que lo elija la persona.
pub fn open_default_apps() {
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:defaultapps?registeredAppUser=FEROX"),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

fn set_key(path: &str, name: &str, value: &str) -> Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let name = HSTRING::from(name);
    let name = if name.is_empty() { PCWSTR::null() } else { PCWSTR(name.as_ptr()) };
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            name,
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
        .ok()
    }
}

/// SHA-256 con las funciones de Windows.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hash = [0; 32];
    // Con el algoritmo y el tamaño fijos no puede fallar.
    let _ = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) };
    hash
}

pub fn installed_path() -> std::result::Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("falta LOCALAPPDATA")?;
    Ok(PathBuf::from(local).join(r"Programs\Ferox\ferox.exe"))
}

/// Pone `new` en el lugar de `exe`. Un ejecutable en uso no se puede sobrescribir, pero sí apartar.
pub fn swap(new: &std::path::Path, exe: &std::path::Path) -> std::io::Result<()> {
    let old = exe.with_extension("old.exe");
    if exe.exists() {
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old)?;
    }
    std::fs::rename(new, exe).inspect_err(|_| {
        let _ = std::fs::rename(&old, exe); // nunca se queda sin programa
    })
}

/// Copia el programa a la carpeta del usuario, lo anuncia como navegador y crea accesos directos.
pub fn install() -> std::result::Result<(), String> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from).ok_or(format!("falta {name}"));
    let exe = installed_path()?;
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    if current != exe {
        let new = exe.with_extension("new.exe");
        std::fs::create_dir_all(exe.parent().unwrap_or(&exe)).map_err(|e| e.to_string())?;
        std::fs::copy(&current, &new)
            .and_then(|_| swap(&new, &exe))
            .map_err(|e| format!("{}: {e}", exe.display()))?;
    }
    let path = exe.display().to_string();
    register(&path).map_err(|e| e.to_string())?;
    let start = var("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs\FEROX.lnk");
    shortcut(&path, &start).map_err(|e| e.to_string())
}

fn register(exe: &str) -> Result<()> {
    let icon = format!("{exe},0");
    let class = r"Software\Classes\FeroxHTML";
    set_key(class, "", "Documento web de FEROX")?;
    set_key(&format!(r"{class}\DefaultIcon"), "", &icon)?;
    set_key(&format!(r"{class}\shell\open\command"), "", &format!("\"{exe}\" \"%1\""))?;
    let client = r"Software\Clients\StartMenuInternet\FEROX";
    set_key(client, "", "FEROX")?;
    set_key(&format!(r"{client}\DefaultIcon"), "", &icon)?;
    set_key(&format!(r"{client}\shell\open\command"), "", &format!("\"{exe}\""))?;
    let capabilities = format!(r"{client}\Capabilities");
    set_key(&capabilities, "ApplicationName", "FEROX")?;
    set_key(&capabilities, "ApplicationDescription", "Browse free. Stay protected.")?;
    set_key(&capabilities, "ApplicationIcon", &icon)?;
    set_key(&format!(r"{capabilities}\StartMenu"), "StartMenuInternet", "FEROX")?;
    for scheme in ["http", "https"] {
        set_key(&format!(r"{capabilities}\URLAssociations"), scheme, "FeroxHTML")?;
    }
    for extension in [".htm", ".html"] {
        set_key(&format!(r"{capabilities}\FileAssociations"), extension, "FeroxHTML")?;
    }
    set_key(r"Software\RegisteredApplications", "FEROX", &capabilities)
}

fn shortcut(exe: &str, path: &std::path::Path) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        link.SetDescription(w!("Browse free. Stay protected."))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(path), true)
    }
}

