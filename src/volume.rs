//! Volumen de cada pestaña, del 0 al 600 %. El motor solo sabe silenciar, así que una página propia
//! y oculta capta lo que suena en la pestaña y lo saca con otra ganancia. Captar es cosa de
//! extensiones: esa página es de una que FEROX lleva dentro y carga la primera vez que hace falta.

use std::fs;
use std::rc::Rc;

use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{HSTRING, Result};

use crate::extensions::{loaded, profile};
use crate::shields::data_dir;
use crate::tab::{Msg, Shared, TabId, View, devtools};

/// Sale de `KEY`: así no depende de la carpeta.
pub const ID: &str = "hkfljomoegddiiminkhclnafahjnghae";
const KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAr7DC49MQlVXDMgOxFtXeJ8CmgilOOJnzvstvS2BoaYrJuYGRjvSIqLz96oMNqtRThnAaCqNmhj38p9hnoByzutcdZJ5q1IVqRxb4WGLx9UOFMKit9kPsgvzfoj7kvaua7cUwIBsVi0IRAAOPDEC8mn1f7uypUJseK0AzrlAWg+Cqcs1L4vmi3jUikn5bR4deROAi1d1gW6ONiMVS0yM+oGLMc0ApCLmcZgHxs6EhKYcaClvOWUdUV4BZhC9gTIfHheTMRiDJM8X4NmlfErQCcpoz2PFn+1MB9ZnQRQn/2OmbI/k6DLL7LIycLvRX4y7hpib1tv5t6n5zgD1tH5cl9QIDAQAB";
const MIXER: &str = include_str!("../assets/mezcla.js");
pub const MAX: u64 = 600;

/// Carga la extensión propia, si no lo está ya, y avisa con `Msg::VolumeLoaded`.
pub fn load(shared: &Rc<Shared>, web: &ICoreWebView2) -> Result<()> {
    let dir = data_dir().join("volumen");
    // `debugger` solo se usa para saber qué pestaña es cada página; no se conecta a ninguna.
    let manifest = json!({
        "manifest_version": 3, "name": "Volumen de FEROX", "version": "1", "key": KEY,
        "permissions": ["tabCapture", "debugger"],
    });
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("manifest.json"), manifest.to_string())?;
    fs::write(dir.join("mezcla.html"), "<!doctype html><title>Volumen de FEROX</title>")?;
    let (shared, target) = (shared.clone(), web.clone());
    loaded(web, move |found| {
        if found.iter().any(|(id, _)| id == ID) {
            return shared.send(Msg::VolumeLoaded(Ok(())));
        }
        let (added, failed) = (shared.clone(), shared.clone());
        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |result, _| {
            added.send(Msg::VolumeLoaded(result));
            Ok(())
        }));
        let path = HSTRING::from(dir.as_path());
        if let Err(error) = profile(&target).and_then(|p| unsafe { p.AddBrowserExtension(&path, &done) }) {
            failed.send(Msg::VolumeLoaded(Err(error)));
        }
    })
}

/// Abre la página que mezcla; `Msg::VolumeOpen` avisa de que ya admite órdenes.
pub fn open(shared: &Rc<Shared>, mixer: &View) -> Result<()> {
    let shared = shared.clone();
    unsafe {
        mixer.controller.SetIsVisible(false)?;
        mixer.web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, _| {
                shared.send(Msg::VolumeOpen);
                Ok(())
            })),
            &mut 0,
        )?;
    }
    mixer.navigate(&format!("chrome-extension://{ID}/mezcla.html"));
    Ok(())
}

pub fn start(mixer: &View) {
    mixer.run(MIXER);
}

/// Pone el volumen de una pestaña. `done`: es el definitivo, no un paso mientras se arrastra el mando.
pub fn set(shared: &Rc<Shared>, mixer: &View, tab: &View, id: TabId, percent: u64, done: bool) {
    let (shared, mixer) = (shared.clone(), mixer.web.clone());
    devtools(&tab.web, "Target.getTargetInfo", &json!({}), move |info| {
        let gain = percent as f64 / 100.0;
        let script = format!("volumen({}, {gain}, {done})", info["targetInfo"]["targetId"]);
        // Con gesto: sin él, el motor no deja sonar a una página recién abierta.
        let order = json!({"expression": script, "awaitPromise": true, "returnByValue": true, "userGesture": true});
        devtools(&mixer, "Runtime.evaluate", &order, move |answer: Value| {
            if let Some(error) = answer["result"]["value"].as_str().filter(|e| !e.is_empty()) {
                shared.send(Msg::NoVolume(id, error.to_string()));
            }
        });
    });
}
