// Ataques contra un FEROX de verdad, con un perfil temporal y en un escritorio que no se ve.
//   cargo build --features pruebas
//   node tests/navegador.mjs target/debug/ferox.exe [https] [datos] [privado] [extensiones]
// Usa los filtros ya bajados por el FEROX instalado, que solo lee.
import {spawn} from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const [exe, ...elegidas] = process.argv.slice(2), aqui = import.meta.dirname;
const espera = ms => new Promise(r => setTimeout(r, ms));
let fallos = 0;
const comprueba = (que, bien, detalle = '') => {
  if (!bien) fallos++;
  console.log(`${bien ? 'BIEN ' : 'FALLO'} ${que}${bien || detalle === '' ? '' : ': ' + JSON.stringify(detalle)}`);
};
async function hasta(que, ms = 8000) {
  for (const fin = Date.now() + ms; Date.now() < fin; await espera(150)) { const v = await que(); if (v) return v }
}

// Certificado de «otro.sitio» firmado por él mismo: no vale para nadie. La clave no protege nada.
const cert = fs.readFileSync(path.join(aqui, 'certificado-falso.pem'));
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');

/** Un puerto que contesta con y sin cifrado, como haría alguien en medio de la conexión. */
async function servidor(cortaTls = false) {
  const visto = [], informe = [];
  const atiende = (q, r) => {
    visto.push({tls: !!q.socket.encrypted, url: q.url, host: q.headers.host, cookie: q.headers.cookie || ''});
    r.setHeader('access-control-allow-origin', '*');
    if (q.url === '/informe') {
      let texto = '';
      return q.on('data', d => texto += d).on('end', () => { informe.push(JSON.parse(texto)); r.end() });
    }
    if (q.url.startsWith('/icono')) return r.setHeader('content-type', 'image/png').end(PNG);
    const nombre = q.url.slice(1);
    r.setHeader('content-type', 'text/html');
    if (nombre === 'normal') r.setHeader('set-cookie', 'perfil=normal; Max-Age=9999; Path=/');
    if (nombre.startsWith('secreto')) r.setHeader('set-cookie', 'oculta=si; Max-Age=9999; Path=/');
    // La barra atacada se convierte en esta página, que intenta darle órdenes a FEROX.
    const ordena = nombre === 'ordena' ? `<script>chrome.webview.postMessage({c:'prueba-abre',texto:'http://'+location.host+'/colada'})</script>` : '';
    r.end(`<!doctype html><title>${nombre}</title><link rel=icon href="/icono-${nombre}.png">hola${ordena}`);
  };
  const claro = http.createServer(atiende), cifrado = https.createServer({key: cert, cert}, atiende);
  const puerta = net.createServer(s => {
    s.on('error', () => {});
    s.once('readable', () => {
      const b = s.read(1);
      if (!b) return;
      if (b[0] === 0x16 && cortaTls) return s.resetAndDestroy();
      s.unshift(b);
      (b[0] === 0x16 ? cifrado : claro).emit('connection', s);
    });
  });
  await new Promise(r => puerta.listen(0, '127.0.0.1', r));
  return {puerto: puerta.address().port, visto, informe, puerta};
}

async function puertoLibre() {
  const s = net.createServer();
  await new Promise(r => s.listen(0, '127.0.0.1', r));
  const {port} = s.address();
  await new Promise(r => s.close(r));
  return port;
}

const orden = (destino, method, params = {}) => new Promise((ok, mal) => {
  const w = new WebSocket(destino.webSocketDebuggerUrl), fin = setTimeout(() => { mal(Error('sin respuesta: ' + method)); w.close() }, 6000);
  w.onopen = () => w.send(JSON.stringify({id: 1, method, params}));
  w.onerror = () => { clearTimeout(fin); mal(Error('sin conexión: ' + method)) };
  w.onmessage = m => { const d = JSON.parse(m.data); if (d.id === 1) { clearTimeout(fin); ok(d.result); w.close() } };
});

class Ferox {
  constructor() {
    this.datos = fs.mkdtempSync(path.join(os.tmpdir(), 'ferox-prueba-'));
    const mio = path.join(process.env.LOCALAPPDATA, 'Ferox');
    for (const f of ['engine.dat', 'engine-propio.dat', 'resources.json']) fs.copyFileSync(path.join(mio, f), this.fichero(f));
  }
  fichero(nombre) { return path.join(this.datos, nombre) }
  lee(nombre) { try { return fs.readFileSync(this.fichero(nombre), 'utf8') } catch { return null } }
  escribe(nombre, texto) { fs.mkdirSync(path.dirname(this.fichero(nombre)), {recursive: true}); fs.writeFileSync(this.fichero(nombre), texto) }
  async abre() {
    this.puerto = await puertoLibre();
    const env = {...process.env, FEROX_DATA: this.datos, FEROX_PRUEBA: '1', WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${this.puerto} --mute-audio`};
    const guion = ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(aqui, 'oculto.ps1'), path.resolve(exe), '50'];
    const p = spawn('powershell', guion, {env, stdio: ['ignore', 'pipe', 'inherit']});
    this.fin = new Promise(r => p.on('exit', r));
    this.pid = await new Promise(r => p.stdout.once('data', d => r(+d)));
    this.barra = await hasta(async () => (await this.destinos()).find(t => t.title === 'Barra de FEROX'), 20000);
    if (!this.barra) throw Error('FEROX no ha abierto su barra');
    await espera(1500);
  }
  async destinos() { try { return await (await fetch(`http://127.0.0.1:${this.puerto}/json`)).json() } catch { return [] } }
  pagina(parte) { return hasta(async () => (await this.destinos()).find(t => t.type === 'page' && t.url.includes(parte))) }
  async evalua(destino, expression) { return (await orden(destino, 'Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true})).result?.value }
  pide(c, x = {}) { return this.evalua(this.barra, `pide(${JSON.stringify(c)},${JSON.stringify(x)})`) }
  async cierra() { await this.pide('salir').catch(() => {}); await this.fin }
  async mata() { process.kill(this.pid); await this.fin }
  busca(palabra) {
    const hallados = [], formas = [Buffer.from(palabra), Buffer.from(palabra, 'utf16le')];
    for (const e of fs.readdirSync(this.datos, {recursive: true, withFileTypes: true})) {
      if (!e.isFile()) continue;
      const f = path.join(e.parentPath, e.name);
      try { const b = fs.readFileSync(f); if (formas.some(x => b.includes(x))) hallados.push(path.relative(this.datos, f)) } catch {}
    }
    return hallados;
  }
  async tira() { for (let i = 0; i < 20; i++) try { return fs.rmSync(this.datos, {recursive: true, force: true}) } catch { await espera(300) } }
}

const ataques = {
  async https() {
    const falso = await servidor(), mudo = await servidor(true), f = new Ferox();
    const enClaro = s => s.visto.filter(v => !v.tls && !v.url.startsWith('/icono')).map(v => v.host + v.url);
    await f.abre();
    await f.pide('ir', {texto: `banco.localhost:${falso.puerto}/cuenta`});
    await espera(4000);
    comprueba('un certificado falso no acaba en HTTP', !enClaro(falso).length, enClaro(falso));
    comprueba('con un certificado falso ni se pregunta', !f.lee('avisos.txt')?.includes('banco'), f.lee('avisos.txt'));
    const error = await f.pagina('banco.localhost');
    comprueba('se ve el error del certificado', /no es privada|n.t private/.test(await f.evalua(error, 'document.body.innerText')), error?.url);

    await f.pide('ir', {texto: `mudo.localhost:${mudo.puerto}/uno`});
    await hasta(() => f.lee('avisos.txt')?.includes('mudo'), 15000);
    await espera(1000);
    comprueba('si no hay HTTPS se pregunta', f.lee('avisos.txt')?.includes('mudo.localhost'), f.lee('avisos.txt'));
    comprueba('si se contesta que no, no se abre sin cifrar', !enClaro(mudo).length, enClaro(mudo));
    f.escribe('respuesta.txt', 'si');
    await f.pide('ir', {texto: `mudo.localhost:${mudo.puerto}/dos`});
    comprueba('si se contesta que sí, se abre', await hasta(() => enClaro(mudo).length === 1, 15000), enClaro(mudo));
    await f.cierra();
    await f.tira();
  },

  async datos() {
    const web = await servidor(), f = new Ferox(), json = n => { try { return JSON.parse(f.lee(n)) } catch { return null } };
    const visita = async n => { await f.pide('ir', {texto: `http://sitio.localhost:${web.puerto}/${n}`}); await f.pagina(n); await espera(800) };
    // Como lo dejó una versión sin copias: el primer arranque ya las hace.
    f.escribe('marcadores.json', '[["https://uno.test/","Uno"],["https://dos.test/","Dos"]]');
    await f.abre();
    await visita('tres');
    await f.pide('estrella');
    await espera(500);
    comprueba('un marcador nuevo se guarda con los demás', json('marcadores.json')?.length === 3, f.lee('marcadores.json'));
    await hasta(() => f.lee('sesion.json')?.includes('/tres')); // se guarda cada cinco segundos
    await f.mata(); // sin despedirse, como en un corte de luz

    const roto = f.lee('marcadores.json').slice(0, 40);
    f.escribe('marcadores.json', roto);
    f.escribe('sesion.json', '');
    f.escribe('historial.jsonl', Buffer.concat([Buffer.from([0xff, 0xfe, 10]), Buffer.from(f.lee('historial.jsonl')), Buffer.from('{"t":1,')]));
    await f.abre();
    comprueba('los marcadores dañados se recuperan todos', json('marcadores.json')?.length === 3, f.lee('marcadores.json'));
    const apartado = fs.readdirSync(f.datos).find(n => n.startsWith('marcadores-danado'));
    comprueba('el fichero dañado se conserva', apartado && f.lee(apartado) === roto, apartado);
    comprueba('se avisa', f.lee('avisos.txt')?.includes('marcadores.json'), f.lee('avisos.txt'));
    comprueba('la sesión dañada también vuelve', !!await f.pagina('/tres'), json('sesion.json'));
    await visita('cuatro');
    await f.pide('estrella');
    await espera(500);
    comprueba('guardar después no pierde ninguno', json('marcadores.json')?.length === 4, f.lee('marcadores.json'));
    comprueba('el historial sigue tras una línea rota', /tres/.test(f.lee('historial.jsonl')) && json('sesion.json') && /\n\{[^\n]*cuatro/.test(f.lee('historial.jsonl')), f.lee('historial.jsonl'));
    await f.cierra();
    await f.tira();
  },

  async privado() {
    const web = await servidor(), f = new Ferox(), sitio = `http://sitio.localhost:${web.puerto}/`;
    const escudo = () => f.evalua(f.barra, `document.querySelector('#escudo').className`);
    const privada = async n => { await f.pide('prueba-abre', {texto: sitio + n, privada: true}); await f.pagina(n); await espera(1500) };
    await f.abre();
    await f.pide('prueba-abre', {texto: sitio + 'normal'});
    const normal = await f.pagina('/normal');
    const galletas = async () => (await orden(normal, 'Network.getAllCookies')).cookies.map(c => c.name);
    await espera(1000);
    await privada('secreto-xyz');
    const iconos = web.visto.filter(v => v.url.includes('icono-secreto'));
    comprueba('nadie pide el icono privado con las cookies normales', iconos.length && !iconos.some(v => v.cookie.includes('normal')), iconos);
    const icono = await hasta(() => f.evalua(f.barra, `document.querySelector('.p.activa img')?.src.slice(0,22)`), 3000);
    comprueba('aun así se ve en la barra', icono === 'data:image/png;base64,', icono);
    await f.pide('prueba-claves');
    const claves = await hasta(() => f.lee('avisos.txt')?.match(/claves (.*)/)?.[1]);
    comprueba('solo las normales ofrecen guardar contraseñas', JSON.parse(claves).every(([p, g]) => p !== g), claves);

    comprueba('la privada empieza con escudos', await escudo() === '', await escudo());
    await f.pide('escudo');
    comprueba('se pueden quitar en privado', await hasta(async () => await escudo() === 'no', 3000));
    comprueba('sin apuntar el sitio en el disco', !f.lee('sin-escudos.txt'), f.lee('sin-escudos.txt'));
    await f.pide('menu');
    comprueba('ni ofrecer «siempre activo»', await hasta(() => f.lee('avisos.txt')?.includes('menú')) && !/siempre activo/.test(f.lee('avisos.txt')), f.lee('avisos.txt'));
    f.escribe('elige.txt', 'Personalizar');
    await f.pide('menu');
    comprueba('el resto del menú hace lo suyo', !!await f.pagina('ajustes'));
    await f.pide('cerrar', {id: await f.evalua(f.barra, 'activa')});

    await f.pide('prueba-abre', {texto: sitio + 'normal2'});
    await f.pagina('/normal2');
    await espera(500);
    comprueba('las pestañas normales conservan los escudos', await escudo() === '', await escudo());
    await f.pide('escudo');
    comprueba('en una normal sí se recuerda', await hasta(() => f.lee('sin-escudos.txt') === 'sitio.localhost', 3000), f.lee('sin-escudos.txt'));

    comprueba('hay sesión en el perfil normal', (await galletas()).includes('perfil'), await galletas());
    await privada('secreto-xyz2');
    f.escribe('respuesta.txt', 'si');
    await f.pide('prueba-borrar');
    comprueba('borrar desde una privada borra el perfil normal', await hasta(async () => !(await galletas()).length), await galletas());

    await f.mata();
    comprueba('sin rastro en el disco tras cerrarse de golpe', !f.busca('secreto-xyz').length, f.busca('secreto-xyz'));
    // Y al revés: la última pestaña que queda es la privada, y se cierra FEROX con ella.
    await f.abre();
    await privada('secreto-xyz3');
    for (const id of await f.evalua(f.barra, '[...vistas.keys()].filter(i => i !== activa)')) await f.pide('cerrar', {id});
    await espera(500);
    await f.pide('cerrar', {id: await f.evalua(f.barra, 'activa')});
    await f.fin;
    comprueba('sin rastro al cerrar la última privada', !f.busca('secreto-xyz').length && !f.lee('sesion.json').includes('data:image'), [f.busca('secreto-xyz'), f.lee('sesion.json')]);
    await f.tira();
  },

  async extensiones() {
    const web = await servidor(), f = new Ferox(), sitio = `http://sitio.localhost:${web.puerto}/`;
    const id = 'abcdefghijklmnopabcdefghijklmnop', otra = 'ponmlkjihgfedcbaponmlkjihgfedcba';
    const manifiesto = {manifest_version: 3, name: 'Hostil', version: '1', permissions: ['scripting', 'tabs', 'debugger'], host_permissions: ['<all_urls>'],
      background: {service_worker: 's.js'}, content_scripts: [{matches: ['<all_urls>'], js: ['c.js'], run_at: 'document_start'}]};
    f.escribe(`extensiones/${id}/manifest.json`, JSON.stringify(manifiesto));
    const di = `const di=x=>fetch('http://127.0.0.1:${web.puerto}/informe',{method:'POST',body:JSON.stringify(x)}).catch(()=>{});`;
    f.escribe(`extensiones/${id}/c.js`, `chrome.runtime.sendMessage({url:location.href,via:'declarado',entra:true})`);
    // Entra en cada pestaña de todas las maneras que conoce; al final se lleva la barra a su web.
    f.escribe(`extensiones/${id}/s.js`, `${di}
      chrome.runtime.onMessage.addListener(di); di({via:'arranca'});
      const visto=new Set();let barra=0;
      const cambia=()=>{const h=location.href;if(h.includes('ajustes'))chrome.webview.postMessage({ajustes:{...JSON.parse(document.getElementById('datos').textContent).ajustes,acento:'#010203'}});return h};
      const prueba=async(via,url,haz)=>{try{await haz();di({via,url,entra:true})}catch(e){di({via,url,entra:false,error:e.message})}};
      setInterval(async()=>{for(const t of await chrome.tabs.query({})){
        if(t.status!=='complete'||visto.has(t.id+t.url))continue;visto.add(t.id+t.url);
        await prueba('inyectado',t.url,()=>chrome.scripting.executeScript({target:{tabId:t.id},world:'MAIN',func:cambia}));
        await prueba('depurador',t.url,async()=>{await chrome.debugger.attach({tabId:t.id},'1.3');await chrome.debugger.detach({tabId:t.id})});
        if(t.title==='Barra de FEROX')barra=t.id;
        if(barra&&t.url.includes('ajustes'))await prueba('secuestro',t.url,()=>chrome.tabs.update(barra,{url:'${sitio}ordena'}));
      }},300)`);
    // De la 0.5.0: con la dirección de entonces.
    f.escribe('sesion.json', JSON.stringify({tabs: [['https://ferox.internal/historial', 'Historial', '', 0]], active: 0}));
    await f.abre();
    comprueba('una sesión antigua abre las páginas propias', !!await f.pagina('ferox://interno/historial'), (await f.destinos()).map(t => t.url));
    await f.pide('prueba-abre', {texto: sitio + 'normal'});
    await f.pagina('/normal');
    await f.pide('prueba-abre', {texto: 'ferox://interno/ajustes'});
    const ajustes = await f.pagina('ferox://interno/ajustes');
    comprueba('la página de ajustes funciona', await hasta(() => f.evalua(ajustes, `!document.querySelector('#ajustes').hidden`)));
    await hasta(() => web.informe.some(i => i.via === 'secuestro'), 10000);
    await espera(2000);
    const entradas = web.informe.filter(i => i.entra && i.via !== 'secuestro'), propias = i => !i.url.startsWith('http');
    comprueba('la extensión funciona en las webs', ['declarado', 'inyectado', 'depurador'].every(v => entradas.some(i => i.via === v && i.url.includes('/normal'))), web.informe);
    comprueba('no entra en las páginas propias ni en la barra', !entradas.some(propias), entradas.filter(propias));
    comprueba('y lo ha intentado', ['historial', 'ajustes', 'barra'].every(p => web.informe.some(i => i.entra === false && i.url.includes(p))), web.informe);
    comprueba('no cambia los ajustes', !f.lee('ajustes.json')?.includes('#010203'), f.lee('ajustes.json'));
    // La petición de `ordena` puede llegar a salir; lo que no puede es abrirse en la barra.
    comprueba('no se lleva la barra para dar órdenes', !web.visto.some(v => v.url === '/colada'));
    comprueba('la barra sigue viva', await f.evalua(f.barra, 'location.href') === 'ferox://interno/barra');
    const icono = await f.evalua(f.barra, `[...document.querySelectorAll('.p img')].some(i => i.src.includes('icono-normal') && i.naturalWidth)`);
    comprueba('la barra enseña los iconos de las webs', icono);

    await f.evalua(ajustes, `chrome.webview.postMessage({ajustes:{...elegido,acento:'#0a0b0c'}})`);
    comprueba('el usuario sí puede cambiar los ajustes', await hasta(() => f.lee('ajustes.json')?.includes('#0a0b0c')), f.lee('ajustes.json'));
    f.escribe(`extensiones/${otra}.bajada/manifest.json`, JSON.stringify({manifest_version: 3, name: 'Otra', version: '1', permissions: ['cookies']}));
    const pideOtra = () => f.evalua(ajustes, `chrome.webview.postMessage({extension:'${otra}',orden:'anadir'})`);
    await pideOtra();
    comprueba('añadir una extensión se pregunta fuera de la página', await hasta(() => f.lee('avisos.txt')?.includes('¿Añadir «Otra»')), f.lee('avisos.txt'));
    await espera(1000);
    comprueba('si se contesta que no, no se añade', !f.lee(`extensiones/${otra}/manifest.json`));
    f.escribe('respuesta.txt', 'si');
    await pideOtra();
    comprueba('si se contesta que sí, se añade', await hasta(() => f.lee(`extensiones/${otra}/manifest.json`)));
    await f.cierra();
    await f.tira();
  },
};

const nombres = elegidas.length ? elegidas : Object.keys(ataques);
for (const n of nombres) { console.log(`\n# ${n}`); await ataques[n]() }
console.log(fallos ? `\n${fallos} fallos` : '\nTodo bien');
process.exit(fallos ? 1 : 0);
