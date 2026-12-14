"use strict";

window.BosunMedia = (() => {
  let loader;
  function load() {
    return loader ||= new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = "/app/mpegts/mpegts.js";
      script.onload = () => resolve(window.mpegts);
      script.onerror = reject;
      document.head.append(script);
    });
  }

  function attach(media, url, name, onError) {
    let stopped = false;
    let player;
    const fail = () => { if (!stopped) onError(); };
    media.addEventListener("error", fail);
    const ext = name.toLowerCase().split(".").pop();
    const type = ext === "flv" ? "flv" : ["ts", "mts", "m2ts", "m2t"].includes(ext) ? "mse" : null;
    if (type && media.tagName === "VIDEO") {
      load().then((mpegts) => {
        if (stopped) return;
        if (!mpegts?.isSupported()) return fail();
        player = mpegts.createPlayer({ type, isLive: false, url }, { enableWorker: false });
        player.on(mpegts.Events.ERROR, fail);
        player.attachMediaElement(media);
        player.load();
      }).catch(fail);
    } else {
      media.src = url;
    }
    return () => {
      stopped = true;
      media.removeEventListener("error", fail);
      media.pause();
      player?.destroy();
      media.removeAttribute("src");
      media.load();
    };
  }
  return { attach };
})();
