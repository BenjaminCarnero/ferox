// En la página oculta de `volume.rs`: capta el sonido de cada pestaña y lo saca con otra ganancia.
(() => {
  const open = {};
  const release = target => {
    open[target]?.stream?.getTracks().forEach(track => track.stop());
    open[target]?.context?.close();
    delete open[target];
  };
  const capture = async (target, entry) => {
    const tab = (await chrome.debugger.getTargets()).find(t => t.id === target)?.tabId;
    const id = await chrome.tabCapture.getMediaStreamId({targetTabId: tab});
    entry.stream = await navigator.mediaDevices.getUserMedia({audio: {mandatory: {chromeMediaSource: 'tab', chromeMediaSourceId: id}}});
    entry.stream.getAudioTracks()[0].onended = () => release(target); // se cerró la pestaña
    entry.context = new AudioContext();
    entry.volume = entry.context.createGain();
    entry.context.createMediaStreamSource(entry.stream).connect(entry.volume).connect(entry.context.destination);
  };
  // `done`: se soltó el mando; al 100 % la pestaña vuelve a sonar por su cuenta. Devuelve el error, si lo hay.
  window.volumen = async (target, gain, done) => {
    const entry = open[target] ??= {};
    entry.gain = gain;
    try {
      await (entry.ready ??= capture(target, entry));
    } catch (error) {
      release(target);
      return String(error);
    }
    entry.volume.gain.value = entry.gain;
    if (done && entry.gain === 1) release(target);
    return '';
  };
})();
