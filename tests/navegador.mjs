// Ataques contra un FEROX de verdad, con un perfil temporal y en un escritorio que no se ve.
//   cargo build --features pruebas
//   node tests/navegador.mjs target/debug/ferox.exe [https] [datos] [privado] [extensiones] [volumen] [actualiza] [programas] [registro] [primera]
// Usa los filtros ya bajados por el FEROX instalado, que solo lee.
import {spawn, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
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
    const anuncio = nombre === 'anuncio' ? '<script src="https://securepubads.g.doubleclick.net/tag/js/gpt.js"></script>' : '';
    // La barra atacada se convierte en esta página, que intenta darle órdenes a FEROX.
    const ordena = nombre === 'ordena' ? `<script>chrome.webview.postMessage({c:'prueba-abre',texto:'http://'+location.host+'/colada'})</script>` : '';
    r.end(`<!doctype html><title>${nombre}</title><link rel=icon href="/icono-${nombre}.png">hola${ordena}${anuncio}`);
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
  constructor(filtros = true) {
    this.datos = fs.mkdtempSync(path.join(os.tmpdir(), 'ferox-prueba-'));
    if (filtros) this.ponFiltros();
  }
  ponFiltros() {
    const mio = path.join(process.env.LOCALAPPDATA, 'Ferox');
    for (const f of ['engine.dat', 'engine-propio.dat', 'resources.json']) fs.copyFileSync(path.join(mio, f), this.fichero(f));
  }
  fichero(nombre) { return path.join(this.datos, nombre) }
  lee(nombre) { try { return fs.readFileSync(this.fichero(nombre), 'utf8') } catch { return null } }
  escribe(nombre, texto) { fs.mkdirSync(path.dirname(this.fichero(nombre)), {recursive: true}); fs.writeFileSync(this.fichero(nombre), texto) }
  async abre(programa = exe) {
    this.puerto = await puertoLibre();
    const depura = `--remote-debugging-port=${this.puerto}`;
    const env = {...process.env, FEROX_DATA: this.datos, FEROX_PRUEBA: '1', WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: depura, ...this.env};
    // En GitHub todo corre como administrador, y entonces WebView2 no mira la variable: solo HKLM.
    if (process.env.GITHUB_ACTIONS) spawnSync('reg', ['add', 'HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments', '/v', '*', '/d', depura, '/f'], {stdio: ['ignore', 'ignore', 'inherit']});
    const guion = ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(aqui, 'oculto.ps1'), path.resolve(programa), '50'];
    const p = spawn('powershell', guion, {env, stdio: ['ignore', 'pipe', 'inherit']});
    this.fin = new Promise(r => p.on('exit', r));
    this.pid = await new Promise(r => p.stdout.once('data', d => r(+d)));
    this.barra = await hasta(async () => (await this.destinos()).find(t => t.title === 'Barra de FEROX'), 20000);
    if (!this.barra) throw Error('FEROX no ha abierto su barra: ' + JSON.stringify([await this.destinos(), this.lee('errores.log'), this.lee('avisos.txt'), fs.readdirSync(this.datos)]));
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
    const entro = via => web.informe.some(i => i.entra && i.via === via && i.url.includes('/normal'));
    await hasta(() => web.informe.some(i => i.via === 'secuestro') && ['declarado', 'inyectado'].every(entro) && web.informe.some(i => i.via === 'depurador'), 20000);
    await espera(2000);
    const entradas = web.informe.filter(i => i.entra && i.via !== 'secuestro'), propias = i => !i.url.startsWith('http');
    comprueba('la extensión funciona en las webs', ['declarado', 'inyectado'].every(entro), web.informe);
    comprueba('pero no puede depurar ninguna pestaña', !entradas.some(i => i.via === 'depurador') && !f.lee(`extensiones/${id}/manifest.json`).includes('debugger'), entradas);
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

  async volumen() {
    const web = await servidor(), f = new Ferox(), sitio = `http://sitio.localhost:${web.puerto}/`;
    const suena = async n => {
      await f.pide('prueba-abre', {texto: sitio + n});
      const p = await f.pagina('/' + n);
      await espera(800);
      // A -80 dB no se oye. Con `--mute-audio` tampoco lo oiría la página de mezcla.
      await orden(p, 'Runtime.evaluate', {userGesture: true, expression: `(() => { const c = new AudioContext(), o = c.createOscillator(), g = c.createGain(); g.gain.value = .0001; window.contexto = c; o.connect(g).connect(c.destination); o.start() })()`});
      return f.evalua(f.barra, 'activa');
    };
    await f.abre();
    const una = await suena('una'), otra = await suena('otra');
    const mezcla = () => f.destinos().then(d => d.find(t => t.url.endsWith('/mezcla.html')));
    comprueba('sin usarlo no hay página de mezcla', !await mezcla());
    await f.pide('volumen', {id: una, valor: 200, fin: true});
    const pagina = await hasta(mezcla);
    comprueba('al cambiar el volumen se abre', !!pagina, f.lee('avisos.txt'));
    await espera(2000);
    // Mide lo que entra y lo que sale de la ganancia de la otra pestaña.
    await f.evalua(pagina, `{ const crea = AudioContext.prototype.createGain;
      AudioContext.prototype.createGain = function () { const g = crea.call(this), a = this.createAnalyser(); g.connect(a); window.ultima = {g, a}; return g } }`);
    const nivel = () => f.evalua(pagina, `(() => { const {a} = ultima, d = new Float32Array(a.fftSize); a.getFloatTimeDomainData(d); return Math.sqrt(d.reduce((s, x) => s + x * x, 0) / d.length) })()`);
    const niveles = {};
    for (const valor of [100, 50, 600, 9999]) {
      if (valor === 100) await f.pide('volumen', {id: otra, valor: 101, fin: false}); // al 100 % justo no se capta
      else await f.pide('volumen', {id: otra, valor, fin: false});
      await espera(1500);
      niveles[valor] = await nivel();
    }
    const veces = (a, b) => niveles[a] / niveles[b];
    comprueba('al 50 % suena la mitad', Math.abs(veces(50, 100) - .5) < .05, niveles);
    comprueba('al 600 % suena seis veces más', Math.abs(veces(600, 100) - 6) < .3, niveles);
    comprueba('no pasa del 600 %', Math.abs(veces(9999, 600) - 1) < .05, niveles);
    await f.pide('sonido', {id: otra});
    await espera(1000);
    comprueba('silenciada no suena', await nivel() < niveles[50] / 100, await nivel());
    await f.pide('sonido', {id: otra});
    for (const id of [una, otra]) await f.pide('volumen', {id, valor: 100, fin: true});
    comprueba('todas al 100 %, la página de mezcla se cierra', await hasta(async () => !await mezcla()));
    comprueba('sin ningún aviso', !f.lee('avisos.txt'), f.lee('avisos.txt'));
    await f.cierra();
    await f.tira();
  },

  /** De la 0.5.0 publicada a esta, con un perfil temporal. Se baja una vez y se guarda. */
  async actualiza() {
    const web = await servidor(), f = new Ferox(), sitio = `http://sitio.localhost:${web.puerto}/`;
    const antes = path.join(os.tmpdir(), 'ferox-0.5.0.exe'), clave = Buffer.from('clave de prueba');
    // Con el identificador que sale de su clave, como las de la tienda: el motor la recuerda de un arranque a otro.
    const id = [...createHash('sha256').update(clave).digest('hex').slice(0, 32)].map(c => String.fromCharCode(97 + parseInt(c, 16))).join('');
    const buena = () => fs.existsSync(antes) && createHash('sha256').update(fs.readFileSync(antes)).digest('hex') === 'd05d332d0244b9879fa09acc248f83b69cf8dd8e18e16d279c1a213254b28cff';
    if (!buena()) fs.writeFileSync(antes, Buffer.from(await (await fetch('https://github.com/BenjaminCarnero/ferox/releases/download/v0.5.0/ferox.exe')).arrayBuffer()));
    if (!buena()) throw Error('la 0.5.0 bajada no es la publicada');
    f.escribe('ajustes.json', JSON.stringify({acento: '#0a0b0c', buscador: 'https://buscador.test/?q='}));
    f.escribe(`extensiones/${id}/manifest.json`, JSON.stringify({manifest_version: 3, name: 'Mía', version: '1', key: clave.toString('base64'),
      permissions: ['debugger'], background: {service_worker: 's.js'}, content_scripts: [{matches: ['<all_urls>'], js: ['c.js'], exclude_matches: ['https://ferox.internal/*']}]}));
    f.escribe(`extensiones/${id}/c.js`, `document.documentElement.dataset.mia = 'si'; chrome.runtime.sendMessage(0, r => document.documentElement.dataset.depura = r)`);
    f.escribe(`extensiones/${id}/s.js`, `chrome.runtime.onMessage.addListener((m, de, responde) => responde(chrome.debugger ? 'depura' : 'no'))`);
    const depura = p => hasta(() => f.evalua(p, 'document.documentElement.dataset.depura'));
    const datosWeb = p => f.evalua(p, `[localStorage.dato, document.cookie, document.documentElement.dataset.mia].join()`);
    await f.abre(antes);
    await f.pide('ir', {texto: sitio + 'normal'});
    const vieja = await f.pagina('/normal');
    await espera(1500);
    await f.evalua(vieja, `localStorage.dato = 'guardado'`);
    comprueba('antes la extensión podía depurar', await depura(vieja) === 'depura', await depura(vieja));
    await f.pide('estrella');
    await f.pide('escudo');
    await f.pide('nueva');
    await espera(1000);
    await f.pide('ir', {texto: 'https://ferox.internal/marcadores'});
    await espera(6000);
    await f.cierra();
    const ficheros = ['marcadores.json', 'historial.jsonl', 'ajustes.json', 'sin-escudos.txt'], previos = ficheros.map(n => f.lee(n));
    comprueba('la versión anterior dejó datos', previos.every(Boolean) && f.lee('sesion.json')?.includes('ferox.internal/marcadores'), [previos, f.lee('sesion.json')]);

    await f.abre();
    comprueba('vuelve la página propia que estaba abierta', !!await f.pagina('ferox://interno/marcadores'), (await f.destinos()).map(t => t.url));
    for (const [i, n] of ficheros.entries()) comprueba(`${n} sigue igual`, n === 'historial.jsonl' ? f.lee(n)?.startsWith(previos[i]) : f.lee(n) === previos[i], [previos[i], f.lee(n)]);
    const marcadas = await f.evalua(await f.pagina('ferox://interno/marcadores'), 'document.body.innerText');
    comprueba('los marcadores se ven', marcadas?.includes('/normal'), marcadas);
    await f.evalua(f.barra, `pide('activar',{id:[...vistas.keys()].find(i => i !== activa)})`);
    const nueva = await f.pagina('/normal');
    await espera(1500);
    comprueba('la web conserva sesión y datos, y la extensión funciona', await datosWeb(nueva) === 'guardado,perfil=normal,si', await datosWeb(nueva));
    comprueba('ahora ya no puede depurar', await depura(nueva) === 'no', await depura(nueva));
    comprueba('sin ningún aviso', !f.lee('avisos.txt'), f.lee('avisos.txt'));
    await f.cierra();
    await f.tira();
  },

  /** FEROX abierto desde Descargas, con programas ajenos al lado que se llaman como los de Windows. */
  async programas() {
    const f = new Ferox(), copia = f.fichero('ferox.exe');
    fs.copyFileSync(exe, copia);
    // No son programas: intentar arrancarlos da un error que se distingue de no tener red.
    for (const n of ['curl.exe', 'tar.exe']) f.escribe(n, 'intruso');
    const sinRed = {...process.env, FEROX_DATA: f.fichero('datos'), HTTPS_PROXY: 'http://127.0.0.1:1'};
    const {stderr} = spawnSync(copia, ['--update-filters'], {env: sinRed, encoding: 'utf8', windowsHide: true, timeout: 60000});
    comprueba('no ejecuta el curl.exe que hay en su carpeta', stderr.includes('no se pudo bajar'), stderr);
    await f.tira();
  },

  /** Primer arranque, sin filtros. Un intermediario retiene su descarga hasta que se le dice. */
  async primera() {
    const web = await servidor(), sitio = `http://sitio.localhost:${web.puerto}/`;
    const intermediario = async () => {
      const retenidas = [], p = http.createServer();
      let suelto = false;
      const niega = s => s.end('HTTP/1.1 403 Forbidden\r\n\r\n');
      p.on('connect', (q, s) => { s.on('error', () => {}); suelto ? niega(s) : retenidas.push(s) });
      await new Promise(r => p.listen(0, '127.0.0.1', r));
      return {retenidas, env: {HTTPS_PROXY: `http://127.0.0.1:${p.address().port}`}, suelta() { suelto = true; retenidas.forEach(niega) }};
    };
    const paginas = () => web.visto.filter(v => !v.url.startsWith('/icono')).map(v => v.url).sort();
    const escudo = f => f.evalua(f.barra, `document.querySelector('#escudo').textContent.trim()`);
    const pestanas = f => f.evalua(f.barra, `[...document.querySelectorAll('.p')].map(p => p.className + ' ' + p.title).join('|')`);

    const red = await intermediario(), f = new Ferox(false);
    f.env = red.env;
    // Una sesión de antes, con una web a la vista: tampoco se abre sin filtros.
    f.escribe('sesion.json', JSON.stringify({tabs: [[sitio + 'sesion', 'Sesión', '', 0], [sitio + 'dormida', 'Dormida', '', 0]], active: 0}));
    await f.abre();
    comprueba('la ventana se abre con los filtros a medio bajar', red.retenidas.length > 0 && !f.lee('engine.dat'));
    comprueba('y lo dice', await escudo(f) === 'preparando filtros…', await escudo(f));
    await f.pide('nueva');
    const nueva = await f.pagina('ferox://interno/');
    comprueba('las páginas propias ya funcionan', !!nueva);
    await f.pide('ir', {texto: sitio + 'anuncio'});
    await espera(500);
    await f.pide('prueba-abre', {texto: 'ferox://interno/marcadores'});
    await f.evalua(await f.pagina('marcadores'), `location.href = '${sitio}enlace'`).catch(() => {});
    await f.pide('prueba-abre', {texto: sitio + 'secreto', privada: true});
    await espera(2000);
    comprueba('ninguna web se abre todavía', !paginas().length, paginas());
    comprueba('se ve cuáles esperan', (await pestanas(f)).split('|').filter(p => p.includes('cargando') && !p.includes('dormida')).length === 4, await pestanas(f));

    // Otro FEROX que se abra a la vez espera a este en lugar de pisarle la descarga.
    const antes = red.retenidas.length, otro = spawn(path.resolve(exe), ['--update-filters'], {env: {...process.env, FEROX_DATA: f.datos, ...red.env}, stdio: 'ignore', windowsHide: true});
    const fin = new Promise(r => otro.on('exit', r));
    await espera(1500);
    comprueba('no se bajan dos veces a la vez', red.retenidas.length === antes && otro.exitCode === null, [antes, red.retenidas.length, otro.exitCode]);
    f.ponFiltros(); // como si hubieran llegado
    red.suelta();
    comprueba('al llegar los filtros se abren solas', await hasta(() => paginas().length === 4, 15000) && paginas().join() === '/anuncio,/enlace,/secreto,/sesion', paginas());
    comprueba('la segunda descarga termina sin repetir', await fin === 0, otro.exitCode);
    const anuncio = await f.evalua(f.barra, `[...vistas.keys()][2]`);
    await f.pide('activar', {id: anuncio});
    comprueba('con los anuncios bloqueados desde la primera carga', await hasta(async () => +await escudo(f) >= 1), await escudo(f));
    comprueba('y la dormida sigue dormida', (await pestanas(f)).split('|').some(p => p.includes('dormida')), await pestanas(f));
    await f.cierra();
    await f.tira();

    // Sin conexión no se puede proteger, pero tampoco se queda sin navegador.
    web.visto.length = 0;
    const sinRed = await intermediario(), g = new Ferox(false);
    g.env = sinRed.env;
    await g.abre();
    await g.pide('ir', {texto: sitio + 'normal'});
    await espera(1000);
    comprueba('sin red también espera', !paginas().length, paginas());
    sinRed.suelta();
    comprueba('si fallan, la web se abre', await hasta(() => paginas().includes('/normal'), 15000), paginas());
    comprueba('avisando de que no hay filtros', await hasta(async () => await escudo(g) === 'sin filtros'), await escudo(g));
    await g.cierra();
    await g.tira();
  },

  async registro() {
    const web = await servidor(), f = new Ferox(), sitio = `http://sitio.localhost:${web.puerto}/`;
    const lineas = () => (f.lee('errores.log') || '').split('\n').filter(Boolean);
    // FEROX apunta la caída y luego vuelve a pedir la página. Con el equipo cargado tarda más de seis segundos.
    const veces = n => web.visto.filter(v => v.url === n).length;
    const rompe = async n => {
      const p = await f.pagina(n);
      await hasta(() => veces(n));
      orden(p, 'Page.crash').catch(() => {});
      return hasta(() => veces(n) > 1, 20000);
    };
    f.escribe('marcadores.json', 'roto');
    await f.abre();
    comprueba('un fichero dañado queda apuntado', lineas().length === 1 && /^\d{4}(-\d\d){2} [\d:]{8} [\d.]+ .*marcadores\.json/.test(lineas()[0]), lineas());
    comprueba('sin el nombre del usuario', !f.lee('errores.log')?.includes(os.homedir()), lineas());
    await f.pide('prueba-abre', {texto: sitio + 'secreto-abc', privada: true});
    const repuesta = await rompe('/secreto-abc');
    comprueba('lo de una pestaña privada no se apunta', repuesta && lineas().length === 1, lineas());
    await f.pide('prueba-abre', {texto: sitio + 'normal'});
    const otra = await rompe('/normal');
    comprueba('una página que se cae sí', lineas().length === 2 && lineas()[1].includes('proceso del motor'), lineas());
    comprueba('y se repone', otra);
    await f.pide('prueba-fallo', {texto: sitio + 'normal'}).catch(() => {});
    await f.fin;
    comprueba('un cierre inesperado también', /se cerró por un fallo.*src.browser\.rs.*de prueba/.test(lineas()[2]), lineas());
    comprueba('sin ninguna dirección', !/sitio\.localhost|secreto|normal/.test(f.lee('errores.log')), lineas());
    await f.abre();
    await f.cierra();
    comprueba('abrir y cerrar sin problemas no apunta nada', lineas().length === 3, lineas());
    await f.tira();
  },
};

const nombres = elegidas.length ? elegidas : Object.keys(ataques);
for (const n of nombres) { console.log(`\n# ${n}`); await ataques[n]().catch(e => comprueba('termina', false, e.stack)) }
console.log(fallos ? `\n${fallos} fallos` : '\nTodo bien');
process.exit(fallos ? 1 : 0);
