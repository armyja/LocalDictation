"""A single editable form for an explicitly saved correction rule."""

import tkinter as tk
from tkinter import simpledialog, ttk


class CorrectionDialog(simpledialog.Dialog):
    def __init__(self, parent, selection, settings, apply_selection=None):
        self.selection = selection
        self.settings = settings
        self.apply_selection = apply_selection
        self.result = False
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
        if self.selection.native_guard is not None and self.selection.text:
            ttk.Button(buttons, text="仅改这次", command=lambda: self._submit(False)).pack(side="left", padx=6, pady=6)
            ttk.Button(buttons, text="改这次并记住", command=lambda: self._submit(True)).pack(side="left", padx=6, pady=6)
        else:
            ttk.Button(buttons, text="记住供以后使用", command=lambda: self._submit(True, apply=False)).pack(side="left", padx=6, pady=6)
        ttk.Button(buttons, text="取消", command=self.cancel).pack(side="left", padx=6, pady=6)
        self.bind("<Return>", lambda _event: self._submit(
            True, apply=self.selection.native_guard is not None and bool(self.selection.text)
        ))
        self.bind("<Escape>", self.cancel)
        buttons.pack()

    def _submit(self, remember, *, apply=True):
        original, replacement = self.wrong.get().strip(), self.right.get().strip()
        if not original or not replacement or original == replacement:
            self.feedback.set("原词和正确词都要填写，且内容不能相同。")
            return
        applied = False
        try:
            if apply:
                if self.apply_selection is None:
                    raise RuntimeError("当前输入框无法安全地直接替换选区")
                self.apply_selection(self.selection, original, replacement)
                applied = True
            if remember:
                left = self.selection.left_context[-256:]
                right = self.selection.right_context[:256]
                self.settings.remember(
                    original,
                    replacement,
                    source="windows-f9",
                    original_text=left + original + right,
                    revised_text=left + replacement + right,
                )
        except (OSError, ValueError) as error:
            self.feedback.set(str(error))
            if applied:
                self.result = {"applied": True, "remembered": False}
                self.destroy()
            return
        except RuntimeError as error:
            self.feedback.set(str(error))
            return
        self.result = {"applied": apply, "remembered": remember}
        self.destroy()
