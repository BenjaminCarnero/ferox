// Deja elegir una parte de la página. Devuelve su selector y si solo vale en esta dirección, o null.
(point, zoom, temporary) => new Promise(done => {
  document.querySelector('ferox-ocultar')?.dispatchEvent(new Event('cancel'));
  const host = document.createElement('ferox-ocultar'), root = host.attachShadow({mode: 'closed'});
  const sheet = new CSSStyleSheet();
  // Una barra de tareas que se esconde sola tapa, al salir, 48 px de abajo sea cual sea el zoom.
  const above = 64 / zoom;
  sheet.replaceSync(`:host{all:initial!important;position:fixed!important;inset:0!important;width:100vw!important;
    height:100vh!important;z-index:2147483647!important;cursor:crosshair!important;color-scheme:light dark}
    p{position:fixed;inset:0;margin:0}
    i{position:fixed;box-sizing:border-box;pointer-events:none;border:2px solid #ff6a3d;background:#ff6a3d40;border-radius:3px}
    section{position:fixed;left:50%;bottom:${above}px;transform:translateX(-50%);box-sizing:border-box;width:max-content;
      max-width:calc(100vw - 24px);padding:14px 16px;border-radius:12px;font:14px/1.4 'Segoe UI',system-ui,sans-serif;
      color:CanvasText;background:Canvas;border:1px solid #8886;box-shadow:0 8px 30px #0006;cursor:default}
    section.arriba{bottom:auto;top:20px} b,label,small{display:block} label{margin-top:8px} small{margin-top:10px;opacity:.75}
    div{display:flex;flex-wrap:wrap;gap:8px;margin-top:10px} [hidden]{display:none}
    button{font:inherit;color:inherit;padding:6px 14px;border-radius:8px;border:1px solid #8888;background:#8882;cursor:pointer}
    button.fuerte{color:#fff;background:#b83c12;border-color:#b83c12} button:disabled{opacity:.4;cursor:default}
    button:focus-visible,input:focus-visible{outline:2px solid #ff6a3d;outline-offset:2px}`);
  root.adoptedStyleSheets = [sheet];
  const make = (tag, text, into) => {
    const e = document.createElement(tag);
    e.textContent = text;
    into.append(e);
    return e;
  };
  const layer = make('p', '', root), panel = make('section', '', root), title = make('b', '', panel);
  panel.setAttribute('role', 'dialog');
  panel.setAttribute('aria-label', 'Ocultar una parte de la página');
  title.setAttribute('aria-live', 'polite');
  const label = make('label', '', panel), all = make('input', '', label), similar = make('span', '', label);
  all.type = 'checkbox';
  const row = make('div', '', panel);
  const hide = make('button', 'Ocultar', row), more = make('button', 'Más grande', row);
  const less = make('button', 'Más pequeño', row), cancel = make('button', 'Cancelar', row);
  hide.className = 'fuerte';
  const note = make('small', '', panel);

  const box = e => e.getBoundingClientRect(), size = e => box(e).width * box(e).height;
  const parent = e => [null, document.body, document.documentElement].includes(e.parentElement) ? null : e.parentElement;
  const same = (a, b) => Math.abs(box(a).width - box(b).width) < 3 && Math.abs(box(a).height - box(b).height) < 3;
  // Con el envoltorio del mismo tamaño, para no dejar un hueco.
  const outer = e => { for (let p; (p = parent(e)) && same(p, e);) e = p; return e; };
  const larger = e => { let p = parent(e); while (p && size(p) <= size(e)) p = parent(p); return p && outer(p); };
  const under = (x, y) => {
    const e = document.elementsFromPoint(x, y).find(e => e !== host && e !== document.body && e !== document.documentElement);
    return e && outer(e.closest('svg') ?? e);
  };

  // shortcut: ids con números y clases de estado suelen cambiar solos; una web rehecha obliga a ocultar otra vez.
  const kind = e => CSS.escape(e.localName) + [...e.classList]
    .filter(c => !/active|hover|focus|select|open|visible|load|show|\d{4}/i.test(c)).map(c => '.' + CSS.escape(c)).join('');
  const count = s => document.querySelectorAll(s).length;
  const unique = e => {
    let path = '';
    for (let at = e; at && at !== document.body && at !== document.documentElement; at = at.parentElement) {
      if (at.id && !/\d{3}|:/.test(at.id) && count('#' + CSS.escape(at.id)) === 1) return '#' + CSS.escape(at.id) + path;
      let step = kind(at);
      if (count(step + path) === 1) return step + path;
      const twins = [...at.parentElement.children].filter(o => o.matches(step));
      if (twins.length > 1) step = `:nth-child(${twins.indexOf(at) + 1} of ${step})`;
      if (count(step + path) === 1) return step + path;
      path = ' > ' + step + path;
    }
    return 'body' + path;
  };

  let trail = [], locked = false, kin = '';
  const current = () => trail.at(-1);
  // Contar puestos («el tercero») solo sirve en esta página: en otra del mismo sitio sería otra cosa.
  const chosen = () => {
    const selector = all.checked ? kin : unique(current());
    return {selector, here: selector.includes(':nth-child(')};
  };
  const explain = () => {
    note.textContent = (temporary ? 'En una pestaña privada vuelve al recargar.'
      : 'Para recuperarlo: clic derecho y «Volver a mostrar».')
      + (locked && !temporary ? chosen().here ? ' Se ocultará solo en esta página.' : ' Se ocultará en todo el sitio.' : '');
  };
  const show = () => {
    const e = current();
    title.textContent = !e ? 'Haz clic en lo que quieras ocultar' : locked ? '¿Ocultar lo marcado? También puedes hacer clic en otra parte' : 'Haz clic para elegirlo';
    all.checked = false;
    kin = e && (e.localName.includes('-') || kind(e).includes('.')) ? kind(e) : '';
    const others = locked && kin ? count(kin) - 1 : 0;
    label.hidden = others < 1;
    similar.textContent = others === 1 ? ' También otro parecido' : ` También los otros ${others} parecidos`;
    hide.disabled = !locked;
    more.disabled = !locked || !larger(e);
    less.disabled = trail.length < 2;
    explain();
    if (locked) panel.classList.toggle('arriba', box(e).bottom > innerHeight - above - 150 && box(e).top > 170);
  };
  const choose = (e, lock) => { if (e) { trail = [e]; locked = lock; show(); if (lock) hide.focus(); } };
  const marks = [];
  let frame;
  const draw = () => {
    const list = all.checked ? [...document.querySelectorAll(kin)].slice(0, 100) : trail.slice(-1);
    while (marks.length < list.length) marks.push(root.insertBefore(document.createElement('i'), panel));
    marks.forEach((mark, i) => {
      const r = list[i] && box(list[i]);
      mark.style.cssText = r ? `left:${r.left}px;top:${r.top}px;width:${r.width}px;height:${r.height}px` : 'display:none';
    });
    frame = requestAnimationFrame(draw);
  };
  const end = value => { cancelAnimationFrame(frame); host.remove(); done(value); };

  layer.addEventListener('mousedown', e => e.preventDefault());
  layer.addEventListener('mousemove', e => locked || choose(under(e.clientX, e.clientY), false));
  layer.addEventListener('click', e => choose(under(e.clientX, e.clientY), true));
  all.onchange = explain;
  host.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Escape') end(null); });
  host.addEventListener('cancel', () => end(null));
  cancel.onclick = () => end(null);
  more.onclick = () => { trail.push(larger(current())); show(); };
  less.onclick = () => { trail.pop(); show(); };
  hide.onclick = () => end(chosen());

  host.popover = 'manual';
  (document.querySelector('dialog:modal') ?? document.documentElement).append(host);
  host.showPopover();
  if (point) choose(under(point[0] / zoom, point[1] / zoom), true);
  if (!locked) { show(); cancel.focus(); }
  draw();
})
