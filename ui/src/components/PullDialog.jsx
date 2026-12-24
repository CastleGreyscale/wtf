import { useLayoutEffect, useRef } from 'react';

/**
 * "Pull to…": the folder to pull into, prefilled with where the routing
 * would put the first item. A sequence still gets its own folder inside
 * it, and a folder is copied as itself.
 */
export default function PullDialog({ count, name, project, base, onPull, onCancel }) {
  const input = useRef(null);
  useLayoutEffect(() => {
    input.current.focus();
    input.current.select();
  }, []);

  const submit = (e) => {
    e.preventDefault();
    const dir = input.current.value.trim();
    if (dir) onPull(dir);
  };

  return (
    <div className="wtf-modal-back" onMouseDown={(e) => e.target === e.currentTarget && onCancel()}>
      <form
        className="wtf-modal"
        role="dialog"
        aria-label="Pull to"
        onSubmit={submit}
        onKeyDown={(e) => {
          e.stopPropagation();
          if (e.key === 'Escape') onCancel();
        }}
      >
        <div className="wtf-modal-title">Pull {count === 1 ? name : `${count} items`} into {project.name}</div>
        <label className="wtf-modal-label" htmlFor="wtf-pull-into">Folder</label>
        <input id="wtf-pull-into" ref={input} className="wtf-modal-input mono" defaultValue={base} spellCheck={false} autoComplete="off" />
        <div className="wtf-modal-note">
          Created if it isn&apos;t there. A sequence lands in a folder of its own inside it.
        </div>
        <div className="wtf-modal-buttons">
          <button type="button" className="wtf-btn" onClick={onCancel}>Cancel</button>
          <button type="submit" className="wtf-btn primary">Pull</button>
        </div>
      </form>
    </div>
  );
}
