const host = 'app.ytdownload.bridge';
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({id:'send', title:'Send to yt-download', contexts:['link','page','video'], documentUrlPatterns:['http://*/*','https://*/*']});
});

async function send(url, title) {
  const {profile = null} = await chrome.storage.local.get('profile');
  try {
    return await chrome.runtime.sendNativeMessage(host, {url, title, profile});
  } catch {
    return {status:'error', message:'Run Set up browser in yt-download, then try again.'};
  }
}

chrome.runtime.onMessage.addListener((request, sender, reply) => {
  if (sender.id !== chrome.runtime.id || request.action !== 'send') return;
  send(request.url, request.title).then(reply);
  return true;
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const url = info.linkUrl || info.srcUrl || info.pageUrl;
  const result = await send(url, info.linkUrl || info.srcUrl ? '' : tab.title);
  const tabId = tab.id;
  await chrome.action.setBadgeText({tabId, text:({queued:'OK',duplicate:'DUP'})[result.status] || '!'});
  await chrome.action.setTitle({tabId,title:result.message});
});
