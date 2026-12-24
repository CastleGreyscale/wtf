import { useLayoutEffect, useRef } from 'react';

/**
 * What's selected when renaming starts, as file managers do: a file's name
 * without its extension, a sequence's name before the frame number (and
 * the separator in front of it), a folder's whole name.
 */
export function initialSelection(item) {
  const n = item.name;
  if (item.kind === 'seq') {
    const hash = n.indexOf('#');
    let end = hash < 0 ? n.length : hash;
    while (end > 0 && '._-'.includes(n[end - 1])) end--;
    return [0, end || hash];
  }
  if (item.kind === 'file') {
    const dot = n.lastIndexOf('.');
    return [0, dot > 0 ? dot : n.length];
  }
  return [0, n.length];
}

/**
 * The inline name editor in a grid cell or list row. Enter or leaving the
 * field renames; Esc cancels. Keys stay in the field: the view's own
 * shortcuts (arrows, Backspace, Delete) mustn't fire while typing.
 */
export default function RenameField({ item, onCommit, onCancel, className }) {
  const ref = useRef(null);
  const done = useRef(false);

  useLayoutEffect(() => {
    const el = ref.current;
    el.focus();
    el.setSelectionRange(...initialSelection(item));
    // Only when it opens, not when the item streams an update.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const finish = (commit) => {
    if (done.current) return;
    done.current = true;
    if (commit) onCommit(ref.current.value);
    else onCancel();
  };

  return (
    <input
      ref={ref}
      className={`wtf-rename ${className ?? ''}`}
      defaultValue={item.name}
      spellCheck={false}
      autoComplete="off"
      aria-label={`New name for ${item.name}`}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Enter') finish(true);
        else if (e.key === 'Escape') finish(false);
      }}
      onBlur={() => finish(true)}
      onMouseDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
    />
  );
}
