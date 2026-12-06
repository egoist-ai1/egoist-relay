(() => {
  if (window.top !== window || window.__egoistSocialEnrichInstalled) return;
  const host = location.hostname.replace(/^www\./, '');
  const isX = host === 'x.com' || host === 'twitter.com';
  const isIg = host === 'instagram.com';
  if (location.protocol !== 'https:' || (!isX && !isIg)) return;
  window.__egoistSocialEnrichInstalled = true;

  const MAX_SEEN = 512;
  const MAX_QUEUE = 24;
  const BOOT_MS = 5000;
  const REFRESH_COOLDOWN_MS = 8000;
  const CLOCK_SKEW_MS = 2000;
  const STORAGE_KEY = '__egoistSocialNoticeState_v1';
  const TWITTER_EPOCH_MS = 1288834974657n;
  const CAPTURED_HEADERS = new Set([
    'authorization',
    'x-csrf-token',
    'x-twitter-active-user',
    'x-twitter-auth-type',
    'x-twitter-client-language',
    'x-ig-app-id',
    'x-csrftoken',
    'x-ig-www-claim',
    'x-asbd-id',
  ]);

  const initialConfig = window.__egoistSocialInitialConfig || {};
  const config = {
    enabled: initialConfig.enabled !== false,
    xFollowingOnly: initialConfig.xFollowingOnly !== false,
  };

  const sessionStartedAt = Date.now();
  const rich = {
    seenList: [],
    seenSet: new Set(),
    queue: [],
    bootUntil: sessionStartedAt + BOOT_MS,
    cutoffMs: sessionStartedAt - CLOCK_SKEW_MS,
    stateDirty: false,
    filteredNoticeSignal: false,
    seeded: { igDm: false, igNews: false },
    viewerId: null,
    xHeaders: {},
    igHeaders: {},
    lastRefresh: { notices: 0, inbox: 0 },
  };

  function loadState() {
    try {
      const raw = window.localStorage?.getItem(STORAGE_KEY);
      if (!raw) return;
      const parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object') return;
      if (typeof parsed.cutoffMs === 'number' && Number.isFinite(parsed.cutoffMs) && parsed.cutoffMs > 0) {
        rich.cutoffMs = Math.max(rich.cutoffMs, parsed.cutoffMs);
      }
      if (Array.isArray(parsed.seen)) {
        for (const id of parsed.seen.slice(-MAX_SEEN)) {
          if (typeof id === 'string' && id && id.length <= 160 && !rich.seenSet.has(id)) {
            rich.seenSet.add(id);
            rich.seenList.push(id);
          }
        }
      }
    } catch {}
  }

  function saveState() {
    try {
      window.localStorage?.setItem(STORAGE_KEY, JSON.stringify({
        cutoffMs: rich.cutoffMs,
        seen: rich.seenList.slice(-MAX_SEEN),
      }));
    } catch {}
    rich.stateDirty = false;
  }

  function flushState() {
    if (rich.stateDirty) saveState();
  }

  loadState();
  saveState();

  function isAuthSurface() {
    if (document.querySelector('form input[type="password"]')) return true;
    return /^\/(?:i\/flow|accounts\/login|login|logout|challenge|checkpoint)(?:\/|$)/.test(location.pathname);
  }

  function cleanText(value, limit) {
    if (typeof value !== 'string') return '';
    const trimmed = value.replace(/\s+/g, ' ').trim();
    return trimmed.length > limit ? `${trimmed.slice(0, limit - 1)}…` : trimmed;
  }

  function markSeen(id) {
    if (rich.seenSet.has(id)) return false;
    rich.seenSet.add(id);
    rich.seenList.push(id);
    while (rich.seenList.length > MAX_SEEN) {
      const oldest = rich.seenList.shift();
      if (oldest !== undefined) rich.seenSet.delete(oldest);
    }
    rich.stateDirty = true;
    return true;
  }

  function snowflakeToMs(rawId) {
    if (rawId === undefined || rawId === null) return undefined;
    const text = String(rawId).trim();
    if (!/^\d{17,20}$/.test(text)) return undefined;
    try {
      const ms = Number((BigInt(text) >> 22n) + TWITTER_EPOCH_MS);
      return Number.isFinite(ms) && ms > 1288834974657 ? ms : undefined;
    } catch {
      return undefined;
    }
  }

  function parseEpochMs(raw) {
    if (raw === undefined || raw === null || raw === '') return undefined;
    const num = Number(raw);
    if (!Number.isFinite(num) || num <= 0) return undefined;
    if (num >= 1e14 && num < 1e17) return Math.floor(num / 1000);
    if (num >= 1e11 && num < 1e14) return Math.floor(num);
    if (num >= 1e9 && num < 1e11) return Math.floor(num * 1000);
    return undefined;
  }

  function parseXNoticeTimeMs(notice, tweet, sortIndex) {
    const noticeTs = parseEpochMs(notice?.timestampMs ?? notice?.timestamp_ms);
    if (noticeTs !== undefined) return noticeTs;
    const sortTs = parseEpochMs(sortIndex) ?? snowflakeToMs(sortIndex);
    if (sortTs !== undefined) return sortTs;
    const createdAt = tweet?.created_at || tweet?.legacy?.created_at;
    if (typeof createdAt === 'string' && createdAt) {
      const parsed = Date.parse(createdAt);
      if (Number.isFinite(parsed) && parsed > 0) return parsed;
    }
    return snowflakeToMs(tweet?.id_str || tweet?.rest_id || tweet?.legacy?.id_str);
  }

  function parseXDmTimeMs(msg) {
    return parseEpochMs(msg?.time) ?? snowflakeToMs(msg?.id);
  }

  function isCursorPaginationUrl(rawUrl) {
    try {
      const parsed = new URL(rawUrl, location.href);
      if (parsed.searchParams.get('cursor') || parsed.searchParams.get('max_id')) return true;
      const variables = parsed.searchParams.get('variables');
      if (variables && /"cursor"\s*:\s*"[^"]+"/.test(variables)) return true;
      return false;
    } catch {
      return false;
    }
  }

  function readFollowingFlag(user) {
    if (!user || typeof user !== 'object') return undefined;
    if (user.notifications === true || user.legacy?.notifications === true) return true;
    if (typeof user.following === 'boolean') return user.following;
    if (typeof user.relationship_perspectives?.following === 'boolean') {
      return user.relationship_perspectives.following;
    }
    if (typeof user.legacy?.following === 'boolean') return user.legacy.following;
    return undefined;
  }

  function extractXFollowingState(actor, tweetUser) {
    const actorFlag = readFollowingFlag(actor);
    const tweetUserFlag = readFollowingFlag(tweetUser);
    if (actorFlag === true || tweetUserFlag === true) return true;
    if (actorFlag === false || tweetUserFlag === false) return false;
    return undefined;
  }

  function shouldAllowXNotice(kind, iconId, isFollowed) {
    if (!config.xFollowingOnly) return true;
    if (isFollowed === true) return true;
    if (isFollowed === false) return false;
    if (/(?:rec|sparkle|megaphone|lightning|heart|retweet|person|star)/i.test(String(iconId || ''))) {
      return false;
    }
    if (kind === 'Уведомление' || kind === 'Нравится' || kind === 'Репост' || kind === 'Подписка') {
      return false;
    }
    return true;
  }

  function recordItem(item, suppress) {
    if (!config.enabled || !item || typeof item.id !== 'string' || !item.id || item.id.length > 160) return;
    if (isAuthSurface()) return;
    const altId = typeof item.altId === 'string' && item.altId && item.altId.length <= 160 ? item.altId : undefined;
    if (rich.seenSet.has(item.id) || (altId && rich.seenSet.has(altId))) return;
    markSeen(item.id);
    if (altId) markSeen(altId);

    const eventTimeMs = typeof item.eventTimeMs === 'number' && Number.isFinite(item.eventTimeMs)
      ? item.eventTimeMs
      : undefined;
    if (eventTimeMs !== undefined) {
      if (eventTimeMs < rich.cutoffMs) {
        rich.stateDirty = true;
        return;
      }
    } else if (isX || suppress || !item.channelSeeded) {
      rich.stateDirty = true;
      return;
    }

    if (suppress || Date.now() < rich.bootUntil) {
      rich.stateDirty = true;
      return;
    }
    if (item.filteredByRule) {
      if (item.channel !== 'inbox') rich.filteredNoticeSignal = true;
      rich.stateDirty = true;
      return;
    }
    const title = cleanText(item.title, 256);
    const body = cleanText(item.body, 2048);
    if (!title && !body) {
      rich.stateDirty = true;
      return;
    }
    if (rich.queue.length >= MAX_QUEUE) rich.queue.shift();
    rich.queue.push({
      id: item.id,
      channel: item.channel === 'inbox' ? 'inbox' : 'notices',
      title,
      body,
      avatarUrl: typeof item.avatarUrl === 'string' && item.avatarUrl.startsWith('https://') ? item.avatarUrl : undefined,
      targetUrl: typeof item.targetUrl === 'string' && item.targetUrl.startsWith('https://') ? item.targetUrl : undefined,
    });
    rich.stateDirty = true;
  }

  function recordHeaders(rawHeaders) {
    if (!rawHeaders) return;
    const target = isX ? rich.xHeaders : rich.igHeaders;
    const applyPair = (name, value) => {
      if (typeof name !== 'string' || typeof value !== 'string' || !value) return;
      const lower = name.toLowerCase();
      if (CAPTURED_HEADERS.has(lower)) target[lower] = value;
    };
    if (typeof Headers !== 'undefined' && rawHeaders instanceof Headers) {
      rawHeaders.forEach((value, name) => applyPair(name, value));
      return;
    }
    if (Array.isArray(rawHeaders)) {
      for (const pair of rawHeaders) {
        if (Array.isArray(pair) && pair.length >= 2) applyPair(pair[0], pair[1]);
      }
      return;
    }
    if (typeof rawHeaders === 'object') {
      for (const [name, value] of Object.entries(rawHeaders)) applyPair(name, value);
    }
  }

  function isSameOriginUrl(rawUrl) {
    try {
      const parsed = new URL(rawUrl, location.href);
      return parsed.protocol === 'https:' && parsed.hostname.replace(/^www\./, '') === host;
    } catch {
      return false;
    }
  }

  function upgradeXAvatar(url) {
    if (typeof url !== 'string' || !url.startsWith('https://')) return undefined;
    return url.replace(/_normal(\.[a-z0-9]+)$/i, '_bigger$1');
  }

  function tweetMediaBadge(tweet) {
    const media = tweet?.extended_entities?.media || tweet?.entities?.media;
    if (!Array.isArray(media) || !media.length) return '';
    if (media.some((entry) => entry?.type === 'video')) return '[Видео]';
    if (media.some((entry) => entry?.type === 'animated_gif')) return '[GIF]';
    return '[Фото]';
  }

  function classifyXNotificationKind(notification, messageText) {
    const iconId = String(notification?.notification_icon || notification?.icon?.id || '').toLowerCase();
    const hint = String(messageText || '').toLowerCase();
    if (iconId.includes('bird') || iconId.includes('bell') || /tweeted|posted|пост/.test(hint)) return 'Новый пост';
    if (/repl|ответ/.test(hint)) return 'Ответ';
    if (/mention|упомя/.test(hint)) return 'Упоминание';
    if (/quot|цит/.test(hint)) return 'Цитата';
    if (/repost|retweet|репост|ретвит/.test(hint)) return 'Репост';
    if (/lik|понрав|нравится/.test(hint)) return 'Нравится';
    if (/follow|подпис/.test(hint)) return 'Подписка';
    return 'Уведомление';
  }

  function parseXNotificationsRest(data, suppress) {
    const globalObjects = data?.globalObjects;
    if (!globalObjects || typeof globalObjects !== 'object') return;
    const notifications = Object.values(globalObjects.notifications || {})
      .sort((a, b) => Number(a?.timestampMs || 0) - Number(b?.timestampMs || 0));
    const tweets = globalObjects.tweets || {};
    const users = globalObjects.users || {};

    for (const notice of notifications) {
      if (!notice?.id) continue;
      const fromId = notice?.template?.aggregateUserActionsV1?.fromUsers?.[0]?.user?.id;
      const targetTweetId = notice?.template?.aggregateUserActionsV1?.targetObjects?.[0]?.tweet?.id;
      const tweet = targetTweetId ? tweets[targetTweetId] : undefined;
      const tweetUser = tweet?.user_id_str ? users[tweet.user_id_str] : undefined;
      const actor = (fromId && users[fromId]) || tweetUser;
      const messageText = cleanText(notice?.message?.text, 240);
      const kind = classifyXNotificationKind(notice, messageText);
      const isFollowed = extractXFollowingState(actor, tweetUser);
      const filteredByRule = !shouldAllowXNotice(kind, notice?.icon?.id, isFollowed);
      const handle = actor?.screen_name;
      const display = actor?.name ? `${actor.name}${handle ? ` (@${handle})` : ''}` : (handle ? `@${handle}` : 'X');
      const tweetBody = cleanText(tweet?.full_text || tweet?.text, 220);
      const badge = tweetMediaBadge(tweet);
      const bodyParts = [tweetBody || messageText, badge].filter(Boolean);
      const targetHandle = tweetUser?.screen_name || handle;
      recordItem({
        id: `x:n:${notice.id}`,
        altId: targetTweetId ? `x:tweet:${targetTweetId}:${kind}` : undefined,
        channel: 'notices',
        eventTimeMs: parseXNoticeTimeMs(notice, tweet, undefined),
        filteredByRule,
        title: `${display} · ${kind}`,
        body: bodyParts.join(' '),
        avatarUrl: upgradeXAvatar(actor?.profile_image_url_https),
        targetUrl: targetHandle && targetTweetId
          ? `https://x.com/${targetHandle}/status/${targetTweetId}`
          : 'https://x.com/notifications',
      }, suppress);
    }
  }

  function unwrapTweetResult(raw) {
    if (!raw || typeof raw !== 'object') return undefined;
    if (raw.__typename === 'TweetWithVisibilityResults' && raw.tweet) return raw.tweet;
    return raw.legacy ? raw : undefined;
  }

  function parseXNotificationsGraphql(data, suppress) {
    const instructions = data?.data?.viewer_v2?.user_results?.result?.notification_timeline?.timeline?.instructions
      || data?.data?.viewer?.notification_timeline?.timeline?.instructions
      || [];
    for (const instruction of instructions) {
      for (const entry of (instruction?.entries || [])) {
        const content = entry?.content?.itemContent;
        if (!content) continue;
        const notification = content;
        const tweet = unwrapTweetResult(notification?.template?.target_objects?.[0]?.tweet_results?.result
          || notification?.tweet_results?.result);
        const actorResult = notification?.template?.from_users?.[0]?.user_results?.result;
        const tweetUserResult = tweet?.core?.user_results?.result;
        const userResult = actorResult || tweetUserResult;
        const legacyUser = userResult?.legacy || {};
        const coreUser = userResult?.core || {};
        const handle = coreUser.screen_name || legacyUser.screen_name;
        const name = coreUser.name || legacyUser.name;
        const avatar = userResult?.avatar?.image_url || legacyUser.profile_image_url_https;
        const tweetId = tweet?.rest_id || tweet?.legacy?.id_str;
        const msg = cleanText(notification?.rich_message?.text || notification?.message?.text, 240);
        const iconId = notification?.notification_icon || notification?.icon?.id;
        const kind = classifyXNotificationKind(notification, msg);
        const isFollowed = extractXFollowingState(actorResult, tweetUserResult);
        const filteredByRule = !shouldAllowXNotice(kind, iconId, isFollowed);
        const tweetText = cleanText(tweet?.legacy?.full_text, 220);
        const badge = tweetMediaBadge(tweet?.legacy);
        const body = [tweetText || msg, badge].filter(Boolean).join(' ');
        const noticeId = entry?.entryId || notification?.id;
        if (!noticeId || !body) continue;
        const title = name ? `${name}${handle ? ` (@${handle})` : ''} · ${kind}` : (handle ? `@${handle} · ${kind}` : `X · ${kind}`);
        const targetHandle = tweetUserResult?.core?.screen_name || tweetUserResult?.legacy?.screen_name || handle;
        recordItem({
          id: `x:g:${noticeId}`,
          altId: tweetId ? `x:tweet:${tweetId}:${kind}` : undefined,
          channel: 'notices',
          eventTimeMs: parseXNoticeTimeMs(notification, tweet, entry?.sortIndex),
          filteredByRule,
          title,
          body,
          avatarUrl: upgradeXAvatar(avatar),
          targetUrl: targetHandle && tweetId ? `https://x.com/${targetHandle}/status/${tweetId}` : 'https://x.com/notifications',
        }, suppress);
      }
    }
  }

  function parseXDm(data, suppress) {
    const box = data?.inbox_initial_state || data?.user_events || data?.conversation_timeline;
    if (!box || typeof box !== 'object') return;
    if (data?.viewer?.id_str) rich.viewerId = String(data.viewer.id_str);
    const isConversationHistory = Boolean(data?.conversation_timeline);
    const dmSuppress = suppress || isConversationHistory;
    const users = box.users || {};
    const conversations = box.conversations || {};
    for (const entry of (box.entries || [])) {
      const msg = entry?.message;
      const msgData = msg?.message_data;
      if (!msg?.id || !msgData) continue;
      const senderId = String(msgData.sender_id || '');
      if (!senderId || (rich.viewerId && senderId === rich.viewerId)) continue;
      const sender = users[senderId];
      const conversation = msg.conversation_id ? conversations[msg.conversation_id] : undefined;
      const filteredByRule = config.xFollowingOnly && conversation?.trusted === false;
      const attachment = msgData.attachment;
      let badge = '';
      if (attachment?.photo) badge = '[Фото]';
      else if (attachment?.video || attachment?.animated_gif) badge = '[Видео]';
      else if (attachment?.tweet) badge = '[Пост]';
      else if (attachment?.card) badge = '[Карточка]';
      const text = cleanText(msgData.text, 220);
      const body = [text, badge].filter(Boolean).join(' ') || 'Новое сообщение';
      const display = sender?.name
        ? `${sender.name}${sender.screen_name ? ` (@${sender.screen_name})` : ''}`
        : (sender?.screen_name ? `@${sender.screen_name}` : 'X Direct');
      recordItem({
        id: `x:dm:${msg.id}`,
        channel: 'inbox',
        eventTimeMs: parseXDmTimeMs(msg),
        filteredByRule,
        title: `${display} · Личное сообщение`,
        body,
        avatarUrl: upgradeXAvatar(sender?.profile_image_url_https),
        targetUrl: msg.conversation_id ? `https://x.com/messages/${msg.conversation_id}` : 'https://x.com/messages',
      }, dmSuppress);
    }
  }

  function describeIgMessage(item) {
    const type = item?.item_type;
    if (type === 'text') return cleanText(item.text, 220) || 'Сообщение';
    if (type === 'voice_media') return 'Голосовое сообщение';
    if (type === 'clip' || type === 'reel_share') {
      const caption = cleanText(item?.clip?.clip?.caption?.text || item?.reel_share?.text || item?.text, 180);
      return caption ? `[Reels] ${caption}` : '[Reels]';
    }
    if (type === 'media' || type === 'raven_media') {
      const isVideo = item?.media?.media_type === 2 || item?.raven_media?.media_type === 2;
      const tag = isVideo ? '[Видео]' : '[Фото]';
      const caption = cleanText(item?.text, 180);
      return caption ? `${tag} ${caption}` : tag;
    }
    if (type === 'story_share') {
      const text = cleanText(item?.story_share?.text || item?.text, 180);
      return text ? `[История] ${text}` : 'Поделился(ась) историей';
    }
    if (type === 'media_share') {
      const caption = cleanText(item?.media_share?.caption?.text || item?.text, 180);
      return caption ? `[Пост] ${caption}` : 'Поделился(ась) публикацией';
    }
    if (type === 'link') return cleanText(item?.link?.text || item?.text, 200) || '[Ссылка]';
    if (type === 'like') return 'Отметка «Нравится» в чате';
    return cleanText(item?.text, 200) || 'Новое сообщение';
  }

  function parseIgDirect(data, suppress) {
    if (data?.viewer?.pk || data?.viewer?.id) rich.viewerId = String(data.viewer.pk || data.viewer.id);
    const threads = data?.inbox?.threads;
    if (!Array.isArray(threads)) return;
    const wasSeeded = rich.seeded.igDm;
    for (const thread of threads) {
      const item = thread?.last_permanent_item;
      if (!item?.item_id) continue;
      const senderId = String(item.user_id || '');
      if (rich.viewerId && senderId === rich.viewerId) continue;
      const lastSeen = rich.viewerId ? thread?.last_seen_at?.[rich.viewerId]?.timestamp : undefined;
      const isUnread = Number(thread?.read_state || 0) > 0
        || (lastSeen && item.timestamp && String(item.timestamp) > String(lastSeen));
      if (!suppress && !isUnread) {
        markSeen(`ig:dm:${item.item_id}`);
        continue;
      }
      const sender = (thread.users || []).find((user) => String(user?.pk || user?.id || '') === senderId) || thread.users?.[0];
      const senderName = sender?.full_name
        ? `${sender.full_name}${sender.username ? ` (@${sender.username})` : ''}`
        : (sender?.username ? `@${sender.username}` : (thread.thread_title || 'Instagram'));
      recordItem({
        id: `ig:dm:${item.item_id}`,
        channel: 'inbox',
        eventTimeMs: parseEpochMs(item.timestamp),
        channelSeeded: wasSeeded,
        title: `${senderName} · Instagram Direct`,
        body: describeIgMessage(item),
        avatarUrl: sender?.profile_pic_url,
        targetUrl: thread.thread_id
          ? `https://www.instagram.com/direct/t/${thread.thread_id}/`
          : 'https://www.instagram.com/direct/inbox/',
      }, suppress);
    }
    rich.seeded.igDm = true;
  }

  function parseIgNews(data, suppress) {
    const wasSeeded = rich.seeded.igNews;
    for (const story of (data?.new_stories || [])) {
      const id = story?.pk || story?.nid || story?.args?.tuuid;
      const text = cleanText(story?.args?.text, 240);
      if (!id || !text) continue;
      const actor = cleanText(story?.args?.profile_name, 80);
      recordItem({
        id: `ig:n:${id}`,
        channel: 'notices',
        eventTimeMs: parseEpochMs(story?.args?.timestamp),
        channelSeeded: wasSeeded,
        title: actor ? `${actor} · Instagram` : 'Instagram · Уведомление',
        body: text,
        avatarUrl: story?.args?.profile_image,
        targetUrl: 'https://www.instagram.com/notifications/',
      }, suppress);
    }
    rich.seeded.igNews = true;
  }

  function ingestPayload(rawUrl, data, suppress) {
    if (!config.enabled || !data || typeof data !== 'object' || isAuthSurface()) return;
    const url = String(rawUrl || '');
    const effectiveSuppress = suppress || isCursorPaginationUrl(url);
    try {
      if (isX) {
        if (/\/badge_count\//.test(url)) return;
        if (/\/i\/api\/2\/notifications\//.test(url)) parseXNotificationsRest(data, effectiveSuppress);
        if (/\/i\/api\/graphql\/.*NotificationsTimeline/.test(url)) parseXNotificationsGraphql(data, effectiveSuppress);
        if (/\/i\/api\/1\.1\/dm\//.test(url)) parseXDm(data, effectiveSuppress);
        return;
      }
      if (/\/api\/v1\/direct_v2\/inbox/.test(url)) parseIgDirect(data, effectiveSuppress);
      if (/\/api\/v1\/news\/inbox/.test(url)) parseIgNews(data, effectiveSuppress);
    } finally {
      flushState();
    }
  }

  const origFetch = window.fetch;
  if (typeof origFetch === 'function') {
    window.fetch = function (input, init) {
      const url = typeof input === 'string'
        ? input
        : (typeof URL !== 'undefined' && input instanceof URL
          ? input.href
          : (input instanceof Request ? input.url : ''));
      if (isSameOriginUrl(url)) {
        if (input instanceof Request) recordHeaders(input.headers);
        if (init?.headers) recordHeaders(init.headers);
      }
      const pending = origFetch.apply(this, arguments);
      if (config.enabled
        && isSameOriginUrl(url)
        && /\/(?:i\/api\/(?:2\/notifications|graphql\/.*NotificationsTimeline|1\.1\/dm)|api\/v1\/(?:direct_v2|news)\/inbox)/.test(url)) {
        const suppress = Date.now() < rich.bootUntil;
        pending.then((response) => {
          const ct = response?.headers?.get('content-type') || '';
          if (response?.ok && ct.includes('json')) {
            return response.clone().json().then((data) => ingestPayload(url, data, suppress));
          }
          return undefined;
        }).catch(() => {});
      }
      return pending;
    };
  }

  const xhrProto = typeof XMLHttpRequest !== 'undefined' ? XMLHttpRequest.prototype : undefined;
  if (xhrProto) {
    const origOpen = xhrProto.open;
    const origSetHeader = xhrProto.setRequestHeader;
    const origSend = xhrProto.send;
    xhrProto.open = function (method, url) {
      this.__egoistUrl = typeof url === 'string' ? url : String(url || '');
      return origOpen.apply(this, arguments);
    };
    xhrProto.setRequestHeader = function (name, value) {
      if (isSameOriginUrl(this.__egoistUrl)) recordHeaders([[name, value]]);
      return origSetHeader.apply(this, arguments);
    };
    xhrProto.send = function () {
      const url = this.__egoistUrl || '';
      if (config.enabled
        && isSameOriginUrl(url)
        && /\/(?:i\/api\/(?:2\/notifications|graphql\/.*NotificationsTimeline|1\.1\/dm)|api\/v1\/(?:direct_v2|news)\/inbox)/.test(url)) {
        const suppress = Date.now() < rich.bootUntil;
        this.addEventListener('load', () => {
          try {
            if (this.status < 200 || this.status >= 300) return;
            if (this.responseType === 'json' && this.response && typeof this.response === 'object') {
              ingestPayload(url, this.response, suppress);
            } else if ((!this.responseType || this.responseType === 'text')
              && typeof this.responseText === 'string' && this.responseText.startsWith('{')) {
              ingestPayload(url, JSON.parse(this.responseText), suppress);
            }
          } catch {}
        }, { once: true });
      }
      return origSend.apply(this, arguments);
    };
  }

  window.__egoistSocialConfigure = function (next) {
    if (!next || typeof next !== 'object') return;
    if (typeof next.enabled === 'boolean') config.enabled = next.enabled;
    if (typeof next.xFollowingOnly === 'boolean') config.xFollowingOnly = next.xFollowingOnly;
    if (next.resetCutoff || !config.enabled) {
      rich.queue.length = 0;
      rich.filteredNoticeSignal = false;
      rich.seeded.igDm = false;
      rich.seeded.igNews = false;
      rich.cutoffMs = Math.max(rich.cutoffMs, Date.now() - CLOCK_SKEW_MS);
      saveState();
    }
  };

  window.__egoistSocialTriggerRefresh = function (noticesRose, inboxRose) {
    if (!config.enabled || isAuthSurface() || typeof origFetch !== 'function') return;
    const now = Date.now();
    if (isX) {
      if (!rich.xHeaders.authorization) return;
      if (noticesRose && now - rich.lastRefresh.notices >= REFRESH_COOLDOWN_MS) {
        rich.lastRefresh.notices = now;
        const url = '/i/api/2/notifications/all.json?count=10&include_profile_interstitial_type=1&tweet_mode=extended';
        origFetch.call(window, url, { credentials: 'include', headers: { ...rich.xHeaders } })
          .then((r) => (r.ok ? r.json() : null))
          .then((data) => { if (data) ingestPayload(url, data, false); })
          .catch(() => {});
      }
      if (inboxRose && now - rich.lastRefresh.inbox >= REFRESH_COOLDOWN_MS) {
        rich.lastRefresh.inbox = now;
        const url = '/i/api/1.1/dm/inbox_initial_state.json?nsfw_filtering_enabled=false&include_profile_interstitial_type=1&dm_users=false&include_ext_alt_text=true';
        origFetch.call(window, url, { credentials: 'include', headers: { ...rich.xHeaders } })
          .then((r) => (r.ok ? r.json() : null))
          .then((data) => { if (data) ingestPayload(url, data, false); })
          .catch(() => {});
      }
      return;
    }
    if (!Object.keys(rich.igHeaders).length) return;
    if (inboxRose && now - rich.lastRefresh.inbox >= REFRESH_COOLDOWN_MS) {
      rich.lastRefresh.inbox = now;
      const url = '/api/v1/direct_v2/inbox/?persistentBadging=true&folder=&limit=8&thread_message_limit=1';
      origFetch.call(window, url, { credentials: 'include', headers: { ...rich.igHeaders } })
        .then((r) => (r.ok ? r.json() : null))
        .then((data) => { if (data) ingestPayload(url, data, false); })
        .catch(() => {});
    }
    if (noticesRose && now - rich.lastRefresh.notices >= REFRESH_COOLDOWN_MS) {
      rich.lastRefresh.notices = now;
      const url = '/api/v1/news/inbox/';
      origFetch.call(window, url, { credentials: 'include', headers: { ...rich.igHeaders } })
        .then((r) => (r.ok ? r.json() : null))
        .then((data) => { if (data) ingestPayload(url, data, false); })
        .catch(() => {});
    }
  };

  window.__egoistSocialDrainQueue = function () {
    return rich.queue.splice(0, 12);
  };

  window.__egoistSocialConsumeFiltered = function () {
    const value = rich.filteredNoticeSignal;
    rich.filteredNoticeSignal = false;
    return value;
  };
})();
