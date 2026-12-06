import { useEffect, useRef, useState } from '../../../lib/teact/teact';
import { getActions, getGlobal } from '../../../global';

import { BOT_MANAGEMENT_EVENT } from '../../multi/telegramBotPalette';
import { getBotManagementStrings } from './botManagementStrings';
import {
  BOT_FIELDS, type BotField, type BotIdentity, botTextLimit, fetchBotIdentity, getBotErrorKey,
  isBotFlag, normalizeBotValue, readBotSetting, writeBotSetting,
} from './botSettings';

import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import Modal from '../../ui/Modal';

import styles from './BotManagement.module.scss';

type Props = { accountId: string };
type Notice = ReturnType<typeof getBotErrorKey> | 'saved' | 'unverified' | 'mismatch' | 'copied' | 'copyFailed';

export default function BotManagement({ accountId }: Props) {
  const strings = getBotManagementStrings(useLang().code);
  const [isOpen, setIsOpen] = useState(false);
  const [identity, setIdentity] = useState<BotIdentity>();
  const [field, setField] = useState<BotField>('name');
  const [stored, setStored] = useState<string>();
  const [draft, setDraft] = useState('');
  const [busy, setBusy] = useState<'loading' | 'saving'>();
  const [notice, setNotice] = useState<Notice>();
  const tokenInputRef = useRef<HTMLInputElement>();
  const sessionRef = useRef({ token: '', sequence: 0, pending: false });

  const canUseSession = useLastCallback(() => {
    const global = getGlobal();
    const service = document.documentElement.dataset.relayActiveApp;
    return global.currentUserId === accountId && !global.passcode?.isScreenLocked
      && (!service || service === 'telegram');
  });

  function active(sequence: number) {
    return sessionRef.current.sequence === sequence && canUseSession();
  }

  const clearSession = useLastCallback(() => {
    sessionRef.current = { token: '', sequence: sessionRef.current.sequence + 1, pending: false };
    if (tokenInputRef.current) tokenInputRef.current.value = '';
    setIdentity(undefined);
    setNotice(undefined);
    setBusy(undefined);
    setStored(undefined);
    setField('name');
    setDraft('');
  });

  const close = useLastCallback(() => {
    clearSession();
    setIsOpen(false);
  });

  useEffect(() => {
    function open() {
      if (canUseSession()) setIsOpen(true);
    }
    function onServiceChanged() {
      if (!canUseSession()) close();
    }
    window.addEventListener(BOT_MANAGEMENT_EVENT, open);
    window.addEventListener('egoist-relay-service-change', onServiceChanged);
    return () => {
      sessionRef.current.token = '';
      sessionRef.current.sequence += 1;
      window.removeEventListener(BOT_MANAGEMENT_EVENT, open);
      window.removeEventListener('egoist-relay-service-change', onServiceChanged);
    };
  }, [canUseSession, close]);

  async function load(next: BotField, enteredToken?: string) {
    if (!canUseSession() || sessionRef.current.pending) return;
    const token = enteredToken ?? sessionRef.current.token;
    const sequence = ++sessionRef.current.sequence;
    sessionRef.current.pending = true;
    setBusy('loading');
    setNotice(undefined);
    setField(next);
    setStored(undefined);
    setDraft('');
    try {
      if (enteredToken !== undefined) {
        const bot = await fetchBotIdentity(token);
        if (!active(sequence)) return;
        sessionRef.current.token = token;
        if (tokenInputRef.current) tokenInputRef.current.value = '';
        setIdentity(bot);
      }
      const value = await readBotSetting(token, next);
      if (!active(sequence)) return;
      setStored(value);
      setDraft(value);
    } catch (error) {
      if (active(sequence)) setNotice(getBotErrorKey(error));
    } finally {
      if (active(sequence)) {
        sessionRef.current.pending = false;
        setBusy(undefined);
      }
    }
  }

  async function save() {
    if (!canUseSession() || sessionRef.current.pending || stored === undefined || draft === stored) return;
    const { token } = sessionRef.current;
    const sequence = ++sessionRef.current.sequence;
    sessionRef.current.pending = true;
    setBusy('saving');
    setNotice(undefined);
    let accepted = false;
    try {
      const expected = normalizeBotValue(field, draft);
      await writeBotSetting(token, field, expected);
      accepted = true;
      if (!active(sequence)) return;
      const value = await readBotSetting(token, field);
      if (!active(sequence)) return;
      setStored(value);
      setDraft(value);
      setNotice(value === expected ? 'saved' : 'mismatch');
    } catch (error) {
      if (active(sequence)) {
        setNotice(accepted ? 'unverified' : getBotErrorKey(error));
        if (accepted) setStored(undefined);
      }
    } finally {
      if (active(sequence)) {
        sessionRef.current.pending = false;
        setBusy(undefined);
      }
    }
  }

  async function copyToken() {
    const { token, sequence, pending } = sessionRef.current;
    if (!token || pending || !canUseSession()) return;

    let result: Notice;
    try {
      await navigator.clipboard.writeText(token);
      result = 'copied';
    } catch {
      result = 'copyFailed';
    }

    if (active(sequence)) setNotice(result);
  }

  const dirty = stored !== undefined && stored !== draft;
  const commit = (text: string) => {
    setDraft(text);
    setNotice(undefined);
  };
  const status = busy || notice;

  return (
    <Modal isOpen={isOpen} onClose={close} title={strings.title} hasCloseButton noFreezeOnClose>
      {isOpen && (
        <div className={styles.body} data-bot-management="true">
          {!identity && (
            <>
              <button
                type="button"
                className={styles.secondary}
                onClick={() => {
                  if (!canUseSession()) return;
                  close();
                  getActions().openChatByUsername({ username: 'BotFather' });
                }}
              >
                {strings.create}
              </button>
              <p className={styles.help}>{strings.createHint}</p>
              <form
                className={styles.form}
                onSubmit={(event) => {
                  event.preventDefault();
                  const token = tokenInputRef.current?.value.trim();
                  if (token) void load('name', token);
                }}
              >
                <label htmlFor="relay-bot-token">{strings.token}</label>
                <input
                  ref={tokenInputRef}
                  id="relay-bot-token"
                  className={styles.input}
                  type="password"
                  autoComplete="off"
                  maxLength={256}
                  spellCheck={false}
                  disabled={Boolean(busy)}
                  required
                  aria-describedby="relay-bot-token-hint"
                />
                <p id="relay-bot-token-hint" className={styles.help}>{strings.tokenHint}</p>
                <button type="submit" className={styles.primary} disabled={Boolean(busy)}>{strings.connect}</button>
              </form>
            </>
          )}
          {identity && (
            <>
              <div className={styles.account}>
                <strong dir="auto">{identity.username ? `@${identity.username}` : identity.first_name}</strong>
                <div className={styles.actions}>
                  <button type="button" className={styles.secondary} onClick={copyToken} disabled={Boolean(busy)}>
                    {strings.copyToken}
                  </button>
                  <button type="button" className={styles.secondary} onClick={clearSession}>
                    {strings.disconnect}
                  </button>
                </div>
              </div>
              <label htmlFor="relay-bot-field">{strings.setting}</label>
              <select
                className={styles.input}
                id="relay-bot-field"
                value={field}
                disabled={Boolean(busy) || dirty}
                onChange={(event) => void load(event.currentTarget.value as BotField)}
              >
                {BOT_FIELDS.map((item) => (
                  <option key={item} value={item} selected={item === field}>{strings[item]}</option>
                ))}
              </select>
              {stored !== undefined && (
                <>
                  <label className="visually-hidden" htmlFor="relay-bot-value">{strings[field]}</label>
                  {isBotFlag(field) ? (
                    <select
                      className={styles.input}
                      id="relay-bot-value"
                      value={draft}
                      disabled={Boolean(busy)}
                      onChange={(event) => commit(event.currentTarget.value)}
                    >
                      <option value="on" selected={draft === 'on'}>{strings.enabled}</option>
                      <option value="off" selected={draft === 'off'}>{strings.disabled}</option>
                    </select>
                  ) : field === 'name' ? (
                    <input
                      type="text"
                      dir="auto"
                      className={styles.input}
                      id="relay-bot-value"
                      value={draft}
                      maxLength={botTextLimit(field)}
                      disabled={Boolean(busy)}
                      onInput={(event) => commit(event.currentTarget.value)}
                    />
                  ) : (
                    <textarea
                      className={styles.input}
                      id="relay-bot-value"
                      dir="auto"
                      rows={field === 'commands' ? 6 : 3}
                      value={draft}
                      maxLength={botTextLimit(field)}
                      disabled={Boolean(busy)}
                      aria-describedby={field === 'commands' ? 'relay-bot-commands-hint' : undefined}
                      onInput={(event) => commit(event.currentTarget.value)}
                    />
                  )}
                  {field === 'commands' && (
                    <p className={styles.help} id="relay-bot-commands-hint">{strings.commandsHint}</p>
                  )}
                  {dirty && (
                    <div className={styles.actions}>
                      <button type="button" className={styles.primary} disabled={Boolean(busy)} onClick={save}>
                        {strings.save}
                      </button>
                      <button
                        type="button"
                        className={styles.secondary}
                        disabled={Boolean(busy)}
                        onClick={() => commit(stored)}
                      >
                        {strings.revert}
                      </button>
                    </div>
                  )}
                </>
              )}
              {!busy && stored === undefined && (
                <button type="button" className={styles.secondary} onClick={() => void load(field)}>
                  {strings.retry}
                </button>
              )}
            </>
          )}
          <div role="status" aria-live="polite" className={styles.status}>{status && strings[status]}</div>
        </div>
      )}
    </Modal>
  );
}
