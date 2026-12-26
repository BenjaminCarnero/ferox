#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! FEROX: navegador ligero con el bloqueador de Brave sobre el WebView2 de Windows.

mod browser;
mod disk;
mod extensions;
mod log;
mod pages;
mod settings;
mod shields;
mod store;
mod system;
mod tab;
mod update;
mod volume;

use std::process::{Command, ExitCode};

#[cfg(all(feature = "pruebas", not(debug_assertions)))]
compile_error!("`pruebas` contesta sola a los avisos: solo vale para compilar sin --release");

use winit::event_loop::EventLoop;

fn update_filters_process() -> Command {
    let mut command = Command::new(std::env::current_exe().expect("ruta del ejecutable"));
    command.arg("--update-filters");
    command
}

fn report(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error(&error);
            ExitCode::FAILURE
        },
    }
}

fn main() -> ExitCode {
    log::watch_panics();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--update-filters") => return report(shields::update()),
        Some("--version") => {
            println!("{}", update::VERSION);
            return ExitCode::SUCCESS;
        },
        Some("--instalar") => return report(system::install()),
        _ => {},
    }
    let urls: Vec<String> = args.iter().filter_map(|a| browser::external_address(a)).collect();
    if system::hand_over(&urls) {
        return ExitCode::SUCCESS;
    }

    let event_loop = EventLoop::with_user_event().build().expect("bucle de eventos");
    let proxy = event_loop.create_proxy();
    // La primera vez se preparan con la ventana ya abierta; después se renuevan en segundo plano y
    // se usan en el siguiente arranque.
    let shields = shields::Shields::load().ok();
    if shields.is_none() {
        let sender = event_loop.create_proxy();
        std::thread::spawn(move || {
            let _ = update_filters_process().status();
            let _ = sender.send_event(tab::Wake::Filters);
        });
    } else if shields::is_stale() {
        let _ = update_filters_process().spawn();
    }
    let sender = event_loop.create_proxy();
    system::listen(move |urls| {
        let _ = sender.send_event(tab::Wake::Open(urls));
    });
    let sender = event_loop.create_proxy();
    update::watch(move |version| {
        let _ = sender.send_event(tab::Wake::Updated(version));
    });
    let mut app = browser::App::new(proxy, shields, urls);
    let result = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    if let Some(urls) = app.reopen {
        // Suelta el canal: si no, la ejecución nueva le pasaría el turno a esta, que ya se va.
        while system::hand_over(&[]) {}
        let _ = std::env::current_exe().and_then(|exe| Command::new(exe).args(urls).spawn());
    }
    report(result)
}
