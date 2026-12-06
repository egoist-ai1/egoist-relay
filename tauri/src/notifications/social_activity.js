(() => {
  const host = location.hostname.replace(/^www\./, '');
  const isX = host === 'x.com' || host === 'twitter.com';
  if (location.protocol !== 'https:' || (!isX && host !== 'instagram.com')
    || document.querySelector('form input[type="password"]')) {
    return false;
  }

  const CACHE_KEY = '__egoistSocialActivityCache';
  const cache = window[CACHE_KEY] ?? (window[CACHE_KEY] = {
    dirty: true,
    href: '',
    at: 0,
    last: null,
    prevCounts: null,
    observer: null,
  });
  if (!cache.observer && document.documentElement) {
    cache.observer = new MutationObserver(() => {
      cache.dirty = true;
    });
    cache.observer.observe(document.documentElement, {
      childList: true,
      characterData: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['aria-label', 'href'],
    });
  }
  const now = Date.now();
  const drain = () => (typeof window.__egoistSocialDrainQueue === 'function' ? window.__egoistSocialDrainQueue() : []);
  const consumeFiltered = () => (
    typeof window.__egoistSocialConsumeFiltered === 'function' ? Boolean(window.__egoistSocialConsumeFiltered()) : false
  );
  if (!cache.dirty && cache.last !== null && cache.href === location.href && now - cache.at < 15000) {
    return { counts: cache.last, items: drain(), filteredNotices: consumeFiltered() };
  }
  const count = (value) => {
    const match = /^(\d{1,4})\+?$/.exec(value?.trim() ?? '');
    return match ? Number(match[1]) : undefined;
  };

  const navLinks = (selector) => Array.from(document.querySelectorAll(selector))
    .filter((link) => !link.closest('main,[role="main"],article,[role="dialog"],[role="feed"],[hidden],[aria-hidden="true"]'));

  const labeledCount = (link) => {
    const label = link.getAttribute('aria-label') ?? '';
    const match = label.match(/\((\d{1,4}\+?)\)|(?:^|[\s,(])(\d{1,4}\+?)\s+(?:new\b|unread\b|нов[ыо]|непрочитан)/i);
    return count(match?.[1] ?? match?.[2]);
  };

  const badgeCount = (link, selector, zeroWithoutBadge = true, iconLabel = null) => {
    if (!link) return null;
    const values = Array.from(link.querySelectorAll(selector))
      .map((badge) => count(badge.getAttribute('aria-label'))
        ?? (badge.childElementCount === 0 ? count(badge.textContent) : undefined));
    values.push(labeledCount(link));
    if (iconLabel) values.push(labeledCount(iconLabel));
    const numbers = values.filter(Number.isInteger);
    return numbers.length ? Math.max(...numbers) : (zeroWithoutBadge ? 0 : null);
  };

  let result;
  if (isX) {
    const badgeSelector = '[aria-live], [aria-live] span, span[aria-label]';
    const notices = navLinks('a[data-testid="AppTabBar_Notifications_Link"]')[0];
    const inbox = navLinks('a[data-testid="AppTabBar_DirectMessage_Link"], a[data-testid="AppTabBar_Chat_Link"]')[0];
    result = [badgeCount(notices, badgeSelector), badgeCount(inbox, badgeSelector)];
  } else {
    const inDirect = /^\/direct(?:\/|$)/.test(location.pathname);
    const inbox = navLinks('a[href="/direct/inbox/"], a[href="/direct/inbox"]')
      .find((link) => link.querySelector('svg'));
    const controls = 'a, button, [role="link"], [role="button"]';
    const noticeLabels = navLinks('nav [aria-label], [role="navigation"] [aria-label]')
      .filter((element) => element.matches(`svg, ${controls}`)
        && /^(?:notifications|уведомления)(?:\s*\(|$)/i.test(element.getAttribute('aria-label')));
    const noticeLinks = navLinks('a[href="/accounts/activity/"], a[href="/accounts/activity"], a[href="/notifications/"], a[href="/notifications"]');
    const badgeSelector = '[aria-label], [aria-live], span, div[dir="auto"]';
    const noticeCounts = [
      ...noticeLinks.map((link) => badgeCount(link, badgeSelector)),
      ...noticeLabels.map((label) => badgeCount(label.closest(controls), badgeSelector, true, label)),
    ].filter(Number.isInteger);
    const notices = noticeCounts.length ? Math.max(...noticeCounts) : null;
    // На страницах Direct исчезновение значка не подтверждает нулевой счётчик.
    result = [notices, badgeCount(inbox, badgeSelector, !inDirect)];
  }
  const prev = cache.prevCounts;
  const noticesRose = Array.isArray(prev) && Number.isInteger(prev[0]) && Number.isInteger(result[0]) && result[0] > prev[0];
  const inboxRose = Array.isArray(prev) && Number.isInteger(prev[1]) && Number.isInteger(result[1]) && result[1] > prev[1];
  if ((noticesRose || inboxRose) && typeof window.__egoistSocialTriggerRefresh === 'function') {
    window.__egoistSocialTriggerRefresh(noticesRose, inboxRose);
  }
  cache.prevCounts = result;
  cache.dirty = false;
  cache.href = location.href;
  cache.at = now;
  cache.last = result;
  return { counts: result, items: drain(), filteredNotices: consumeFiltered() };
})();
