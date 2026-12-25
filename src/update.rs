//! FEROX se actualiza solo: baja la versión nueva, comprueba que la firmó su autor y la deja puesta
//! para el siguiente arranque. Las versiones las prepara `publicar.ps1`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::Value;
use windows::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCryptDestroyKey,
    BCryptImportKeyPair, BCryptVerifySignature,
};

use crate::shields::{curl, quiet};
use crate::system::{sha256, swap};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const FEED: &str = "https://github.com/BenjaminCarnero/ferox/releases/latest/download/";
/// La mitad pública de la clave con la que firma `publicar.ps1`.
const KEY: &[u8] = include_bytes!("../assets/clave-publica.bin");
const LOOK_EVERY: Duration = Duration::from_secs(12 * 3600);

fn number(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn is_signed(data: &[u8], signature: &[u8]) -> bool {
    let mut key = BCRYPT_KEY_HANDLE::default();
    unsafe {
        if BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, None, BCRYPT_ECCPUBLIC_BLOB, &mut key, KEY, 0).is_err() {
            return false;
        }
        let good = BCryptVerifySignature(key, None, &sha256(data), signature, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(key);
        good
    }
}

/// Versión y resumen del ejecutable que anuncia `ferox.txt`: una línea con la firma y otra con los
/// datos. Nada de lo que diga vale si no está firmado.
fn announced(text: &str) -> Option<(String, String)> {
    let (signature, data) = text.split_once('\n')?;
    let signature = BASE64_STANDARD.decode(signature).ok()?;
    let found: Value = serde_json::from_str(data).ok().filter(|_| is_signed(data.as_bytes(), &signature))?;
    Some((found["version"].as_str()?.to_string(), found["sha256"].as_str()?.to_string()))
}

/// La dirección de las versiones y el programa que hay que cambiar. Solo se actualiza la copia
/// instalada, no una recién compilada; `FEROX_FEED` es para las pruebas.
fn target() -> Option<(String, PathBuf)> {
    let exe = env::current_exe().ok()?;
    if let Ok(feed) = env::var("FEROX_FEED") {
        return Some((feed, exe));
    }
    let installed = crate::system::installed_path().ok()?;
    exe.as_os_str().eq_ignore_ascii_case(&installed).then(|| (FEED.to_string(), exe))
}

/// Si hay una versión más nueva, la deja puesta y dice cuál es.
fn update(feed: &str, exe: &Path) -> Result<Option<String>, String> {
    let get = |name: &str| {
        let mut curl = curl();
        if feed.starts_with("http://127.0.0.1:") {
            curl.args(["--proto", "=http"]);
        }
        curl.args(["--retry", "2", "--max-time", "600", "--max-filesize", "209715200"]).arg(format!("{feed}{name}"));
        curl
    };
    let answer = get("ferox.txt").output().map_err(|e| e.to_string())?;
    if !answer.status.success() {
        return Err("no se pudo consultar si hay versión nueva".into());
    }
    let (version, hash) = announced(&String::from_utf8_lossy(&answer.stdout)).ok_or("la firma no es válida")?;
    if number(&version) <= number(VERSION) {
        return Ok(None); // tampoco se vuelve a una anterior, aunque esté firmada
    }
    let new = exe.with_extension("new.exe");
    let done = (|| {
        if !get("ferox.exe").arg("-o").arg(&new).status().map_err(|e| e.to_string())?.success() {
            return Err("no se pudo bajar la versión nueva".to_string());
        }
        let data = fs::read(&new).map_err(|e| e.to_string())?;
        let found: String = sha256(&data).iter().map(|b| format!("{b:02x}")).collect();
        if found != hash {
            return Err("la versión bajada no es la anunciada".into());
        }
        // Que arranque en este equipo antes de quitar la que funciona.
        let answer = quiet(&new).arg("--version").output().map_err(|e| e.to_string())?;
        if String::from_utf8_lossy(&answer.stdout).trim() != version {
            return Err("la versión nueva no arranca".into());
        }
        swap(&new, exe).map_err(|e| e.to_string())
    })();
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done.map(|()| Some(version))
}

/// Busca versiones en otro hilo, al arrancar y cada pocas horas, y avisa cuando deja una puesta.
pub fn watch(ready: impl Fn(String) + Send + 'static) {
    let Some((feed, exe)) = target() else { return };
    std::thread::spawn(move || {
        loop {
            match update(&feed, &exe) {
                Ok(Some(version)) => return ready(version),
                Ok(None) => {},
                Err(error) => crate::log::error(&format!("FEROX no se actualizó: {error}")),
            }
            std::thread::sleep(LOOK_EVERY);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Firmado con la clave de verdad: si esto falla, las copias instaladas no se actualizarán.
    const SIGNED: &str = "43kzQEL1mzaxFrYxkij6n7AWBEDNMN1noZLy6yR+ekSRQi4NFLPPiI3X5YvBAEv3eJZYmKQEPrtuFV5v0cN2pw==\n{\"version\":\"0.0.1\",\"sha256\":\"00\"}";

    #[test]
    fn only_signed_versions_count() {
        assert_eq!(announced(SIGNED), Some(("0.0.1".to_string(), "00".to_string())));
        assert_eq!(announced(&SIGNED.replace("0.0.1", "9.0.1")), None);
        assert_eq!(announced(&SIGNED[1..]), None);
        assert_eq!(announced("{\"version\":\"9.0.0\",\"sha256\":\"00\"}"), None);
        assert!(number("0.10.0") > number("0.9.9") && number("1.0") .is_none() && number("a.b.c").is_none());
    }
}
