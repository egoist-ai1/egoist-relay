import { memo, useEffect, useRef } from '../../../lib/teact/teact';

import { requestNextMutation } from '../../../lib/fasterdom/fasterdom';
import buildClassName from '../../../util/buildClassName';
import captureKeyboardListeners from '../../../util/captureKeyboardListeners';
import { getChannelNewsToolStrings } from './channelNewsToolStrings';

import useFlag from '../../../hooks/useFlag';
import useLang from '../../../hooks/useLang';
import useLastCallback from '../../../hooks/useLastCallback';

import Icon from '../../common/icons/Icon';
import Button from '../../ui/Button';
import DropdownMenu from '../../ui/DropdownMenu';
import MenuItem from '../../ui/MenuItem';
import SearchInput from '../../ui/SearchInput';

import styles from './ChannelNewsTools.module.scss';

type OwnProps = {
  isActive: boolean;
  isExpanded: boolean;
  queryInput: string;
  onQueryInput: (query: string) => void;
  onQuery: (query: string) => void;
  onInterests: NoneToVoidFunction;
  onToggleExpanded: NoneToVoidFunction;
};

const SEARCH_DELAY = 900;

function ChannelNewsTools({
  isActive, isExpanded, queryInput, onQueryInput, onQuery, onInterests, onToggleExpanded,
}: OwnProps) {
  const lang = useLang();
  const strings = getChannelNewsToolStrings(lang.code);
  const [isSearching, openSearch, closeSearch] = useFlag();
  const searchRef = useRef<HTMLInputElement>();
  const menuTriggerRef = useRef<HTMLButtonElement>();
  const searchTimerRef = useRef<number>();

  const handleSearch = useLastCallback(() => {
    if (!isActive) return;
    openSearch();
    requestNextMutation(() => searchRef.current?.focus());
  });

  const submit = useLastCallback(() => {
    window.clearTimeout(searchTimerRef.current);
    if (isActive) onQuery(queryInput.trim());
  });

  const handleQuery = useLastCallback((next: string) => {
    onQueryInput(next);
    window.clearTimeout(searchTimerRef.current);
    if (!next.trim()) onQuery('');
  });

  const exitSearch = useLastCallback(() => {
    closeSearch();
    handleQuery('');
    requestNextMutation(() => menuTriggerRef.current?.focus({ preventScroll: true }));
  });

  useEffect(() => {
    if (isActive && isSearching && queryInput.trim()) {
      searchTimerRef.current = window.setTimeout(submit, SEARCH_DELAY);
    }
    return () => window.clearTimeout(searchTimerRef.current);
  }, [isActive, isSearching, queryInput, submit]);

  useEffect(() => {
    if (!isActive || !isSearching) return undefined;

    return captureKeyboardListeners({
      onEsc: (event) => {
        const input = searchRef.current;
        if (!input?.isConnected || input.closest('[hidden], [inert]')) return false;
        event.preventDefault();
        exitSearch();
        return true;
      },
    });
  }, [exitSearch, isActive, isSearching]);

  const renderMenuTrigger = useLastCallback(({ onTrigger, isOpen }: { onTrigger: () => void; isOpen?: boolean }) => (
    <button
      ref={menuTriggerRef}
      type="button"
      className={buildClassName('Button smaller round translucent', styles.press)}
      aria-label={strings.more}
      aria-haspopup="menu"
      aria-expanded={Boolean(isOpen)}
      onClick={onTrigger}
    >
      <Icon name="more" />
    </button>
  ));

  if (isSearching) {
    return (
      <div className={styles.search}>
        <SearchInput
          ref={searchRef}
          inputId="telegram-news-search"
          value={queryInput}
          onChange={handleQuery}
          onEnter={submit}
          placeholder={strings.search}
          focused
        />
        <Button
          className={styles.press}
          round
          size="smaller"
          color="translucent"
          iconName="close"
          ariaLabel={strings.close}
          onClick={exitSearch}
        />
      </div>
    );
  }

  return (
    <div className={styles.tools}>
      <button
        type="button"
        className={buildClassName('Button smaller round translucent', styles.press)}
        id="telegram-news-expand"
        aria-label={isExpanded ? strings.compact : strings.expand}
        title={isExpanded ? strings.compact : strings.expand}
        aria-pressed={isExpanded}
        onClick={onToggleExpanded}
      >
        <Icon name={isExpanded ? 'collapse' : 'expand'} />
      </button>
      <DropdownMenu positionX="right" trigger={renderMenuTrigger} withPortal>
        <MenuItem icon="search" onClick={handleSearch}>{strings.search}</MenuItem>
        <MenuItem icon="settings" onClick={onInterests}>{strings.interests}</MenuItem>
      </DropdownMenu>
    </div>
  );
}

export default memo(ChannelNewsTools);
