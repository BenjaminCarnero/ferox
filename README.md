# FEROX

Navegador ligero para Windows, escrito en Rust sobre WebView2. *Browse free. Stay protected.*

- Bloquea anuncios y rastreadores con el motor de Brave (`adblock`).
- Volumen de cada pestaña, del 0 al 600 %, en cualquier web.
- Oculta para siempre lo que no quieras ver de una web: clic derecho, «Ocultar esto…».
- Descarga de la memoria las pestañas que no usas.
- Admite extensiones: de la Chrome Web Store o copiadas de Brave, Chrome o Edge.
- Colores, fondo, buscador, vídeo flotante y dos pestañas a la vez.
- Se actualiza solo, y solo acepta versiones firmadas.

## Instalar

1. Baja `ferox.exe` de la [última versión](https://github.com/BenjaminCarnero/ferox/releases/latest).
2. Abre una terminal en esa carpeta y ejecuta `.\ferox.exe --instalar`. Se copia a tu carpeta de usuario, sin permisos de administrador, y crea un acceso en el menú Inicio.

Windows puede avisar de «editor desconocido»: el programa no lleva un certificado de Windows.

Si algo falla, queda apuntado en `%LOCALAPPDATA%\Ferox\errores.log`, sin las webs que visitas. Ese archivo no se envía a nadie.

FEROX no envía datos de uso, pero WebView2, el motor de Microsoft, [envía los que considera necesarios](https://learn.microsoft.com/microsoft-edge/webview2/concepts/data-privacy).

## Compilar

Con Rust 1.100 o posterior y las herramientas de C++ de Visual Studio: `cargo build --release`.

Para publicar una versión se sube `version` en `Cargo.toml`, se suben los cambios y se ejecuta `publicar.ps1 -Publicar`. Hace falta la clave privada, que no está en este repositorio.

Con el navegador de verdad, sin que se vea ninguna ventana (hace falta Node 24): `cargo build --features pruebas` y `node tests/navegador.mjs target/debug/ferox.exe`. Copia los filtros del FEROX instalado y baja una vez la 0.5.0, para probar que se actualiza bien. GitHub repite estas pruebas y `cargo test` en cada propuesta de cambios y en cada subida a `main`. Lo que protege FEROX y cómo está en [SEGURIDAD.md](SEGURIDAD.md).

## Licencia

El código de FEROX es [MPL-2.0](LICENSE). `assets/recursos-ublock.json` viene de [uBlock Origin](https://github.com/gorhill/uBlock) y es [GPL-3.0](LICENSE-GPL). Como va dentro del programa, `ferox.exe` se distribuye bajo la GPL-3.0.

FEROX no tiene relación con Brave, Google, Microsoft ni uBlock Origin.
