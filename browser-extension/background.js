// Bosun browser download takeover.
//
// Flow per browser download:
//   onCreated -> pause -> offerLink(offerId) -> ticket
//   pollDownload(ticket) -> pending ... -> accepted | declined | expired
//   accepted  -> cancel the paused browser item (Bosun enqueued the URL)
//   otherwise -> resume the browser item (never lose a download)
//
// MV3 service workers can be killed at any time. Every transition is persisted in
// chrome.storage.local before the next await, offerId makes a retried offer idempotent,
// and a 30s alarm plus top-level kick() resume whatever a restarted worker left behind.

const nativeHost = "com.crequency.bosun.downloads";
const menuItem = "send-bosun-download";
const STORE_KEY = "browserTakeovers";
const ALARM = "bosun-download-recovery";
const POLL_MS = 700;
const MAX_PENDING_MS = 30000;
const NATIVE_TIMEOUT_MS = 4500;
const WITHDRAW_TIMEOUT_MS = 2500;

const messages = {
  offered: "请在 Bosun 的确认窗口中确认下载",
  alreadyQueued: "此链接已在 Bosun 的下载队列中",
  busy: "Bosun 正在处理另一个链接，请稍后重试",
  disabled: "请在 Bosun 的下载设置中启用浏览器链接",
  invalid: "Bosun 仅支持发送单个 HTTP(S) 下载链接",
  unavailable: "请打开 Bosun 并检查下载设置，然后重试",
  hostError: "无法连接 Bosun，请检查浏览器扩展的本机注册",
  accepted: "Bosun 已接管下载",
  declined: "已保留浏览器下载",
  expired: "Bosun 确认超时，已保留浏览器下载",
  unknown: "已保留浏览器下载",
};

const records = new Map();
let loaded = false;
let loadPromise = null;
let persistChain = Promise.resolve();
let nativeChain = Promise.resolve();
let pumping = false;
let dirty = false;
let wakePump = null;
let alarmArmed = false;

function quiet(result) {
  if (result && typeof result.catch === "function") result.catch(() => {});
}

function newOfferId() {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function isHttpDownloadUrl(value) {
  if (typeof value !== "string" || value.length === 0 || value.length > 8192) return false;
  try {
    const url = new URL(value);
    return (url.protocol === "http:" || url.protocol === "https:") && !url.username && !url.password;
  } catch {
    return false;
  }
}

function eligible(item) {
  if (!item || !Number.isInteger(item.id)) return false;
  if (item.incognito) return false;
  // Extension-initiated downloads (ours or any other extension's) have their own
  // lifecycle; leave them alone.
  if (item.byExtensionId) return false;
  if (item.state && item.state !== "in_progress") return false;
  if (item.paused) return false;
  return isHttpDownloadUrl(item.url);
}

function unsafeDanger(danger) {
  return typeof danger === "string" && danger !== "" && danger !== "safe" && danger !== "accepted";
}

function loadState() {
  if (loaded) return Promise.resolve();
  if (!loadPromise) {
    loadPromise = chrome.storage.local.get(STORE_KEY).then((stored) => {
      const raw = stored && stored[STORE_KEY];
      if (raw && typeof raw === "object") {
        for (const [key, value] of Object.entries(raw)) {
          const id = Number(key);
          if (Number.isInteger(id) && value && typeof value === "object" && typeof value.url === "string") {
            records.set(id, value);
          }
        }
      }
      loaded = true;
    }).catch(() => {
      loaded = true;
    });
  }
  return loadPromise;
}

function persist() {
  const snapshot = {};
  for (const [id, record] of records) snapshot[String(id)] = record;
  persistChain = persistChain
    .then(() => chrome.storage.local.set({ [STORE_KEY]: snapshot }))
    .catch(() => {});
  return persistChain;
}

function updateBadge() {
  const count = records.size;
  try {
    quiet(chrome.action.setBadgeText({ text: count ? String(count) : "" }));
    quiet(chrome.action.setTitle({ title: count ? `Bosun 正在处理 ${count} 个下载` : "Bosun 下载" }));
  } catch {}
  try {
    if (count > 0 && !alarmArmed) {
      alarmArmed = true;
      quiet(chrome.alarms.create(ALARM, { delayInMinutes: 0.5, periodInMinutes: 0.5 }));
    } else if (count === 0 && alarmArmed) {
      alarmArmed = false;
      quiet(chrome.alarms.clear(ALARM));
    }
  } catch {}
}

function showStatus(tabId, status) {
  const success = status === "offered" || status === "alreadyQueued" || status === "accepted";
  const scope = tabId === undefined ? {} : { tabId };
  void Promise.all([
    chrome.action.setTitle({ ...scope, title: messages[status] ?? messages.hostError }),
    chrome.action.setBadgeText({ ...scope, text: success ? "✓" : "!" }),
  ]).catch(() => {
    // The tab can close while the native host is responding.
  });
}

function sendNative(message, timeoutMs) {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(value);
    };
    const timer = setTimeout(() => finish({ ok: false, error: "timeout" }), timeoutMs);
    try {
      chrome.runtime.sendNativeMessage(nativeHost, message, (reply) => {
        const error = chrome.runtime.lastError;
        if (error) {
          finish({ ok: false, error: error.message || "native host unavailable" });
          return;
        }
        if (!reply || reply.version !== 1 || typeof reply.status !== "string") {
          finish({ ok: false, error: "invalid native reply" });
          return;
        }
        finish({ ok: true, reply });
      });
    } catch (error) {
      finish({ ok: false, error: String(error) });
    }
  });
}

// One native pipe instance serves one request at a time on the Bosun side, so
// serialise all native calls from this worker (offers, polls, withdraws and the
// context-menu action). A queued poll waits at most one short offer round trip.
function nativeCall(message, timeoutMs = NATIVE_TIMEOUT_MS) {
  const pending = nativeChain.then(() => sendNative(message, timeoutMs));
  nativeChain = pending.then(() => undefined, () => undefined);
  return pending;
}

async function searchDownload(id) {
  try {
    const items = await chrome.downloads.search({ id });
    return Array.isArray(items) && items.length ? items[0] : null;
  } catch {
    return null;
  }
}

async function removeRecord(id) {
  if (records.delete(id)) {
    await persist();
    updateBadge();
  }
}

async function resumeAndDrop(id) {
  await removeRecord(id);
  try {
    await chrome.downloads.resume(id);
  } catch {
    // Already running, complete, or gone: the browser item is back in charge.
  }
}

async function cancelAndDrop(id) {
  await removeRecord(id);
  try {
    await chrome.downloads.cancel(id);
  } catch {
    // Completed in the meantime; nothing left to cancel.
  }
}

async function withdrawTicket(ticket) {
  if (!ticket) return null;
  const result = await nativeCall(
    { action: "withdrawDownload", version: 1, ticket },
    WITHDRAW_TIMEOUT_MS,
  );
  return result.ok ? result.reply.status : null;
}

// Fallback that never loses a download: dismiss Bosun's prompt first (so a later
// click cannot enqueue a duplicate) and resume the browser item. If Bosun had
// already accepted before the withdrawal reached it, cancel the browser item instead.
async function fallbackAndDrop(id, ticket) {
  if (ticket) {
    const result = await nativeCall(
      { action: "withdrawDownload", version: 1, ticket },
      WITHDRAW_TIMEOUT_MS,
    );
    if (result.ok && result.reply.status === "accepted") {
      await cancelAndDrop(id);
      return;
    }
  }
  await resumeAndDrop(id);
}

// A download interrupted by the browser (not by the user) is resumable; hand it
// back rather than dropping a paused-then-interrupted item on the floor.
async function releaseEnded(id, item) {
  if (item && item.state === "interrupted" && item.error !== "USER_CANCELED") {
    await resumeAndDrop(id);
  } else {
    await removeRecord(id);
  }
}

async function abandon(id) {
  const record = records.get(id);
  if (!record) return;
  if (record.ticket) {
    // Withdraw first: if the worker dies between the two steps, the stored ticket
    // still leads a restarted worker to the declined result instead of a live prompt.
    const status = await withdrawTicket(record.ticket);
    if (status === "accepted") {
      await cancelAndDrop(id);
      return;
    }
  }
  const item = await searchDownload(id);
  await removeRecord(id);
  if (item && item.state === "interrupted" && item.error === "USER_CANCELED") return;
  try {
    await chrome.downloads.resume(id);
  } catch {
    // The browser item is complete or gone; nothing to hand back.
  }
}

async function advance(id) {
  const record = records.get(id);
  if (!record) return;
  const alive = () => records.get(id) === record;

  if (record.phase === "pausing") {
    const item = await searchDownload(id);
    if (!alive()) return;
    if (!item) {
      await resumeAndDrop(id);
      return;
    }
    if (item.state !== "in_progress") {
      await releaseEnded(id, item);
      return;
    }
    if (!item.paused) {
      try {
        await chrome.downloads.pause(id);
      } catch {
        // Checked below: if it is not paused, leave the download to the browser.
      }
      if (!alive()) return;
      const after = await searchDownload(id);
      if (!alive()) return;
      if (!after || after.state !== "in_progress" || !after.paused) {
        await removeRecord(id);
        return;
      }
      if (unsafeDanger(after.danger)) {
        await resumeAndDrop(id);
        return;
      }
    } else if (unsafeDanger(item.danger)) {
      await resumeAndDrop(id);
      return;
    }
    record.phase = "offering";
    await persist();
    if (!alive()) return;
  }

  if (record.phase === "offering") {
    const item = await searchDownload(id);
    if (!alive()) return;
    if (!item) {
      await resumeAndDrop(id);
      return;
    }
    if (item.state !== "in_progress") {
      await releaseEnded(id, item);
      return;
    }
    const result = await nativeCall({
      action: "offerLink",
      version: 1,
      url: record.url,
      offerId: record.offerId,
    });
    if (!alive()) {
      // The record disappeared while the offer was in flight (download finished,
      // was erased, or was handled by onChanged). Do not leave an orphan prompt.
      if (result.ok && result.reply.status === "offered" && result.reply.ticket) {
        await withdrawTicket(result.reply.ticket);
      }
      return;
    }
    if (!result.ok) {
      await resumeAndDrop(id);
      return;
    }
    const status = result.reply.status;
    if (status === "offered" && typeof result.reply.ticket === "string" && result.reply.ticket) {
      record.ticket = result.reply.ticket;
      record.phase = "pending";
      record.offeredAt = Date.now();
      await persist();
      if (!alive()) return;
    } else if (status === "alreadyQueued" || status === "accepted") {
      // Bosun already owns this URL (unfinished task in its queue, or this offerId
      // was accepted before a worker restart): cancel the browser copy.
      await cancelAndDrop(id);
      return;
    } else {
      // busy / disabled / invalid / unavailable / declined / expired / unknown, or
      // an older Bosun that cannot return a ticket: keep the browser download.
      await resumeAndDrop(id);
      return;
    }
  }

  if (record.phase === "pending") {
    const ticket = record.ticket;
    if (!ticket) {
      record.phase = "offering";
      await persist();
      return;
    }
    if (Date.now() - (record.offeredAt || 0) > MAX_PENDING_MS) {
      await fallbackAndDrop(id, ticket);
      return;
    }
    const item = await searchDownload(id);
    if (!alive()) return;
    if (!item) {
      await fallbackAndDrop(id, ticket);
      return;
    }
    if (item.state !== "in_progress") {
      // The browser item finished, was interrupted, or was erased while Bosun still
      // showed the prompt. Withdraw it so a later "加入下载" cannot duplicate.
      const status = await withdrawTicket(ticket);
      if (status === "accepted") {
        await cancelAndDrop(id);
        return;
      }
      await releaseEnded(id, item);
      return;
    }
    const result = await nativeCall({ action: "pollDownload", version: 1, ticket });
    if (!alive()) return;
    if (!result.ok) {
      await fallbackAndDrop(id, ticket);
      return;
    }
    const status = result.reply.status;
    if (status === "pending") return;
    if (status === "accepted") {
      await cancelAndDrop(id);
      return;
    }
    if (status === "declined" || status === "expired" || status === "unknown") {
      await resumeAndDrop(id);
      return;
    }
    // busy / unavailable / invalid: Bosun could not answer for this ticket right now.
    await fallbackAndDrop(id, ticket);
  }
}

function kick() {
  if (pumping) {
    dirty = true;
    if (wakePump) wakePump();
    return;
  }
  pumping = true;
  void pump();
}

async function pump() {
  try {
    await loadState();
    updateBadge();
    while (records.size > 0) {
      dirty = false;
      const ids = [...records.keys()];
      await Promise.all(ids.map((id) => advance(id).catch(() => {})));
      updateBadge();
      if (records.size === 0) break;
      if (dirty) continue;
      await new Promise((resolve) => {
        let done = false;
        const finish = () => {
          if (done) return;
          done = true;
          wakePump = null;
          clearTimeout(timer);
          resolve();
        };
        const timer = setTimeout(finish, POLL_MS);
        wakePump = finish;
      });
    }
  } catch {
    // Keep the worker quiet; the alarm (or the next browser event) retries recovery.
  } finally {
    pumping = false;
    wakePump = null;
    updateBadge();
  }
}

async function handleCreated(item) {
  if (!eligible(item)) return;
  await loadState();
  if (records.has(item.id)) {
    kick();
    return;
  }
  records.set(item.id, {
    id: item.id,
    url: item.url,
    offerId: newOfferId(),
    phase: "pausing",
    ticket: null,
    offeredAt: 0,
  });
  await persist();
  updateBadge();
  kick();
}

async function handleChanged(delta) {
  if (!delta || !Number.isInteger(delta.id)) return;
  await loadState();
  if (!records.has(delta.id)) return;
  const state = delta.state && delta.state.current;
  const exists = delta.exists && delta.exists.current;
  if (state === "complete" || state === "interrupted" || exists === false) {
    await abandon(delta.id);
  }
}

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: menuItem,
      title: "用 Bosun 下载此链接",
      contexts: ["link"],
      targetUrlPatterns: ["http://*/*", "https://*/*"],
    });
  });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId !== menuItem || tab?.incognito || !info.linkUrl) {
    return;
  }
  const url = new URL(info.linkUrl);
  if (url.username || url.password || !["http:", "https:"].includes(url.protocol)) {
    showStatus(tab?.id, "invalid");
    return;
  }
  void nativeCall({ action: "offerLink", version: 1, url: info.linkUrl }).then((result) => {
    if (!result.ok) {
      showStatus(tab?.id, "hostError");
      return;
    }
    showStatus(tab?.id, result.reply.status);
  });
});

chrome.downloads.onCreated.addListener((item) => {
  void handleCreated(item);
});

chrome.downloads.onChanged.addListener((delta) => {
  void handleChanged(delta);
});

chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === ALARM) kick();
});

chrome.runtime.onStartup.addListener(() => {
  kick();
});

// Every service-worker wake runs the module top level; recover whatever the last
// worker persisted (paused browser item + ticket) instead of waiting for the alarm.
void kick();