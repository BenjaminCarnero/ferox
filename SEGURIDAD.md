# Reglas de seguridad de FEROX

Lo que el código tiene que seguir cumpliendo. `tests/navegador.mjs` lo comprueba con el navegador real.

## Conexiones

- Un error de certificado nunca lleva a la versión sin cifrar ni ofrece abrirla: se queda el aviso del motor.
- Si un sitio escrito sin `http://` no responde con HTTPS, se pregunta antes de abrirlo sin cifrar, con «No» por defecto.
- Un error que no se reconoce cuenta como error de certificado.

## Escudos

- Mientras los filtros se preparan por primera vez no se abre ninguna web ni sale su petición: espera y se abre sola. Si no se pueden preparar, se abre sin ellos y la barra lo dice.

## Programas de Windows

- `curl.exe` y `tar.exe` se llaman siempre con su ruta entera (`shields::windows_program`), nunca solo por el nombre.

## Datos del usuario

- Los ficheros JSON pasan por `disk::Json`: se comprueban al leer, se escriben enteros o nada y tienen copias.
- Uno dañado se aparta con otro nombre, no se borra. Uno que no se puede leer no se pisa.
- El historial no tiene copias: lo que se borra tiene que desaparecer.

## Registro de errores

- `errores.log` está en la carpeta de datos y no sale del equipo.
- `log::error` tacha las direcciones con `://` y la carpeta del usuario. Un servidor escrito suelto no lo reconoce: no se pone en el mensaje.
- El fallo de una página privada no se apunta.

## Pestañas privadas

- No escriben nada en el disco por su cuenta. Lo que se cambia en ellas (escudos, partes ocultas) vive en memoria.
- La barra es del perfil normal: nunca pide nada a la red en nombre de una pestaña privada.
- Guardar un marcador o un archivo desde una privada sí permanece: lo pide el usuario.

## Extensiones y páginas propias

Quién puede hacer qué:

| | Webs | Páginas propias y barra | Dar órdenes a FEROX |
|---|---|---|---|
| Web | la suya | no | solo pedir la instalación desde la tienda, y se pregunta |
| Extensión | las que diga su permiso | no | no |
| Página propia | no | sí | sí, las suyas |
| Barra | no | sí | sí |

- Las páginas propias y la barra viven en `ferox://interno/`. Los permisos de las extensiones no cubren ese esquema.
- Ninguna extensión recibe el permiso de depuración (`debugger`), tampoco las que ya estaban puestas: con él podían engancharse a una pestaña antes de que cargara y ejecutar código en una página propia. Las que lo necesitan no funcionan del todo, y se avisa al ponerlas.
- La vista de la barra no puede ir a otra dirección, y FEROX comprueba de dónde viene cada orden.
- Poner una extensión se pregunta siempre con un aviso de Windows, que ninguna página puede contestar.
- Una extensión con permiso para todas las webs lee lo que se escribe en ellas. Eso no lo evita FEROX: lo dice al ponerla.

## Ferox Vault (aún no existe)

- Página y origen propios, con una vista que no comparta perfil con las extensiones.
- Los secretos no pasan por la barra, los ajustes, la sesión ni los mensajes de otras páginas.
- Descifrar, copiar o rellenar se decide en Rust, con la bóveda abierta y un gesto del usuario. La página solo lo pide.
- Al rellenar, solo se entrega la clave de ese sitio, y nunca a una página sin cifrar o con error de certificado.
- Lo que se rellena en una web lo puede leer una extensión con permiso para esa web: hay que avisarlo.
