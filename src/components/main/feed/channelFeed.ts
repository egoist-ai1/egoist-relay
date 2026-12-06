import type {
  ChannelFeedAdded, ChannelFeedEntry, ChannelFeedFailure, ChannelFeedForYou, ChannelFeedItem, ChannelFeedMode,
  ChannelFeedPosition, ChannelFeedRead, ChannelFeedResult,
} from '../../../api/gramjs/methods/channelFeed.types';
import type { ApiChat, ApiMessage, ApiUpdate } from '../../../api/types';

import { getServerTime } from '../../../util/serverTime';
import { compareChannelFeedPositions } from '../../../api/gramjs/methods/channelFeed.types';

const FIRST_READ_RETRY_DELAY = 5000;
const MAX_READ_RETRY_DELAY = 10 * 60 * 1000;

type Recommendation = { id: string; rank: number };
type Failure = { error: ChannelFeedFailure; retryAt?: number };
type Entry = ChannelFeedEntry & { order: number; recommendation?: Recommendation };

export type ChannelFeedRefreshResult =
  { status: 'updated' }
  | { status: 'skipped' }
  | ({ status: 'failed' } & Failure);

export type ChannelFeedApi = {
  forYou: (query?: string, refresh?: boolean) => Promise<ChannelFeedForYou>;
  added: (offset?: ChannelFeedPosition) => Promise<ChannelFeedAdded>;
  readAdded: (position: ChannelFeedPosition) => Promise<ChannelFeedRead>;
};

export type ChannelFeedPost = {
  key: string;
  chat: ApiChat;
  message: ApiMessage;
  albumMessages?: ApiMessage[];
  commentsCount?: number;
  commentsMessageId?: number;
  recommendation?: Recommendation;
};

export function canPreviewChannelFeedMessage({ content, isEphemeral }: ApiMessage) {
  return !isEphemeral && content.ttlSeconds === undefined && !content.paidMedia && !content.invoice;
}

function messageKey(chatId: string, id: number) {
  return `${chatId}:${id}`;
}

function positionOf({ chatId, id, date }: ApiMessage): ChannelFeedPosition {
  return { chatId, id, date };
}

async function read<T>(request: () => Promise<ChannelFeedResult<T>>): Promise<ChannelFeedResult<T>> {
  try {
    return await request();
  } catch {
    return { error: 'network' };
  }
}

function buildPost(key: string, chat: ApiChat, entries: Entry[]): ChannelFeedPost {
  const first = entries[0];
  const albumMessages = first.message.groupedId
    ? entries.map(({ message }) => message).sort((left, right) => left.id - right.id) : undefined;
  const commented = entries.find(({ commentsCount }) => commentsCount !== undefined);
  const metadata = {
    key,
    chat,
    albumMessages,
    commentsCount: commented?.commentsCount,
    commentsMessageId: commented?.message.id,
    recommendation: first.recommendation,
  };
  if (entries.length === 1) return { ...metadata, message: first.message };
  const newestFirst = entries.map(({ message }) => message).sort((left, right) => (
    compareChannelFeedPositions(positionOf(right), positionOf(left))
  ));
  const visible = newestFirst.filter((message) => (
    canPreviewChannelFeedMessage(message) && !message.restrictionReasons?.length
  ));
  const latest = visible[0] || newestFirst[0];
  const text = visible.find(({ content }) => content.text?.text)?.content.text;
  const isProtected = newestFirst.some((message) => message.isProtected);
  return { ...metadata, message: { ...latest, isProtected, content: { ...latest.content, text } } };
}

export class ChannelFeed {
  private entries = new Map<string, Entry>();

  private chats = new Map<string, ApiChat>();

  private inaccessible = new Set<string>();

  private removedMessages = new Set<string>();

  private hiddenPosts = new Set<string>();

  private changedMessages = new Map<string, Partial<ApiMessage>>();

  private interestBoundary?: number;

  private nextOrder = 0;

  private offset?: ChannelFeedPosition;

  private revalidationOffset?: ChannelFeedPosition;

  private addedMembership = new Map<string, boolean>();

  private hasRequestedAdded = false;

  private addedRefreshRevision = 0;

  private appliedAddedRefreshRevision = 0;

  private readPosition?: ChannelFeedPosition;

  private done = false;

  private failure?: Failure;

  private retryAt = 0;

  private readRetryAt = 0;

  private readRetryDelay = 0;

  private loading = false;

  private isReading = false;

  private snapshotRevision = 0;

  private cachedSnapshot?: {
    revision: number;
    minExpiry?: number;
    value: {
      posts: ChannelFeedPost[];
      interestIndex: number | undefined;
      expiresAt: number | undefined;
      hasMore: boolean;
      needsRefresh: boolean;
      isLoading: boolean;
      error: ChannelFeedFailure | undefined;
      retryAt: number | undefined;
      readPosition: ChannelFeedPosition | undefined;
    };
  };

  constructor(
    private api: ChannelFeedApi,
    private mode: ChannelFeedMode,
    private canReadChat = (chat: ApiChat) => !chat.isForbidden && !chat.isRestricted,
    private canReadMessage?: (message: ApiMessage) => boolean,
    private query?: string,
    private shouldRefresh?: boolean,
  ) {}

  getRetryAt() {
    return this.retryAt;
  }

  getSnapshot() {
    const now = getServerTime();
    if (
      this.cachedSnapshot
      && this.cachedSnapshot.revision === this.snapshotRevision
      && (this.cachedSnapshot.minExpiry === undefined || this.cachedSnapshot.minExpiry > now)
    ) {
      return this.cachedSnapshot.value;
    }
    let expiresAt: number | undefined;
    const groups = new Map<string, Entry[]>();
    for (const [key, entry] of this.entries) {
      const { message } = entry;
      const chat = this.chats.get(message.chatId);
      if (!chat || !this.canReadChat(chat)) continue;
      if (message.ttlPeriod) {
        const expiry = message.date + message.ttlPeriod;
        if (expiry <= now) {
          this.entries.delete(key);
          this.removedMessages.add(key);
          continue;
        }
        expiresAt = Math.min(expiresAt ?? Infinity, expiry);
      }
      if (this.canReadMessage && !this.canReadMessage(message)) continue;
      const postKey = message.groupedId ? `${chat.id}:album:${message.groupedId}` : key;
      if (this.hiddenPosts.has(postKey)) continue;
      const group = groups.get(postKey);
      if (group) group.push(entry);
      else groups.set(postKey, [entry]);
    }

    const posts = Array.from(groups, ([key, group]) => (
      buildPost(key, this.chats.get(group[0].message.chatId)!, group)
    ));
    if (this.mode === 'following') {
      posts.sort((left, right) => compareChannelFeedPositions(positionOf(right.message), positionOf(left.message)));
    }
    const interestBoundary = this.interestBoundary;
    const interestIndex = interestBoundary === undefined ? undefined
      : [...groups.values()].filter(([first]) => first.order < interestBoundary).length;
    const needsRefresh = this.needsAddedRefresh();
    const value = {
      posts,
      interestIndex,
      expiresAt,
      hasMore: !this.done || needsRefresh || Boolean(this.revalidationOffset || this.shouldRefresh),
      needsRefresh,
      isLoading: this.loading,
      error: this.failure?.error,
      retryAt: this.retryAt || undefined,
      readPosition: this.readPosition,
    };
    this.cachedSnapshot = {
      revision: this.snapshotRevision,
      minExpiry: expiresAt,
      value,
    };
    return value;
  }

  async load(canContinue: () => boolean = () => true) {
    const shouldRefreshAdded = this.needsAddedRefresh();
    if ((this.done && !shouldRefreshAdded && !this.revalidationOffset && !this.shouldRefresh) || this.loading
      || Date.now() < this.retryAt || !canContinue()) return;
    this.loading = true;
    this.snapshotRevision++;
    try {
      if (this.mode === 'recommended') {
        const result = await read(() => this.api.forYou(this.query, this.shouldRefresh));
        if ('error' in result) {
          this.recordFailure(result);
          return;
        }
        if (this.shouldRefresh) this.resetLoadedPage();
        this.applyRecommendationPage(result);
      } else {
        const refreshRevision = this.addedRefreshRevision;
        const previousOffset = this.offset;
        const revalidationOffset = this.revalidationOffset;
        const requestOffset = shouldRefreshAdded ? undefined : revalidationOffset ?? previousOffset;
        this.hasRequestedAdded = true;
        const result = await read(() => this.api.added(requestOffset));
        if ('error' in result) {
          this.recordFailure(result);
          return;
        }
        this.addItems(result.items);
        if (shouldRefreshAdded) this.appliedAddedRefreshRevision = refreshRevision;
        const offset = result.nextOffset;
        const nextOffset = offset && (!requestOffset || compareChannelFeedPositions(offset, requestOffset) < 0)
          ? offset : undefined;
        if ((shouldRefreshAdded || revalidationOffset) && previousOffset) {
          // Дочитываем промежуток между обновлённой первой страницей и сохранённым курсором
          this.revalidationOffset = nextOffset
            && (this.done || compareChannelFeedPositions(nextOffset, previousOffset) > 0) ? nextOffset : undefined;
        } else {
          this.done = !nextOffset;
          if (nextOffset) this.offset = nextOffset;
        }
        if (result.readPosition) this.applyReadPosition(result.readPosition);
      }
      this.failure = undefined;
    } finally {
      this.loading = false;
      this.changedMessages.clear();
      this.snapshotRevision++;
    }
  }

  async refresh(canContinue: () => boolean = () => true): Promise<ChannelFeedRefreshResult> {
    if (this.loading || Date.now() < this.retryAt || !canContinue()) return { status: 'skipped' };
    this.loading = true;
    this.snapshotRevision++;
    const refreshRevision = this.addedRefreshRevision;
    const orderBefore = this.nextOrder;
    if (this.mode === 'following') this.hasRequestedAdded = true;
    try {
      const result = this.mode === 'recommended'
        ? await read(() => this.api.forYou(this.query, true))
        : await read(() => this.api.added(undefined));
      if ('error' in result) {
        if (result.error === 'access') this.recordFailure(result);
        else if (result.retryAt) this.retryAt = Math.max(this.retryAt, result.retryAt);
        return canContinue() ? { status: 'failed', ...result } : { status: 'skipped' };
      }
      if (!canContinue()) {
        // Следующий запрос рекомендаций начинает заново после уже сброшенной серверной выдачи
        if ('hasMore' in result) this.shouldRefresh = true;
        return { status: 'skipped' };
      }

      const liveEntries = this.mode === 'following'
        ? [...this.entries.values()].filter(({ order }) => order >= orderBefore) : [];
      this.resetLoadedPage();
      if ('hasMore' in result) {
        this.applyRecommendationPage(result);
      } else {
        this.appliedAddedRefreshRevision = refreshRevision;
        this.offset = result.nextOffset;
        this.done = !this.offset;
        this.addItems(result.items);
        for (const entry of liveEntries) this.addEntry(entry);
        if (result.readPosition) this.applyReadPosition(result.readPosition);
      }
      this.failure = undefined;
      return { status: 'updated' };
    } finally {
      this.loading = false;
      this.changedMessages.clear();
      this.snapshotRevision++;
    }
  }

  hidePost(key: string) {
    if (this.hiddenPosts.has(key)) return false;
    this.hiddenPosts.add(key);
    this.snapshotRevision++;
    return true;
  }

  getReadTarget(seen: ReadonlySet<string>) {
    if (this.mode !== 'following' || this.isReading || this.loading
      || this.needsAddedRefresh() || this.revalidationOffset) return undefined;
    const mark = this.readPosition;
    if (!this.done && (!mark || !this.offset || compareChannelFeedPositions(mark, this.offset) < 0)) return undefined;

    let firstUnseen: ChannelFeedPosition | undefined;
    const visible = this.getSnapshot().posts;
    for (const post of visible) {
      if (seen.has(post.key)) continue;
      for (const message of post.albumMessages || [post.message]) {
        const position = positionOf(message);
        if (mark && compareChannelFeedPositions(position, mark) <= 0) continue;
        if (!firstUnseen || compareChannelFeedPositions(position, firstUnseen) < 0) firstUnseen = position;
      }
    }
    let target: ChannelFeedPosition | undefined;
    for (const post of visible) {
      if (!seen.has(post.key)) continue;
      for (const message of post.albumMessages || [post.message]) {
        const position = positionOf(message);
        if ((mark && compareChannelFeedPositions(position, mark) <= 0)
          || (firstUnseen && compareChannelFeedPositions(position, firstUnseen) >= 0)) continue;
        if (!target || compareChannelFeedPositions(position, target) > 0) target = position;
      }
    }
    return target;
  }

  getReadRetryAt() {
    return this.readRetryAt;
  }

  async readThrough(position: ChannelFeedPosition) {
    if (this.mode !== 'following' || this.isReading || Date.now() < this.readRetryAt
      || (this.readPosition && compareChannelFeedPositions(position, this.readPosition) <= 0)) return;
    this.isReading = true;
    try {
      const result = await read(() => this.api.readAdded(position));
      if ('error' in result) {
        this.readRetryDelay = this.readRetryDelay
          ? Math.min(this.readRetryDelay * 2, MAX_READ_RETRY_DELAY) : FIRST_READ_RETRY_DELAY;
        this.readRetryAt = Math.max(result.retryAt || 0, Date.now() + this.readRetryDelay);
        if (result.error === 'rateLimit') this.retryAt = Math.max(this.retryAt, this.readRetryAt);
        if (result.error === 'access') {
          this.readRetryAt = Infinity;
          this.recordFailure(result);
        }
        return;
      }
      this.readRetryAt = 0;
      this.readRetryDelay = 0;
      this.applyReadPosition(result.readPosition);
    } finally {
      this.isReading = false;
    }
  }

  applyUpdate(update: ApiUpdate, chat?: ApiChat): boolean {
    const changed = this.applyUpdateInternal(update, chat);
    if (changed) this.snapshotRevision++;
    return changed;
  }

  private applyUpdateInternal(update: ApiUpdate, chat?: ApiChat): boolean {
    switch (update['@type']) {
      case 'updateChannelFeedReadPosition':
        return this.mode === 'following' && this.applyReadPosition(update.position);
      case 'newMessage': {
        const source = chat || this.chats.get(update.chatId);
        if (this.mode !== 'following' || this.failure?.error === 'access'
          || !source || source.type !== 'chatTypeChannel'
          || (source.isInNews !== true && (source.isInNews === false || !this.chats.has(update.chatId)))
          || !this.canReadChat(source)
          || update.message.sendingState || update.message.id <= 0 || update.message.content.action) return false;
        return this.addEntry({ chat: source, message: update.message });
      }
      case 'updateMessage':
        return this.updateMessage(update.chatId, update.id, update.message);
      case 'deleteMessages': {
        if (!update.chatId) return false;
        const { chatId } = update;
        return update.ids.map((id) => this.updateMessage(chatId, id)).some(Boolean);
      }
      case 'updateChatLeave': {
        const source = chat || this.chats.get(update.id);
        if (this.mode === 'following' && source?.isInNews) return false;
        if (this.mode === 'recommended' && source && this.canReadChat(source)
          && source.usernames?.some(({ isActive }) => isActive)) return false;
        return this.removeChat(update.id);
      }
      case 'updateChatJoin':
        this.inaccessible.delete(update.id);
        return false;
      case 'updateChat': {
        const membershipChanged = this.applyMembership(update.id, update.chat);
        const chatChanged = this.updateChat(update.id, update.chat);
        return membershipChanged || chatChanged;
      }
      case 'updateEntities':
        return Object.entries(update.chats || {}).map(([id, next]) => this.updateChat(id, next)).some(Boolean);
      default:
        return false;
    }
  }

  private resetLoadedPage() {
    this.entries.clear();
    this.interestBoundary = undefined;
    this.nextOrder = 0;
    this.revalidationOffset = undefined;
  }

  private applyRecommendationPage(result: Exclude<ChannelFeedForYou, Failure>) {
    this.shouldRefresh = undefined;
    const orderBefore = this.nextOrder;
    this.addItems(result.items, result.recommendationId);
    this.done = !result.hasMore || (Boolean(this.query) && orderBefore === this.nextOrder);
  }

  private addItems(items: ChannelFeedItem[], recommendationId?: string) {
    for (const item of items) {
      if (item.type === 'interests') {
        if (!this.query) this.interestBoundary ??= this.nextOrder;
        continue;
      }
      const recommendation = recommendationId && item.rank !== undefined
        ? { id: recommendationId, rank: item.rank } : undefined;
      for (const entry of item.entries) this.addEntry(entry, recommendation);
    }
  }

  private addEntry(entry: ChannelFeedEntry, recommendation?: Recommendation) {
    const { message, chat } = entry;
    const key = messageKey(chat.id, message.id);
    const change = this.changedMessages.get(key);
    if (this.entries.has(key) || this.removedMessages.has(key)
      || this.inaccessible.has(chat.id) || !this.canReadChat(chat)) return false;
    const merged = { ...message, ...change };
    const hasExpired = merged.ttlPeriod && merged.date + merged.ttlPeriod <= getServerTime();
    if (merged.deletedAt || merged.isDeleting || hasExpired) {
      this.removedMessages.add(key);
      return false;
    }
    const isInNews = this.mode === 'following' ? this.addedMembership.get(chat.id) : undefined;
    if (!this.chats.has(chat.id)) this.chats.set(chat.id, isInNews === undefined ? chat : { ...chat, isInNews });
    this.entries.set(key, {
      ...entry, message: merged, order: this.nextOrder++, recommendation,
    });
    return true;
  }

  private updateMessage(chatId: string, id: number, change?: Partial<ApiMessage>) {
    const key = messageKey(chatId, id);
    const entry = this.entries.get(key);
    if (!entry && !this.loading && !this.chats.has(chatId)) return false;
    if (!change || change.deletedAt || change.isDeleting) {
      this.removedMessages.add(key);
      return this.entries.delete(key);
    }
    const previous = this.changedMessages.get(key);
    if (this.loading) this.changedMessages.set(key, { ...previous, ...change });
    if (!entry || this.removedMessages.has(key)) return false;
    entry.message = { ...entry.message, ...change };
    return true;
  }

  private updateChat(id: string, update: Partial<ApiChat>) {
    const added = this.mode === 'following' ? this.addedMembership.get(id) ?? update.isInNews : undefined;
    if (added === false && this.chats.has(id)) return this.removeChat(id);
    if (added === true) this.inaccessible.delete(id);
    const previous = this.chats.get(id);
    if (!previous) {
      if (this.loading && (update.isForbidden || update.isRestricted)) this.inaccessible.add(id);
      return false;
    }
    if (update.isMin) return false;
    const next = { ...previous, ...update, isInNews: added ?? update.isInNews ?? previous.isInNews };
    if (!this.canReadChat(next)) return this.removeChat(id);
    this.chats.set(id, next);
    return true;
  }

  private applyMembership(id: string, { isInNews }: Partial<ApiChat>) {
    if (this.mode !== 'following' || isInNews === undefined) return false;
    const previous = this.addedMembership.get(id) ?? this.chats.get(id)?.isInNews;
    this.addedMembership.set(id, isInNews);
    if (!isInNews) return this.removeChat(id);
    this.inaccessible.delete(id);
    if (previous === true || !this.hasRequestedAdded) return false;
    this.addedRefreshRevision++;
    return true;
  }

  private needsAddedRefresh() {
    return this.mode === 'following' && this.failure?.error !== 'access'
      && this.appliedAddedRefreshRevision < this.addedRefreshRevision;
  }

  private removeChat(id: string) {
    const removed = this.chats.delete(id);
    if (!removed && !this.loading) return false;
    this.inaccessible.add(id);
    for (const [key, { message }] of this.entries) {
      if (message.chatId === id) this.entries.delete(key);
    }
    return removed;
  }

  private applyReadPosition(position: ChannelFeedPosition) {
    if (this.readPosition && compareChannelFeedPositions(position, this.readPosition) <= 0) return false;
    this.readPosition = position;
    this.snapshotRevision++;
    return true;
  }

  private recordFailure(failure: Failure) {
    this.failure = failure;
    this.snapshotRevision++;
    if (failure.error === 'access') {
      this.resetLoadedPage();
      this.offset = undefined;
      this.done = true;
      this.shouldRefresh = undefined;
    }
    if (failure.retryAt) this.retryAt = Math.max(this.retryAt, failure.retryAt);
  }
}
