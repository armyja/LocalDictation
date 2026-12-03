"""A single editable form for an explicitly saved correction rule."""

import tkinter as tk
from tkinter import simpledialog, ttk


class CorrectionDialog(simpledialog.Dialog):
    def __init__(self, parent, selection, settings):
        self.selection = selection
        self.settings = settings
        super().__init__(parent, "添加纠错")

    def body(self, parent):
        self.wrong = tk.StringVar(value=self.selection.text)
        self.right = tk.StringVar(value=self.selection.replacement)
        self.feedback = tk.StringVar(value=self.selection.notice or
                                    ("" if self.selection.text else "没有读到选区，可手动填写原词。"))
        ttk.Label(parent, text="原词").grid(row=0, column=0, sticky="w", padx=(10, 8), pady=6)
        original = ttk.Entry(parent, textvariable=self.wrong, width=38)
        original.grid(row=0, column=1, sticky="ew", padx=(0, 10))
        ttk.Label(parent, text="正确词").grid(row=1, column=0, sticky="w", padx=(10, 8), pady=6)
        self.replacement = ttk.Combobox(parent, textvariable=self.right, width=36)
        self.replacement.configure(postcommand=self._include_existing_terms)
        self.replacement.grid(row=1, column=1, sticky="ew", padx=(0, 10))
        ttk.Label(parent, textvariable=self.feedback, wraplength=340).grid(row=2, column=0, columnspan=2, sticky="w", padx=10)
        self.wrong.trace_add("write", self._suggest)
        self._suggest()
        return self.replacement if self.selection.text else original

    def _suggest(self, *_):
        word = self.wrong.get().strip()
        self.replacement.configure(values=self.settings.suggestions(word, self.selection.nearby) if word else ())

    def _include_existing_terms(self):
        self._suggest()
        values = self.replacement.cget("values") or ()
        self.replacement.configure(values=tuple(dict.fromkeys((
            *values, *sorted(self.settings.personal_terms, key=str.casefold),
        ))))

    def buttonbox(self):
        buttons = ttk.Frame(self)
        ttk.Button(buttons, text="记住纠错", command=self.ok).pack(side="left", padx=6, pady=6)
        ttk.Button(buttons, text="取消", command=self.cancel).pack(side="left", padx=6, pady=6)
        self.bind("<Return>", self.ok)
        self.bind("<Escape>", self.cancel)
        buttons.pack()

    def validate(self):
        original, replacement = self.wrong.get().strip(), self.right.get().strip()
        try:
            self.settings.remember(original, replacement)
        except (OSError, ValueError) as error:
            self.feedback.set(str(error))
            return False
        return True

    def apply(self):
        self.result = True
