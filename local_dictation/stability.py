"""Let appends through immediately and briefly coalesce changing suffixes."""

from os.path import commonprefix

REVISION_DELAY = 0.55


class StablePreview:
    def __init__(self, delay=REVISION_DELAY):
        self.delay = delay
        self.visible = ""
        self.pending = None
        self.deadline = None
        self.rewrites = 0
        self.max_backspaces = 0

    def offer(self, text, now, final=False):
        self.pending = text
        if final or text.startswith(self.visible):
            self.deadline = now
        elif self.deadline is None:
            self.deadline = now + self.delay
        return self.flush(now)

    def flush(self, now):
        if self.deadline is None or now < self.deadline:
            return None
        text = self.pending
        self.pending = self.deadline = None
        if text == self.visible:
            return None
        removed = len(self.visible) - len(commonprefix((self.visible, text)))
        if removed:
            self.rewrites += 1
            self.max_backspaces = max(self.max_backspaces, removed)
        self.visible = text
        return text
