const nativeHost = "com.crequency.bosun.downloads";
const menuItem = "send-bosun-download";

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

const messages = {
  offered: "请在 Bosun 的确认窗口中确认下载",
  alreadyQueued: "此链接已在 Bosun 的下载队列中",
  busy: "Bosun 正在处理另一个链接，请稍后重试",
  disabled: "请在 Bosun 的下载设置中启用浏览器链接",
  invalid: "Bosun 仅支持发送单个 HTTP(S) 下载链接",
  unavailable: "请打开 Bosun 并检查下载设置，然后重试",
  hostError: "无法连接 Bosun，请检查浏览器扩展的本机注册",
};

function showStatus(tabId, status) {
  const success = status === "offered" || status === "alreadyQueued";
  const scope = tabId === undefined ? {} : { tabId };
  void Promise.all([
    chrome.action.setTitle({ ...scope, title: messages[status] ?? messages.hostError }),
    chrome.action.setBadgeText({ ...scope, text: success ? "✓" : "!" }),
  ]).catch(() => {
    // The tab can close while the native host is responding.
  });
}

chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId !== menuItem || tab?.incognito || !info.linkUrl) {
    return;
  }
  const url = new URL(info.linkUrl);
  if (url.username || url.password || !["http:", "https:"].includes(url.protocol)) {
    showStatus(tab?.id, "invalid");
    return;
  }
  chrome.runtime.sendNativeMessage(nativeHost, {
    action: "offerLink",
    version: 1,
    url: info.linkUrl,
  }, (reply) => {
    if (chrome.runtime.lastError || reply?.version !== 1) {
      showStatus(tab?.id, "hostError");
      return;
    }
    showStatus(tab?.id, reply.status);
  });
});
