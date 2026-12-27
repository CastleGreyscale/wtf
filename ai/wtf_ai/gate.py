"""Who is using the models, so they can be let go of safely.

Models are loaded on first use and kept, which is right until something else
wants the GPU (FUK, whose pipelines need most of it). `unload` frees them once
nothing here is using them: at once when idle, else as the last piece of work
ends. The next use loads them again.
"""

from __future__ import annotations

import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager


class Gate:
    def __init__(self, free: Callable[[], None]) -> None:
        self._free = free
        self._cond = threading.Condition()
        self._using = 0
        self._wanted = False

    @contextmanager
    def use(self) -> Iterator[None]:
        """Around any work with the models: they stay while it runs."""
        with self._cond:
            self._using += 1
        try:
            yield
        finally:
            with self._cond:
                self._using -= 1
                self._settle()

    def unload(self, wait: float) -> bool:
        """Free the models, waiting up to `wait` seconds for work in progress.
        False if it's still going: they're freed when it ends."""
        until = time.monotonic() + wait
        with self._cond:
            self._wanted = True
            self._settle()
            while self._wanted:
                left = until - time.monotonic()
                if left <= 0:
                    return False
                self._cond.wait(left)
            return True

    def _settle(self) -> None:
        # Under the lock, so no work starts on a model as it goes.
        if self._wanted and not self._using:
            self._wanted = False
            try:
                self._free()
            finally:
                self._cond.notify_all()
