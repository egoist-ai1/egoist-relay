// Каталог инструментов MCP. Новые инструменты (social_status … social_export) работают поверх ядра оркестрации;
// старые (social_submit, social_cancel, social_capabilities, social_index_jobs, social_search_index) остаются
// совместимыми обёртками и помечены DEPRECATED. Схемы строгие: required, границы, additionalProperties:false.
// Каталог в tools/list держится в 12 КБ: у старых инструментов в списке компактная схема, строгая проверка — на сервере.

const object = (properties = {}, required = [], extra = {}) => ({ type: 'object', properties, ...(required.length ? { required } : {}), additionalProperties: false, ...extra });
const str = (maxLength, extra = {}) => ({ type: 'string', minLength: 1, maxLength, ...extra });
const integer = (minimum, maximum, extra = {}) => ({ type: 'integer', minimum, maximum, ...extra });
const idOf = prefix => ({ type: 'string', pattern: `^${prefix}_[a-z0-9]{8,32}$` });
const PROVIDER = { enum: ['telegram', 'x', 'instagram'] };
const LEGACY_JOB = str(36, { pattern: '^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$' });
export const UUID_JOB = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/;
const STAGES = ['source_info', 'posts', 'comments', 'reactions', 'members', 'media_meta', 'media_files'];
const ISO = { type: 'string' };

const SCOPE = object({
  jobIds: { type: 'array', maxItems: 100, uniqueItems: true, items: idOf('job') },
  sourceIds: { type: 'array', maxItems: 500, uniqueItems: true, items: idOf('src') },
  providers: { type: 'array', maxItems: 3, uniqueItems: true, items: PROVIDER },
  accountRef: str(128),
  legacyArchive: { type: 'boolean' },
});
const FILTER = object({
  after: ISO, before: ISO, types: { type: 'array', maxItems: 4, items: { enum: ['post', 'comment', 'profile', 'channel'] } },
  authorId: str(128), hasMedia: { type: 'boolean' }, minViews: { type: 'integer', minimum: 0 }, lang: { type: 'string', pattern: '^[a-z]{2,3}$' },
});

// Ответ любого нового инструмента: { ok, data, page?, notes? } либо при isError { ok:false, error }. Форма error — ERROR_SHAPE.
export const ERROR_SHAPE = { type: 'object', required: ['code', 'message', 'recovery', 'retryable'], properties: { code: { type: 'string' }, message: { type: 'string' }, recovery: { type: 'string' }, retryable: { type: 'boolean' }, retryAfterMs: { type: 'integer' }, completionUncertain: { type: 'boolean' } } };
const envelope = (data, paged = false) => ({ type: 'object', required: ['ok'], properties: { ok: { type: 'boolean' }, data, ...(paged ? { page: { type: 'object', required: ['returned', 'hasMore'] } } : {}) } });
const dataOf = (required, properties = {}) => ({ type: 'object', required, ...(Object.keys(properties).length ? { properties } : {}) });
const BOUNDED = { annotations: { readOnlyHint: true, openWorldHint: false } };
const LOCAL_WRITE = { annotations: { destructiveHint: false, idempotentHint: true, openWorldHint: false } };

// Точечное чтение Telegram: бессостоятельный вызов демона (метод lookup), без заданий и хранилища. Ответ { ok, data:{kind,items}, page }.
const lookupTool = (name, kind, description, properties, required) => ({
  name, method: 'lookup', description, inputSchema: object(properties, required),
  outputSchema: envelope(dataOf(['kind', 'items']), true), annotations: { readOnlyHint: true, openWorldHint: true },
  route: args => ({ method: 'lookup', params: { kind, ...args }, timeoutMs: 100000 }),
});

const legacy = (name, description, inputSchema, method, annotations, listSchema, extra = {}) => ({ name, description, inputSchema, outputSchema: { type: 'object' }, annotations, method, legacy: true, listSchema, ...extra });

// ---------- старая схема social_submit (строгая проверка на сервере; в список уходит компактная) ----------
const limits = {
  limit: { type: 'integer', minimum: 1, maximum: 1000, default: 100 },
  pageSize: { type: 'integer', minimum: 1, maximum: 100, default: 50 },
  deadlineMs: { type: 'integer', minimum: 1000, maximum: 300000, default: 120000 },
  cursor: str(2048),
};
const input = (fields, required) => object({ ...limits, ...fields }, required);
const branch = (operation, fields, required, provider = ['chat_info'].includes(operation) ? { type: 'string', const: 'telegram' } : operation === 'article' ? { type: 'string', const: 'x' } : ['profile', 'read_thread'].includes(operation) ? { type: 'string', enum: ['x', 'instagram'] } : { type: 'string', enum: ['telegram', 'x', 'instagram'] }) => object({
  provider, operation: { type: 'string', const: operation }, input: input(fields, required), idempotencyKey: str(256),
}, ['provider', 'operation', 'input']);
const postBranches = (operation, fields, required) => {
  const branches = [branch(operation, fields, required, operation === 'article' ? { type: 'string', const: 'x' } : { type: 'string', enum: ['x', 'instagram'] })];
  if (operation !== 'article') {
    const telegramFields = { ...fields }; delete telegramFields.includeReplies;
    branches.push(branch(operation, telegramFields, required, { type: 'string', const: 'telegram' }));
  }
  return branches;
};
const exportFormats = { type: 'array', minItems: 1, maxItems: 3, items: { type: 'string', enum: ['jsonl', 'markdown', 'html'] } };
const submitSchema = {
  oneOf: [
    ...['search', 'discover'].map(operation => branch(operation, { query: str(512), channel: str(256), scope: { type: 'string', enum: ['public_groups', 'dialogs', 'profiles', 'tags', 'posts'] } }, ['query'])),
    ...['channel_history', 'chat_export', 'chat_info', 'profile'].map(operation => branch(operation, { channel: str(256), topicId: { type: 'integer', minimum: 1, maximum: 2147483647 }, after: { type: 'integer', minimum: 0, maximum: 4102444800 }, before: { type: 'integer', minimum: 0, maximum: 4102444800 }, includeMedia: { type: 'boolean' }, exportFormats }, ['channel'])),
    branch('read_thread', { url: str(2048), includeMedia: { type: 'boolean' }, exportFormats }, ['url']),
    ...['read', 'download', 'article'].flatMap(operation => [
      ...postBranches(operation, { url: str(2048), includeMedia: { type: 'boolean' }, includeReplies: { type: 'boolean' }, exportFormats }, ['url']),
      ...postBranches(operation, { urls: { type: 'array', minItems: 1, maxItems: 1000, items: str(2048) }, includeMedia: { type: 'boolean' }, includeReplies: { type: 'boolean' } }, ['urls']),
    ]),
  ],
  type: 'object',
};
const selectedJobs = { type: 'array', minItems: 1, maxItems: 100, uniqueItems: true, items: LEGACY_JOB };
const JOB_ID_ANY = { type: 'string', maxLength: 36, pattern: '^(job_[a-z0-9]{8,32}|[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12})$' };

const STICKER_KIND = { enum: ['sticker', 'emoji'] };
const SHORT_NAME = { type: 'string', pattern: '^(?!.*__)[A-Za-z][A-Za-z0-9_]{0,63}$' };
const PROFILE_GET = 'profile_status_get';
const PROFILE_SET = 'profile_status_set';
export const isStickerProfileAction = action => action === PROFILE_GET || action === PROFILE_SET;
export const isStickerWriteAction = action => action !== 'get' && action !== PROFILE_GET;
export function stickerReconcile(action) {
  if (isStickerProfileAction(action)) return 'Use telegram_sticker_pack with action=profile_status_get and the same shortName and emoji before any retry.';
  if (action === 'replace') return 'Open the exact Telegram pack and verify the clip for the selected emoji before any retry.';
  return 'Use telegram_sticker_pack with action=get and the same shortName before any retry.';
}
export const STICKER_INPUT = object({
  action: { enum: ['get', 'create', 'add', 'replace', 'rename', 'delete', PROFILE_GET, PROFILE_SET] }, shortName: SHORT_NAME, kind: STICKER_KIND, emoji: str(48),
  title: str(64), directory: str(512), items: { type: 'array', minItems: 1, maxItems: 12, items: object({ file: str(128), emoji: str(48) }, ['file', 'emoji']) }, confirm: { type: 'boolean' },
}, ['action', 'shortName']);

export const RESEARCH_TOOLS = Object.freeze([
  {
    name: 'social_status', method: 'status',
    description: 'Check daemon, Relay, account, queue, pacing and disk state.',
    inputSchema: object({ include: { type: 'array', maxItems: 5, uniqueItems: true, items: { enum: ['accounts', 'capabilities', 'queues', 'governor', 'disk'] } } }),
    outputSchema: envelope(dataOf(['daemon', 'providers'])),
    ...BOUNDED,
    route: args => ({ method: 'status', params: { include: args.include ?? ['accounts', 'queues'] } }),
  },
  {
    name: 'social_plan', method: 'plan',
    description: 'Estimate work and risk from sources, sourceListId or a workspace .txt/.csv/.jsonl. Show confirmationReasons before social_run.',
    inputSchema: object({
      sources: { type: 'array', minItems: 1, maxItems: 200, items: object({ provider: PROVIDER, ref: str(512), kind: { enum: ['channel', 'group', 'profile', 'hashtag', 'post', 'thread'] }, label: str(128) }, ['provider', 'ref']) },
      sourceFile: str(512), sourceListId: idOf('lst'),
      goal: object({
        collect: { type: 'array', minItems: 1, maxItems: 8, uniqueItems: true, items: { enum: STAGES } },
        after: ISO, before: ISO, perSourceLimit: integer(1, 10000000, { default: 10000 }), mode: { enum: ['new', 'refresh', 'resume_all'], default: 'new' },
        media: object({ policy: { enum: ['none', 'thumbnails', 'up_to_size', 'all'] } }),

        topicId: integer(1, 2147483647),
      }, ['collect']),
      accountRef: str(128), probe: { type: 'boolean', default: true },
    }, ['goal']),
    outputSchema: envelope(dataOf(['planId', 'sources', 'estimate', 'risk', 'confirmationRequired'])),
    annotations: { destructiveHint: false },
  },
  {
    name: 'social_run', method: 'run',
    description: 'Start a plan. Same key and plan reuse jobId. Set acknowledgeRisk if required. Follow with social_job.',
    inputSchema: object({ planId: idOf('pln'), idempotencyKey: str(128, { minLength: 8 }), acknowledgeRisk: { type: 'boolean' }, priority: { enum: ['low', 'normal', 'high'] }, name: str(128) }, ['planId', 'idempotencyKey']),
    outputSchema: envelope(dataOf(['jobId', 'state'])),
    annotations: { destructiveHint: false, idempotentHint: true, openWorldHint: true },
  },
  {
    name: 'social_job', method: 'job',
    description: 'Job state, counts, waits and errors. Use wait.maxSeconds. Jobs resume after waits. UUIDs select legacy jobs.',
    inputSchema: object({
      jobId: JOB_ID_ANY, view: { enum: ['summary', 'sources', 'events', 'errors'], default: 'summary' },
      wait: object({ maxSeconds: integer(0, 50), sinceSeq: integer(0, 9007199254740991) }), limit: integer(1, 200, { default: 50 }), cursor: str(2048), legacyArchive: { type: 'boolean' },
    }, ['jobId']),
    outputSchema: envelope(dataOf(['jobId', 'state', 'seq']), true),
    ...BOUNDED,
    route: args => (UUID_JOB.test(args.jobId) ? { method: 'get', params: { jobId: args.jobId }, legacyShape: true } : { method: 'job', params: args, timeoutMs: ((args.wait?.maxSeconds ?? 0) * 1000) + 15000 }),
  },
  {
    name: 'social_job_control', method: 'job_control',
    description: 'Pause, resume, cancel (keep data) or retry failed and partial sources.',
    inputSchema: object({ jobId: idOf('job'), action: { enum: ['pause', 'resume', 'cancel', 'retry_failed'] }, sourceIds: { type: 'array', maxItems: 500, items: idOf('src') }, legacyArchive: { type: 'boolean' } }, ['jobId', 'action']),
    outputSchema: envelope(dataOf(['jobId', 'state', 'affectedSources'])),
    ...LOCAL_WRITE,
  },
  {
    name: 'social_records', method: 'records',
    description: 'Filter and page stored records or search words and quoted phrases. Check emptyReason, corpus.incomplete and gaps.',
    inputSchema: object({
      scope: SCOPE, filter: FILTER, query: str(1024), order: { enum: ['time_desc', 'time_asc', 'relevance'], default: 'time_desc' },
      fields: { type: 'array', uniqueItems: true, items: { enum: ['source', 'ts', 'author', 'text', 'metrics', 'media', 'links', 'locator', 'raw'] } },
      textMaxChars: integer(0, 8000, { default: 600 }), limit: integer(1, 200, { default: 25 }), maxBytes: integer(1024, 65536, { default: 32768 }), cursor: str(2048),
    }),
    outputSchema: envelope(dataOf(['items', 'corpus']), true),
    ...BOUNDED,
  },
  {
    name: 'social_stats', method: 'stats',
    description: 'Group stored records and aggregate metrics or frequent terms.',
    inputSchema: object({
      scope: SCOPE, filter: FILTER, query: str(1024), groupBy: { enum: ['hour', 'day', 'week', 'month', 'source', 'author', 'type', 'lang'] },
      metrics: { type: 'array', uniqueItems: true, items: { enum: ['count', 'sum_views', 'sum_reactions', 'sum_forwards', 'unique_authors'] } },
      topTerms: integer(0, 100), limit: integer(1, 1000, { default: 100 }), cursor: str(2048),
    }, ['groupBy']),
    listSchema: { type: 'object', properties: { scope: { type: 'object', description: 'as in social_records' }, filter: { type: 'object', description: 'as in social_records' }, query: { type: 'string', description: 'as in social_records' }, groupBy: { enum: ['hour', 'day', 'week', 'month', 'source', 'author', 'type', 'lang'] }, metrics: { type: 'array', items: { enum: ['count', 'sum_views', 'sum_reactions', 'sum_forwards', 'unique_authors'] } }, topTerms: { type: 'integer' }, limit: { type: 'integer' }, cursor: { type: 'string' } }, required: ['groupBy'], additionalProperties: false },
    outputSchema: envelope(dataOf(['buckets', 'corpus']), true),
    ...BOUNDED,
  },
  {
    name: 'social_export', method: 'export',
    description: 'Export records with path, rows and SHA-256. For nextCursor reuse filters with a new idempotencyKey.',
    inputSchema: object({
      scope: SCOPE, filter: FILTER, query: str(1024), format: { enum: ['csv', 'jsonl', 'markdown', 'html'] },
      columns: { type: 'array', maxItems: 30, items: { enum: ['id', 'provider', 'source', 'ts', 'author', 'text', 'metrics', 'media', 'links', 'locator'] } },
      media: { enum: ['none', 'links', 'copy'], default: 'links' }, name: { type: 'string', pattern: '^[A-Za-z0-9_-]{1,64}$' },
      maxRows: integer(1, 10000000, { default: 1000000 }), cursor: str(512), idempotencyKey: str(128, { minLength: 8 }),
    }, ['format', 'idempotencyKey']),
    listSchema: { type: 'object', properties: { scope: { type: 'object', description: 'as in social_records' }, filter: { type: 'object', description: 'as in social_records' }, query: { type: 'string' }, format: { enum: ['csv', 'jsonl', 'markdown', 'html'] }, columns: { type: 'array', items: { type: 'string' } }, media: { enum: ['none', 'links'] }, name: { type: 'string' }, maxRows: { type: 'integer' }, cursor: { type: 'string' }, idempotencyKey: { type: 'string' } }, required: ['format', 'idempotencyKey'], additionalProperties: false },
    outputSchema: envelope(dataOf(['exportId', 'files', 'rows', 'incomplete'])),
    annotations: { destructiveHint: false, idempotentHint: true, openWorldHint: false },
    timeoutMs: 310000,
  },
  lookupTool('telegram_invite_preview', 'invite_preview',
    'Read Telegram invite metadata without joining. Uses resolve budget.',
    { invite: str(256) }, ['invite']),
  lookupTool('telegram_similar_channels', 'similar_channels',
    'Read similar-channel suggestions from Telegram for one channel.',
    { channel: str(256), limit: integer(1, 100, { default: 20 }) }, ['channel']),
  lookupTool('telegram_topics', 'topics',
    'Read Telegram forum topics. Pass topicId to social_plan.',
    { channel: str(256), query: str(128), limit: integer(1, 100, { default: 50 }), cursor: str(2048) }, ['channel']),
  lookupTool('telegram_comments', 'comments',
    'Read comments on one Telegram post. Page with cursor.',
    { url: str(512), limit: integer(1, 100, { default: 50 }), cursor: str(2048) }, ['url']),
  lookupTool('telegram_transcribe', 'transcribe_audio',
    'Transcribe voice or video note in one Telegram post via Telegram Premium speech-to-text.',
    { url: str(512) }, ['url']),
  {
    name: 'social_search', method: 'search', timeoutMs: 100000,
    description: 'Live platform search across Telegram, X or Instagram (posts, channels, dialogs, profiles or tags). Set save=true to store results.',
    inputSchema: object({
      provider: PROVIDER,
      query: str(512),
      scope: { enum: ['posts', 'public_groups', 'dialogs', 'profiles', 'tags'], default: 'posts' },
      channel: str(256),
      limit: integer(1, 100, { default: 30 }),
      cursor: str(2048),
      save: { type: 'boolean', default: false },
    }, ['provider', 'query']),
    outputSchema: envelope(dataOf(['provider', 'query', 'scope', 'items']), true),
    annotations: { readOnlyHint: true, openWorldHint: true },
  },
  {
    name: 'social_read', method: 'read', timeoutMs: 100000,
    description: 'Live read of one Telegram, X or Instagram post, X article or thread by URL. Set save=true to store in local archive.',
    inputSchema: object({
      url: str(2048),
      mode: { enum: ['post', 'thread', 'article'], default: 'post' },
      includeReplies: { type: 'boolean', default: false },
      limit: integer(1, 100, { default: 20 }),
      cursor: str(2048),
      save: { type: 'boolean', default: false },
    }, ['url']),
    outputSchema: envelope(dataOf(['provider', 'url', 'mode', 'items']), true),
    annotations: { readOnlyHint: true, openWorldHint: true },
  },
  {
    name: 'social_download', method: 'download', timeoutMs: 150000,
    description: 'Download media from Telegram, X or Instagram post URLs with resume support and wait for verified local files.',
    inputSchema: object({
      url: str(2048),
      urls: { type: 'array', minItems: 1, maxItems: 50, items: str(2048) },
      idempotencyKey: str(128, { minLength: 8 }),
      waitSeconds: integer(0, 120, { default: 60 }),
    }, ['idempotencyKey']),
    outputSchema: envelope(dataOf(['jobId', 'provider', 'state', 'files', 'count'])),
    annotations: { destructiveHint: false, idempotentHint: true, openWorldHint: true },
  },
  {
    name: 'telegram_sticker_pack', method: 'sticker_pack', timeoutMs: 130000,
    description: 'Manage Telegram packs and emoji status. Writes need policy and confirm=true. Delete by shortName. Replace one clip by exact emoji.',
    inputSchema: STICKER_INPUT,
    outputSchema: envelope(dataOf(['type', 'id', 'title', 'shortName', 'kind', 'count', 'owned', 'link'], {
      type: { const: 'telegram.sticker_pack' }, id: { type: 'string' }, title: { type: 'string' }, shortName: { type: 'string' }, kind: STICKER_KIND,
      count: { type: 'integer', minimum: 0 }, owned: { type: 'boolean' }, link: { type: 'string' },
      deleted: { const: true },
      profileStatus: object({ emoji: str(48), active: { type: 'boolean' } }, ['emoji', 'active']),
    })),
    annotations: { openWorldHint: true, destructiveHint: true },
  },
  legacy('social_submit',
    'DEPRECATED: prefer social_plan and social_run. Queues a bounded job.',
    submitSchema, 'submit', { destructiveHint: false },
    { type: 'object', properties: { provider: PROVIDER, operation: { enum: ['search', 'read', 'channel_history', 'download', 'discover', 'chat_info', 'chat_export', 'profile', 'article', 'read_thread'] }, input: { type: 'object' }, idempotencyKey: { type: 'string' } }, required: ['provider', 'operation', 'input'] }),
  legacy('social_cancel', 'DEPRECATED: cancel a legacy UUID job and keep collected data.', object({ jobId: LEGACY_JOB, legacyArchive: { type: 'boolean' } }, ['jobId']), 'cancel', { destructiveHint: false, idempotentHint: true }, { type: 'object', properties: { jobId: { type: 'string' }, legacyArchive: { type: 'boolean' } }, required: ['jobId'] }),
  legacy('social_capabilities', 'DEPRECATED: prefer social_status with include=capabilities.', object(), 'capabilities', { readOnlyHint: true }, { type: 'object' }),
  legacy('social_index_jobs', 'DEPRECATED: index completed legacy UUID jobs locally.',
    object({ jobIds: selectedJobs, replaceChanged: { type: 'boolean', default: false }, deadlineMs: limits.deadlineMs }, ['jobIds']), 'index_jobs', { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    { type: 'object', properties: { jobIds: { type: 'array', items: { type: 'string' } }, replaceChanged: { type: 'boolean' }, deadlineMs: { type: 'integer' } }, required: ['jobIds'] }),
  legacy('social_search_index', 'DEPRECATED: search words and phrases in indexed legacy jobs.',
    object({ jobIds: selectedJobs, query: str(1024), limit: { type: 'integer', minimum: 1, maximum: 100, default: 20 }, cursor: str(1024), deadlineMs: limits.deadlineMs }, ['jobIds', 'query']), 'search_index', { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    { type: 'object', properties: { jobIds: { type: 'array', items: { type: 'string' } }, query: { type: 'string' }, limit: { type: 'integer' }, cursor: { type: 'string' } }, required: ['jobIds', 'query'] }),
]);

/** Публичное представление для tools/list: без внутренних полей, у старых инструментов — компактная схема. */
// Числовые ограничения и форматы прежних входов проверяются при вызове. В каталоге остаются типы, поля и перечисления.
const OMIT_FROM_LIST = new Set(['pattern', 'minLength', 'maxLength', 'minimum', 'maximum', 'minItems', 'maxItems']);
const slim = (value, depth = 0, compact = false) => {
  if (Array.isArray(value)) return value.map(item => slim(item, depth + 1, compact));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value)
      .filter(([key, item]) => !(compact && OMIT_FROM_LIST.has(key)) && key !== 'default' && key !== 'uniqueItems' && !(key === 'minLength' && item === 1) && !(key === 'additionalProperties' && item === false && depth > 0) && !(key === 'required' && Array.isArray(item) && !item.length))
      .map(([key, item]) => [key, slim(item, key === 'properties' ? depth + 1 : depth, compact)]));
  }
  return value;
};
export function listedTool({ method, route, legacy: isLegacy, listSchema, timeoutMs, ...tool }) {
  void route; void isLegacy; void timeoutMs;
  if (method === 'sticker_pack') {
    const outputSchema = slim(tool.outputSchema);
    const data = outputSchema.properties.data;
    data.properties = { profileStatus: data.properties.profileStatus, deleted: data.properties.deleted };
    return { ...tool, inputSchema: slim(tool.inputSchema), outputSchema };
  }
  const outputSchema = tool.outputSchema.properties ? { type: 'object', properties: { ok: { type: 'boolean' }, data: { type: 'object' } }, required: ['ok'] } : tool.outputSchema;
  return { ...tool, inputSchema: slim(listSchema ?? tool.inputSchema, 0, true), outputSchema };
}
