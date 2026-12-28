"use strict";

function host(url) {
  try {
    return new URL(url).hostname;
  } catch {
    return "";
  }
}

async function handle(request) {
  if (request.operation === "list") {
    const tabs = await browser.tabs.query({});
    return {
      tabs: tabs
        .filter(tab => !tab.incognito)
        .map(tab => ({
          id: tab.id,
          windowId: tab.windowId,
          title: tab.title || "",
          url_host: host(tab.url),
          active: Boolean(tab.active),
          incognito: false
        }))
    };
  }
  if (request.operation === "activate" && Number.isSafeInteger(request.tabId)) {
    const tab = await browser.tabs.get(request.tabId);
    if (
      tab.incognito ||
      tab.windowId !== request.windowId ||
      host(tab.url) !== request.url_host ||
      (tab.title || "") !== request.title
    ) {
      return { error: "La pestaña cambió. Vuelve a solicitarla." };
    }
    await browser.tabs.update(tab.id, { active: true });
    await browser.windows.update(tab.windowId, { focused: true });
    const verifiedTab = await browser.tabs.get(tab.id);
    const verifiedWindow = await browser.windows.get(tab.windowId);
    return {
      active: Boolean(verifiedTab.active && verifiedWindow.focused),
      browser_title: verifiedTab.title || ""
    };
  }
  return { error: "Operación desconocida." };
}

let port = null;
let reconnectDelayMs = 1000;

function connect() {
  port = browser.runtime.connectNative("carlos_tabs");
  port.onMessage.addListener(async request => {
    reconnectDelayMs = 1000;
    let result;
    try {
      result = await handle(request);
    } catch {
      result = { error: "La pestaña o ventana dejó de estar disponible." };
    }
    if (port) {
      port.postMessage(result);
    }
  });
  port.onDisconnect.addListener(() => {
    port = null;
    const delay = reconnectDelayMs;
    reconnectDelayMs = Math.min(reconnectDelayMs * 2, 15000);
    setTimeout(connect, delay);
  });
}

connect();
