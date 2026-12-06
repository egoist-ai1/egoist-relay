export const BOT_FIELDS = ['name', 'description', 'shortDescription', 'commands', 'join', 'privacy', 'inline'] as const;
export type BotField = typeof BOT_FIELDS[number];
export type BotIdentity = {
  is_bot: true;
  id: number;
  first_name: string;
  username?: string;
  can_join_groups?: boolean;
  can_read_all_group_messages?: boolean;
  supports_inline_queries?: boolean;
};
type Command = { command: string; description: string };
type BotOperation = { method: string } & Record<string, string | boolean | Command[]>;

const textFields = {
  name: { get: 'getMyName', set: 'setMyName', key: 'name', max: 64 },
  description: { get: 'getMyDescription', set: 'setMyDescription', key: 'description', max: 512 },
  shortDescription: { get: 'getMyShortDescription', set: 'setMyShortDescription', key: 'short_description', max: 120 },
};
const flagFields = {
  join: 'can_join_groups', privacy: 'can_read_all_group_messages', inline: 'supports_inline_queries',
} as const;

export function isBotFlag(field: BotField): field is keyof typeof flagFields {
  return field === 'join' || field === 'privacy' || field === 'inline';
}

export function botTextLimit(field: BotField) {
  return field === 'commands' || isBotFlag(field) ? undefined : textFields[field].max;
}

async function request<T>(token: string, op: BotOperation) {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>('telegram_bot_api', { token, op });
}

export function fetchBotIdentity(token: string) {
  return request<BotIdentity>(token, { method: 'getMe' });
}

function parseCommands(input: string): Command[] {
  const seen = new Set<string>();
  return input.split(/\r?\n/).map((line) => line.trim()).filter(Boolean).map((line) => {
    const match = /^\/?([a-z0-9_]{1,32})\s+[-–—]\s+(.+)$/u.exec(line);
    if (!match || [...match[2]].length > 256 || seen.has(match[1]) || seen.size >= 100) {
      throw new Error('invalidCommands');
    }
    seen.add(match[1]);
    return { command: match[1], description: match[2] };
  });
}

const serializeCommands = (commands: Command[]) => commands.map((item) => (
  `/${item.command} - ${item.description}`
)).join('\n');

export function normalizeBotValue(field: BotField, input: string) {
  if (field === 'commands') return serializeCommands(parseCommands(input));
  if (isBotFlag(field)) {
    if (input !== 'on' && input !== 'off') throw new Error('invalidParameters');
    return input;
  }
  const value = input.trim();
  if ([...value].length > textFields[field].max) throw new Error('invalidParameters');
  return value;
}

export async function readBotSetting(token: string, field: BotField) {
  if (isBotFlag(field)) {
    const bot = await fetchBotIdentity(token);
    const flag = bot[flagFields[field]];
    if (typeof flag !== 'boolean') throw new Error('unsupported');
    return (field === 'privacy' ? !flag : flag) ? 'on' : 'off';
  }
  if (field === 'commands') {
    return serializeCommands(await request<Command[]>(token, { method: 'getMyCommands' }));
  }
  const { get, key } = textFields[field];
  const result = await request<Record<string, string>>(token, { method: get });
  return result[key];
}

export function writeBotSetting(token: string, field: BotField, value: string) {
  if (isBotFlag(field)) {
    const flag = field === 'privacy' ? value === 'off' : value === 'on';
    return request<true>(token, { method: 'setMySettings', [flagFields[field]]: flag });
  }
  if (field === 'commands') return request<true>(token, { method: 'setMyCommands', commands: parseCommands(value) });
  const { set, key } = textFields[field];
  return request<true>(token, { method: set, [key]: value });
}

export function getBotErrorKey(error: unknown) {
  const code = error instanceof Error ? error.message
    : error && typeof error === 'object' && 'code' in error ? error.code : undefined;
  switch (code) {
    case 'invalidToken': case 'invalidCommands': case 'unauthorized': case 'forbidden': case 'unsupported': return code;
    case 'rateLimited': return 'wait';
    case 'invalidParameters': return 'invalid';
    case 'telegramRejected': return 'rejected';
    default: return 'failure';
  }
}
