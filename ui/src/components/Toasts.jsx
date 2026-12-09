import { useCallback, useRef, useState } from 'react';

/** Short messages over the bottom of the window ("Copied …", errors). */
export function useToasts() {
  const [toasts, setToasts] = useState([]);
  const next = useRef(0);
  const toast = useCallback((text, ms = 3000) => {
    const id = ++next.current;
    setToasts((t) => [...t.slice(-2), { id, text }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), ms);
  }, []);
  return { toasts, toast };
}

export default function Toasts({ toasts }) {
  return (
    <div className="wtf-toasts" role="status" aria-live="polite">
      {toasts.map((t) => (
        <div key={t.id} className="wtf-toast">{t.text}</div>
      ))}
    </div>
  );
}
