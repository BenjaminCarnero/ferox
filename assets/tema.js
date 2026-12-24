function tema(a){
  const r=document.documentElement;
  for(const k of ['tinte','acento'])r.style.setProperty('--'+k,a[k]);
  r.style.setProperty('--fuerza',a.fuerza/100);
  r.style.setProperty('--letra',`"${a.letra}"`);
  r.dataset.forma=a.forma;r.dataset.tamano=a.tamano;
}
