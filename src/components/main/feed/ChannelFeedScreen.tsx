import {
  memo, useEffect, useLayoutEffect, useMemo, useRef, useState,
} from '../../../lib/teact/teact';
import { getActions } from '../../../global';

import type { ChannelFeedMode } from '../../../api/gramjs/methods/channelFeed.types';
import type { ApiChat, ApiMessage } from '../../../api/types';
import type { ChannelFeedApi, ChannelFeedPost } from './channelFeed';

import { requestMeasure, requestMutation } from '../../../lib/fasterdom/fasterdom';
import { getServerTimeOffset } from '../../../util/serverTime';
import { ChannelFeed } from './channelFeed';
import { CHANNEL_FEED_REGION_ID } from './channelFeedNavigation';
import { getChannelFeedStrings } from './channelFeedStrings';
import { subscribeToFeedUpdates } from './channelFeedUpdates';
import { useChannelNewsSponsored } from './channelNewsSponsored';
import { ChannelNewsSponsoredCard } from './channelNewsSponsoredCard';
import { getChannelNewsToolStrings } from './channelNewsToolStrings';
import useChannelFeedEnd from './useChannelFeedEnd';
import useChannelFeedPullRefresh from './useChannelFeedPullRefresh';
import useChannelNewsInterests from './useChannelNewsInterests';

import useFlag from '../../../hooks/useFlag';
import useForceUpdate from '../../../hooks/useForceUpdate';
import { useIntersectionObserver } from '../../../hooks/useIntersectionObserver';
import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import Icon from '../../common/icons/Icon';
import ChannelFeedCard from './ChannelFeedCard';
import ChannelNewsInterests from './ChannelNewsInterests';
import ChannelNewsTools from './ChannelNewsTools';

import styles from './ChannelFeedScreen.module.scss';

const EXPANDED_KEY = 'news-posts-expanded';
const MODES = ['recommended', 'following'] as const;
const PANELS = [...MODES, 'search'] as const;
const VISIBLE_POSTS_STEP = 18;
const MAX_LOADS_WITHOUT_POSTS = 4;
const CACHE_REFRESH_INTERVAL = 2 * 60 * 1000;
const MAX_TTL_TIMER_DELAY = 2 ** 31 - 1;
const READ_SETTLE_DELAY = 400;
const REFRESH_FEEDBACK_DURATION = 1600;
const MEDIA_PREFETCH_MARGIN = '160px 0px';
const INITIAL_VISIBLE_COUNT = { recommended: VISIBLE_POSTS_STEP, following: VISIBLE_POSTS_STEP };
const createFeeds = (
  api: ChannelFeedApi, canReadChat: Props['canReadChat'], canReadMessage: Props['canReadMessage'],
  shouldRefresh?: boolean,
) => ({
  recommended: new ChannelFeed(api, 'recommended', canReadChat, canReadMessage, undefined, shouldRefresh),
  following: new ChannelFeed(api, 'following', canReadChat, canReadMessage),
});

type Props = {
  accountId: string;
  api: ChannelFeedApi;
  canReadChat?: (chat: ApiChat) => boolean;
  canReadMessage?: (message: ApiMessage) => boolean;
  isOnline: boolean;
  connectionError?: string;
  isVisible: boolean;
  shouldResetTab?: boolean;
  returnPostKey?: string;
  onPost: (post: ChannelFeedPost) => void;
  onClose: NoneToVoidFunction;
};
type FeedPanel = typeof PANELS[number];

function tabId(mode: ChannelFeedMode) {
  return `telegram-feed-${mode}-tab`;
}

function panelId(panel: FeedPanel) {
  return `telegram-feed-${panel}-panel`;
}

function ChannelFeedScreen({
  accountId, api, canReadChat, canReadMessage, isOnline, connectionError, isVisible, shouldResetTab,
  returnPostKey, onPost, onClose,
}: Props) {
  const lang = useLang();
  const strings = getChannelFeedStrings(lang.code);
  const [queryInput, setQueryInput] = useState('');
  const [query, setQuery] = useState('');
  const [isExpanded, setIsExpanded] = useState(() => localStorage.getItem(EXPANDED_KEY) !== 'false');
  const [isInterestsOpen, openInterests, closeInterests] = useFlag();
  const [selectedMode, setSelectedMode] = useState<ChannelFeedMode>('recommended');
  const [visibleCount, setVisibleCount] = useState(INITIAL_VISIBLE_COUNT);
  const [feeds, setFeeds] = useState(() => createFeeds(api, canReadChat, canReadMessage));
  const [retryTime, setRetryTime] = useState(0);
  const [loadRevision, setLoadRevision] = useState(0);
  const [searchVisibleCount, setSearchVisibleCount] = useState(VISIBLE_POSTS_STEP);
  const [refreshingModel, setRefreshingModel] = useState<ChannelFeed>();
  const [didRefresh, setDidRefresh] = useState(false);
  const progressRef = useRef(new WeakMap<ChannelFeed, number>());
  const isMountedRef = useRef(true);
  const isRequestInFlightRef = useRef(false);
  const lastEntryRef = useRef(0);
  const titleRef = useRef<HTMLHeadingElement>();
  const pullIndicatorRef = useRef<HTMLSpanElement>();
  const refreshScopeRef = useRef(0);
  const recommendedPanelRef = useRef<HTMLDivElement>();
  const followingPanelRef = useRef<HTMLDivElement>();
  const searchPanelRef = useRef<HTMLDivElement>();
  const recommendedMedia = useIntersectionObserver({ rootRef: recommendedPanelRef, margin: MEDIA_PREFETCH_MARGIN });
  const followingMedia = useIntersectionObserver({ rootRef: followingPanelRef, margin: MEDIA_PREFETCH_MARGIN });
  const searchMedia = useIntersectionObserver({ rootRef: searchPanelRef, margin: MEDIA_PREFETCH_MARGIN });
  const mediaObservers = {
    recommended: recommendedMedia.observe, following: followingMedia.observe, search: searchMedia.observe,
  };
  const canObserveMedia = typeof IntersectionObserver === 'function';
  const seenRef = useRef<{ feed: ChannelFeed; keys: Set<string> }>();
  const isSearching = Boolean(queryInput.trim() || query);
  const mode = isSearching ? 'recommended' : selectedMode;
  const activePanel = isSearching ? 'search' : mode;
  const searchFeed = useMemo(() => query
    ? new ChannelFeed(api, 'recommended', canReadChat, canReadMessage, query) : undefined,
  [api, canReadChat, canReadMessage, query]);
  const recommendedFeed = isSearching ? searchFeed : feeds.recommended;
  const panelRefs = { recommended: recommendedPanelRef, following: followingPanelRef, search: searchPanelRef };
  const activePanelRef = panelRefs[activePanel];
  const forceUpdate = useForceUpdate();
  const cooldownRef = useRef(0);
  const formatDate = useMemo(() => new Intl.DateTimeFormat(lang.code || undefined, {
    month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
  }), [lang.code]);

  const canUsePanel = useLastCallback((target: ChannelFeedMode) => Boolean(
    isMountedRef.current && isVisible && mode === target
    && activePanelRef.current?.isConnected && !activePanelRef.current.closest('[inert]') && !document.hidden,
  ));
  const canContinue = useLastCallback((target: ChannelFeedMode, model: ChannelFeed) => (
    isOnline && canUsePanel(target)
    && (target === 'following' ? feeds.following : recommendedFeed) === model
  ));
  const getVisibleCount = (target: FeedPanel) => (
    target === 'search' ? searchVisibleCount : visibleCount[target]
  );
  const loadMore = useLastCallback((target: ChannelFeedMode, shouldRetry = false) => {
    const model = target === 'following' ? feeds.following : recommendedFeed;
    if (!model || isRequestInFlightRef.current || !canContinue(target, model)
      || Date.now() < cooldownRef.current) return false;
    const { posts, hasMore } = model.getSnapshot();
    if (!hasMore) return false;
    const previousKeys = new Set(posts.map(({ key }) => key));
    const noProgressLoads = shouldRetry ? 0 : (progressRef.current.get(model) ?? 0);
    progressRef.current.set(model, noProgressLoads);
    isRequestInFlightRef.current = true;
    void model.load(() => canContinue(target, model)).finally(() => {
      cooldownRef.current = Math.max(cooldownRef.current, model.getRetryAt());
      if (canContinue(target, model)) {
        const next = model.getSnapshot();
        const hasNewPosts = next.posts.some(({ key }) => !previousKeys.has(key));
        if (hasNewPosts || (next.error !== 'network' && Date.now() >= cooldownRef.current)) {
          progressRef.current.set(model, hasNewPosts ? 0 : noProgressLoads + 1);
        }
      }
      isRequestInFlightRef.current = false;
      if (isMountedRef.current) setLoadRevision((revision) => revision + 1);
    });
    forceUpdate();
    return true;
  });

  const handleListEnd = useLastCallback((panel: HTMLDivElement) => {
    const model = mode === 'following' ? feeds.following : recommendedFeed;
    if (!model || activePanelRef.current !== panel || !canUsePanel(mode)) return false;
    const snapshot = model.getSnapshot();
    if (snapshot.needsRefresh && !shouldRetry(activePanel) && loadMore(mode)) return true;
    if (snapshot.posts.length > getVisibleCount(activePanel)) {
      if (isSearching) setSearchVisibleCount((count) => count + VISIBLE_POSTS_STEP);
      else setVisibleCount((counts) => ({ ...counts, [mode]: counts[mode] + VISIBLE_POSTS_STEP }));
      return true;
    }
    return !shouldRetry(activePanel) && loadMore(mode);
  });

  useEffect(() => {
    isMountedRef.current = true;
    const unsubscribe = subscribeToFeedUpdates(accountId, (update, chat) => {
      const recommended = feeds.recommended.applyUpdate(update, chat);
      const following = feeds.following.applyUpdate(update, chat);
      const search = searchFeed?.applyUpdate(update, chat);
      if (recommended || following || search) forceUpdate();
    });
    return () => {
      isMountedRef.current = false;
      unsubscribe();
    };
  }, [accountId, feeds, searchFeed, forceUpdate]);

  useLayoutEffect(() => {
    if (!searchPanelRef.current || !isSearching) return;
    searchPanelRef.current.scrollTop = 0;
    setSearchVisibleCount(VISIBLE_POSTS_STEP);
  }, [isSearching, query, searchPanelRef]);

  useLayoutEffect(() => {
    if (!isVisible) return;
    if (shouldResetTab) {
      const now = Date.now();
      if (lastEntryRef.current && now - lastEntryRef.current >= CACHE_REFRESH_INTERVAL) {
        setVisibleCount(INITIAL_VISIBLE_COUNT);
        setFeeds(createFeeds(api, canReadChat, canReadMessage, true));
        if (recommendedPanelRef.current) recommendedPanelRef.current.scrollTop = 0;
        if (followingPanelRef.current) followingPanelRef.current.scrollTop = 0;
      }
      lastEntryRef.current = now;
      setSelectedMode('recommended');
    }
    if (returnPostKey) {
      const panel = [recommendedPanelRef.current, followingPanelRef.current, searchPanelRef.current]
        .find((candidate) => candidate && !candidate.hidden);
      const buttons = panel?.querySelectorAll<HTMLButtonElement>('[data-feed-post]') || [];
      const post = Array.from(buttons).find((button) => button.dataset.feedPost === returnPostKey);
      if (post) {
        post.focus({ preventScroll: true });
        post.scrollIntoView?.({ block: 'nearest' });
        return;
      }
    }
    titleRef.current?.focus({ preventScroll: true });
  }, [
    api, canReadChat, canReadMessage, isVisible, returnPostKey, shouldResetTab,
    recommendedPanelRef, followingPanelRef, searchPanelRef,
  ]);

  const retryAt = cooldownRef.current;
  const isWaiting = retryAt > retryTime;
  useEffect(() => {
    if (!isWaiting || !isVisible) return;
    const now = Date.now();
    if (now >= retryAt) {
      setRetryTime(now);
      return;
    }
    const timer = window.setTimeout(() => setRetryTime(Date.now()), Math.min(retryAt - now, MAX_TTL_TIMER_DELAY));
    return () => window.clearTimeout(timer);
  }, [retryAt, retryTime, isWaiting, isVisible]);

  const snapshots = {
    recommended: feeds.recommended.getSnapshot(),
    following: feeds.following.getSnapshot(),
    search: searchFeed?.getSnapshot(),
  };
  const activeSnapshot = snapshots[activePanel];
  const interestIndex = snapshots.recommended?.interestIndex;
  const interests = useChannelNewsInterests({
    accountId,
    isActive: isVisible && isOnline,
    shouldLoad: isInterestsOpen || (mode === 'recommended' && !queryInput.trim() && interestIndex !== undefined),
  });
  const toggleExpanded = useLastCallback(() => {
    const next = !isExpanded;
    localStorage.setItem(EXPANDED_KEY, String(next));
    setIsExpanded(next);
  });
  const handleOpenInterests = useLastCallback(() => {
    openInterests();
    void interests.reload();
  });
  const showSavedInterests = useLastCallback(() => {
    getActions().showNotification({ message: getChannelNewsToolStrings(lang.code).interestsSaved });
  });
  const renderInterests = (index: number) => (
    !queryInput.trim() && !isInterestsOpen && index === interestIndex ? (
      <ChannelNewsInterests key="inline-interests" interests={interests} isInline onSaved={showSavedInterests} />
    ) : undefined
  );
  const activeModel = mode === 'following' ? feeds.following : recommendedFeed;
  const activeProgress = activeModel && progressRef.current.get(activeModel);
  const isSearchPending = isSearching && queryInput.trim() !== query;
  const isRefreshing = Boolean(activeModel && activeModel === refreshingModel);
  const canRefresh = Boolean(activeModel && isVisible && isOnline && !isInterestsOpen
    && !isSearchPending && !isWaiting && !isRequestInFlightRef.current);
  const canStartRefresh = useLastCallback(() => Boolean(
    canRefresh && !isRequestInFlightRef.current && canUsePanel(mode),
  ));
  useLayoutEffect(() => {
    refreshScopeRef.current++;
    setDidRefresh(false);
  }, [accountId, activeModel, activePanel, isVisible, isOnline, isSearchPending, isInterestsOpen, refreshScopeRef]);
  useEffect(() => {
    if (!didRefresh) return undefined;
    const timer = window.setTimeout(() => setDidRefresh(false), REFRESH_FEEDBACK_DURATION);
    return () => window.clearTimeout(timer);
  }, [didRefresh]);
  const refresh = useLastCallback(() => {
    const model = activeModel;
    if (!model || !canStartRefresh() || Date.now() < cooldownRef.current) return;
    const scope = refreshScopeRef.current;
    const panel = activePanel;
    const root = activePanelRef.current;
    const canApply = () => scope === refreshScopeRef.current && canContinue(mode, model);
    isRequestInFlightRef.current = true;
    setDidRefresh(false);
    setRefreshingModel(model);
    void model.refresh(canApply).then((result) => {
      if (!canApply()) return;
      if (result.status === 'updated') {
        progressRef.current.set(model, 0);
        if (panel === 'search') setSearchVisibleCount(VISIBLE_POSTS_STEP);
        else setVisibleCount((counts) => ({ ...counts, [panel]: VISIBLE_POSTS_STEP }));
        requestMutation(() => {
          if (root && canApply()) root.scrollTop = 0;
        });
        setDidRefresh(true);
      } else if (result.status === 'failed') {
        getActions().showNotification({
          message: result.error === 'rateLimit' ? strings.rateLimit : strings.refreshFailed,
        });
      }
    }).finally(() => {
      cooldownRef.current = Math.max(cooldownRef.current, model.getRetryAt());
      isRequestInFlightRef.current = false;
      if (!isMountedRef.current) return;
      setRefreshingModel(undefined);
      setLoadRevision((revision) => revision + 1);
    });
  });
  useChannelFeedPullRefresh(activePanelRef, pullIndicatorRef, canRefresh, activeModel, canStartRefresh, refresh);
  const closeOnAccessDenied = useLastCallback(() => {
    if (isVisible && activeSnapshot?.error === 'access') onClose();
  });
  useEffect(() => {
    closeOnAccessDenied();
  }, [isVisible, activeSnapshot?.error, closeOnAccessDenied]);

  const shouldRetry = (target: FeedPanel) => {
    const model = target === 'search' ? searchFeed : feeds[target];
    const snapshot = snapshots[target];
    if (!model || !snapshot) return false;
    const {
      error, hasMore, needsRefresh, retryAt: modelRetryAt,
    } = snapshot;
    return hasMore && (error === 'network' || (error === 'rateLimit' && !modelRetryAt)
      || (!needsRefresh && (progressRef.current.get(model) ?? 0) >= MAX_LOADS_WITHOUT_POSTS));
  };
  const canLoadMore = isOnline && !isWaiting && !isRequestInFlightRef.current
    && Boolean(activeSnapshot?.hasMore) && !shouldRetry(activePanel);
  useChannelFeedEnd(
    activePanelRef,
    Boolean(isVisible && !isSearchPending
      && ((activeSnapshot && activeSnapshot.posts.length > getVisibleCount(activePanel)) || canLoadMore)),
    activeProgress === undefined || Boolean(activeSnapshot?.needsRefresh && canLoadMore),
    loadRevision,
    getVisibleCount(activePanel),
    handleListEnd,
  );
  const sponsored = useChannelNewsSponsored({
    accountId,
    mode,
    scopeKey: feeds[mode],
    active: isVisible && isOnline && !isSearching && activeSnapshot?.error !== 'access',
    panelRef: activePanelRef,
    posts: activeSnapshot?.posts.slice(0, getVisibleCount(activePanel)) || [],
    hasMore: Boolean(activeSnapshot
      && (activeSnapshot.hasMore || activeSnapshot.posts.length > getVisibleCount(activePanel))),
  });
  const addedPosts = snapshots.following.posts.length;
  const addedReadPosition = snapshots.following.readPosition;
  useEffect(() => {
    const panel = followingPanelRef.current;
    const feed = feeds.following;
    if (!panel || !isVisible || !isOnline || mode !== 'following' || !addedPosts) return undefined;
    if (seenRef.current?.feed !== feed) seenRef.current = { feed, keys: new Set() };
    const seen = seenRef.current.keys;
    let isDisposed = false;
    let isScheduled = false;
    let timer: number | undefined;
    const check = () => {
      if (isDisposed || isScheduled || !canContinue('following', feed) || !document.hasFocus()) return;
      isScheduled = true;
      requestMeasure(() => {
        isScheduled = false;
        if (isDisposed || !canContinue('following', feed) || !document.hasFocus()) return;
        const viewport = panel.getBoundingClientRect();
        const cards = panel.querySelectorAll<HTMLElement>('[data-news-post-key]');
        // Отметку можно поставить, когда нижний край карточки попал в область просмотра.
        let first = 0;
        let last = cards.length;
        while (first < last) {
          const middle = Math.floor((first + last) / 2);
          if (cards[middle].getBoundingClientRect().bottom <= viewport.top) first = middle + 1;
          else last = middle;
        }
        for (let i = first; i < cards.length; i++) {
          const card = cards[i];
          if (card.getBoundingClientRect().bottom > viewport.bottom) break;
          seen.add(card.dataset.newsPostKey!);
        }
        if (timer !== undefined || !feed.getReadTarget(seen)) return;
        const remaining = Math.max(READ_SETTLE_DELAY, feed.getReadRetryAt() - Date.now());
        if (!Number.isFinite(remaining)) return;
        timer = window.setTimeout(() => {
          timer = undefined;
          if (isDisposed || !canContinue('following', feed) || !document.hasFocus()) return;
          const target = feed.getReadTarget(seen);
          if (!target) return;
          void feed.readThrough(target).then(() => {
            cooldownRef.current = Math.max(cooldownRef.current, feed.getRetryAt());
            if (isMountedRef.current) forceUpdate();
            check();
          });
        }, Math.min(remaining, MAX_TTL_TIMER_DELAY));
      });
    };
    panel.addEventListener('scroll', check, { passive: true });
    window.addEventListener('focus', check);
    window.addEventListener('resize', check);
    document.addEventListener('visibilitychange', check);
    const resizeObserver = typeof ResizeObserver === 'function' ? new ResizeObserver(check) : undefined;
    resizeObserver?.observe(panel);
    check();
    return () => {
      isDisposed = true;
      window.clearTimeout(timer);
      resizeObserver?.disconnect();
      panel.removeEventListener('scroll', check);
      window.removeEventListener('focus', check);
      window.removeEventListener('resize', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [
    addedPosts, addedReadPosition, canContinue, cooldownRef, feeds.following, followingPanelRef, forceUpdate,
    isMountedRef, isOnline, isVisible, loadRevision, mode, seenRef, visibleCount.following,
  ]);
  const expiresAt = Math.min(
    snapshots.recommended.expiresAt ?? Infinity, snapshots.following.expiresAt ?? Infinity,
    snapshots.search?.expiresAt ?? Infinity,
  );
  useEffect(() => {
    if (!Number.isFinite(expiresAt)) return;
    let timer: number | undefined;
    const checkExpiry = () => {
      window.clearTimeout(timer);
      const remaining = (expiresAt - getServerTimeOffset()) * 1000 - Date.now();
      if (remaining <= 0) {
        forceUpdate();
      } else {
        timer = window.setTimeout(checkExpiry, Math.min(remaining, MAX_TTL_TIMER_DELAY));
      }
    };
    checkExpiry();
    document.addEventListener('visibilitychange', checkExpiry);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', checkExpiry);
    };
  }, [expiresAt, forceUpdate]);

  function handleTabKey(event: React.KeyboardEvent<HTMLButtonElement>, currentMode: ChannelFeedMode) {
    const isArrowKey = event.key === 'ArrowLeft' || event.key === 'ArrowRight';
    const next = event.key === 'Home' ? MODES[0] : event.key === 'End' ? MODES[1]
      : isArrowKey ? MODES[1 - MODES.indexOf(currentMode)] : undefined;
    if (!next) return;
    event.preventDefault();
    switchTab(next);
    document.getElementById(tabId(next))?.focus();
  }

  function switchTab(next: ChannelFeedMode) {
    setQueryInput('');
    setQuery('');
    setSelectedMode(next);
  }

  const removePost = useLastCallback((key: string) => {
    feeds.recommended.hidePost(key);
    searchFeed?.hidePost(key);
    forceUpdate();
  });

  return (
    <section
      className={styles.feed}
      id={CHANNEL_FEED_REGION_ID}
      hidden={!isVisible}
      aria-labelledby="telegram-feed-title"
    >
      <header className={styles.header}>
        <div className={styles.reading}>
          <div className={styles.titleBar}>
            <h1 id="telegram-feed-title" className={styles.title} ref={titleRef} tabIndex={-1}>{strings.feed}</h1>
            <ChannelNewsTools
              isActive={isVisible}
              isExpanded={isExpanded}
              queryInput={queryInput}
              onQueryInput={setQueryInput}
              onQuery={setQuery}
              onInterests={handleOpenInterests}
              onToggleExpanded={toggleExpanded}
            />
            <button
              type="button"
              className={`${styles.control} ${styles.refreshButton}`}
              aria-label={strings.refresh}
              aria-controls={panelId(activePanel)}
              aria-disabled={!canRefresh}
              aria-busy={isRefreshing}
              data-refreshed={didRefresh || undefined}
              title={strings.refresh}
              onClick={refresh}
            >
              <Icon name={didRefresh ? 'check' : 'reload'} />
            </button>
            <button type="button" id="telegram-feed-to-chats" className={styles.control} onClick={onClose}>
              {strings.toChats}
            </button>
          </div>
          <div role="tablist" className={styles.tabs} aria-label={strings.sections}>
            {MODES.map((target) => (
              <button
                key={target}
                id={tabId(target)}
                type="button"
                className={styles.control}
                role="tab"
                aria-selected={mode === target}
                aria-controls={panelId(target)}
                tabIndex={mode === target ? 0 : -1}
                onKeyDown={(event) => handleTabKey(event, target)}
                onClick={() => switchTab(target)}
              >
                {strings[target]}
              </button>
            ))}
          </div>
        </div>
        <span aria-hidden="true" className={styles.pullIndicator} ref={pullIndicatorRef}>
          <Icon name="reload" />
        </span>
        <span role="status" className="visually-hidden">
          {isRefreshing ? strings.refreshing : didRefresh ? strings.refreshed : ''}
        </span>
      </header>
      {PANELS.map((target) => {
        const snapshot = snapshots[target];
        const { hasMore, isLoading, error } = snapshot || {};
        const posts = target === 'search' && isSearchPending ? [] : (snapshot?.posts || []);
        const limit = getVisibleCount(target);
        const hasRetry = shouldRetry(target);
        const failure = error && (error !== 'rateLimit' || hasRetry) ? strings[error] : undefined;
        const empty = target === 'search' ? strings.searchEmpty
          : target === 'following' ? strings.followingEmpty : strings.recommendedEmpty;
        const onlineStatus = (isLoading && !isRefreshing) || (target === 'search' && isSearchPending) ? strings.loading
          : isWaiting ? strings.rateLimit : failure || (hasRetry ? strings.network : undefined)
            || (!posts.length && !hasMore ? empty : undefined);
        const status = isOnline ? onlineStatus : connectionError || strings.offline;
        return (
          <div
            key={target}
            className={`${styles.stream} custom-scroll`}
            role="tabpanel"
            ref={panelRefs[target]}
            id={panelId(target)}
            aria-labelledby={target === 'search' ? undefined : tabId(target)}
            aria-label={target === 'search' ? getChannelNewsToolStrings(lang.code).search : undefined}
            tabIndex={0}
            hidden={activePanel !== target}
          >
            <div className={`${styles.reading} ${styles.posts}`} teactFastList>
              {[
                target === activePanel && !isSearching && sponsored.leadingPlacement && (
                  <ChannelNewsSponsoredCard
                    key={sponsored.leadingPlacement.message.randomId}
                    accountId={accountId}
                    placement={sponsored.leadingPlacement}
                    active={isVisible && isOnline}
                    panelRef={activePanelRef}
                    onRemove={sponsored.removePlacement}
                  />
                ),
                ...posts.slice(0, limit).flatMap((post, index) => {
                  const sponsoredPost = target === activePanel && !isSearching ? sponsored.getPlacementAfter(post.key)
                    : undefined;
                  return [
                    target === 'recommended' && renderInterests(index),
                    <ChannelFeedCard
                      key={post.key}
                      post={post}
                      active={isVisible && target === activePanel}
                      accountId={accountId}
                      formatDate={formatDate}
                      isExpanded={isExpanded}
                      ratingEnabled={target === 'recommended'}
                      surface={target === 'following' ? 'added' : target === 'search' ? 'search' : 'feed'}
                      observe={canObserveMedia ? mediaObservers[target] : undefined}
                      onPost={onPost}
                      onRemove={removePost}
                    />,
                    sponsoredPost && (
                      <ChannelNewsSponsoredCard
                        key={sponsoredPost.message.randomId}
                        accountId={accountId}
                        placement={sponsoredPost}
                        active={isVisible && isOnline}
                        panelRef={activePanelRef}
                        onRemove={sponsored.removePlacement}
                      />
                    ),
                  ];
                }),
                target === 'recommended' && renderInterests(Math.min(posts.length, limit)),
                status && <p key="feed-status" className={styles.status} role="status">{status}</p>,
                hasRetry && !connectionError && (
                  <button
                    key="feed-retry"
                    type="button"
                    className={styles.control}
                    disabled={isRequestInFlightRef.current || !isOnline || isWaiting}
                    onClick={() => loadMore(target === 'search' ? 'recommended' : target, true)}
                  >
                    {strings.retry}
                  </button>
                ),
                <div key="feed-end" data-feed-end aria-hidden="true" />,
              ].filter(Boolean)}
            </div>
          </div>
        );
      })}
      {isInterestsOpen && isVisible && <ChannelNewsInterests interests={interests} onClose={closeInterests} />}
    </section>
  );
}

export default memo(ChannelFeedScreen);
