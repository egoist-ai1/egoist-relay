const en = {
  title: 'My bots',
  create: 'Create a bot in @BotFather',
  createHint: 'Use /newbot in the chat to choose a name and get a token.',
  token: 'Bot API token', tokenHint: 'Used until you close this window.', connect: 'Connect',
  copyToken: 'Copy Bot API token', copied: 'Token copied', copyFailed: 'Could not copy the token.',
  disconnect: 'Disconnect', setting: 'Setting', name: 'Bot name', description: 'Description',
  shortDescription: 'About', commands: 'Commands',
  commandsHint: 'One per line, for example /start - Start the bot.',
  join: 'Allow adding to groups', privacy: 'Privacy mode in groups', inline: 'Inline mode',
  enabled: 'Enabled', disabled: 'Disabled', save: 'Save', revert: 'Discard edits',
  saved: 'Saved', loading: 'Loading…', saving: 'Saving…', retry: 'Reload',
  invalidCommands: 'Use a different command on each line, followed by a hyphen and a description.',
  invalidToken: 'Check the token from @BotFather.',
  unauthorized: 'Telegram declined the token. Check it in @BotFather.',
  forbidden: 'Telegram denied access to this action.', wait: 'Telegram is limiting requests. Try again later.',
  failure: 'Could not reach Telegram.', rejected: 'Telegram declined the change.',
  unverified: 'Telegram accepted the change. Reload to verify its value.',
  invalid: 'Check the value.', unsupported: 'This setting is unavailable for this bot.',
  mismatch: 'Telegram returned a different value. Review the current setting.',
};

const ru: typeof en = {
  title: 'Мои боты',
  create: 'Создать бота в @BotFather', createHint: 'Команда /newbot в чате предложит выбрать имя и получить токен.',
  token: 'Токен Bot API', tokenHint: 'Используется до закрытия этого окна.', connect: 'Подключить',
  copyToken: 'Копировать токен Bot API', copied: 'Токен скопирован', copyFailed: 'Не удалось скопировать токен.',
  disconnect: 'Отключить', setting: 'Параметр', name: 'Имя бота', description: 'Описание',
  shortDescription: 'Краткое описание', commands: 'Команды',
  commandsHint: 'По одной в строке, например /start - Начать.',
  join: 'Разрешить добавление в группы', privacy: 'Режим приватности в группах', inline: 'Встроенный режим',
  enabled: 'Включено', disabled: 'Выключено', save: 'Сохранить', revert: 'Отменить правку',
  saved: 'Сохранено', loading: 'Загрузка…', saving: 'Сохранение…', retry: 'Обновить',
  invalidCommands: 'В каждой строке укажите уникальную команду, дефис и описание.',
  invalidToken: 'Проверьте токен из @BotFather.',
  unauthorized: 'Telegram отклонил токен. Проверьте его в @BotFather.',
  forbidden: 'Telegram запретил это действие.', wait: 'Telegram ограничил частоту запросов. Попробуйте позже.',
  failure: 'Не удалось получить ответ Telegram.', rejected: 'Telegram отклонил изменение.',
  unverified: 'Telegram принял изменение. Обновите данные, чтобы проверить результат.',
  invalid: 'Проверьте значение параметра.', unsupported: 'Этот параметр недоступен для бота.',
  mismatch: 'Telegram вернул другое значение. Проверьте текущую настройку.',
};

export function getBotManagementStrings(code: string) {
  return /^ru(?:-|$)/i.test(code) ? ru : en;
}
