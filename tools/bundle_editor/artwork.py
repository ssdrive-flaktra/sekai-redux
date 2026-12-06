from __future__ import annotations

import io
import re
import tkinter as tk
from pathlib import Path
from tkinter import filedialog, messagebox, ttk

from PIL import Image, ImageOps, ImageTk

from bundles import io_name, write_file


def artwork_kind(path):
    if re.fullmatch(r"character/member(?:_small|_cutout|_cutout_trm|_gacha)?/[^/]+", path):
        return "Card artwork"
    if re.fullmatch(r"gacha/[^/]+/(?:logo|screen)", path):
        return "Gacha artwork"
    if re.fullmatch(r"home/banner/banner_gacha[^/]+", path):
        return "Home gacha banner"
    return None


def artwork_bundle(bundle):
    for item in bundle.entries():
        if item.kind != "AssetBundle":
            continue
        path = bundle.renamed_path or item.name
        if not path:
            path = bundle.object(item).parse_as_dict().get("m_AssetBundleName", "")
        if role := artwork_kind(path):
            return item, path, role
    return None


def texture_image(bundle, item):
    obj = bundle.object(item)
    if obj.data is not None:
        obj = bundle._reloaded_object(item)
    return obj.parse_as_object().image.convert("RGBA")


def replace_artwork(bundle, item, image_path, mode):
    canvas = texture_image(bundle, item).size
    with Image.open(image_path) as source:
        image = ImageOps.exif_transpose(source).convert("RGBA")
    if image.size != canvas:
        if mode == "Exact size":
            raise ValueError(f"Use a {canvas[0]} x {canvas[1]} image or select a fit mode.")
        if mode == "Fill and crop":
            image = ImageOps.fit(image, canvas, Image.Resampling.LANCZOS)
        elif mode == "Fit with transparency":
            fitted = ImageOps.contain(image, canvas, Image.Resampling.LANCZOS)
            image = Image.new("RGBA", canvas)
            image.paste(fitted, ((canvas[0] - fitted.width) // 2, (canvas[1] - fitted.height) // 2))
        else:
            raise ValueError("Unknown fit mode??")
    raw = io.BytesIO()
    image.save(raw, "PNG")
    bundle.replace_media(item, raw.getvalue())


def retarget_artwork(bundle, target):
    result = artwork_bundle(bundle)
    if result is None:
        raise ValueError("Open an indexed card or gacha art bundle")
    if not re.fullmatch(r"[a-z0-9._-]{1,150}", target) or target in {".", ".."}:
        raise ValueError("Use the lowercase asset bundle name")
    manifest, path, _ = result
    segments = path.split("/")
    if segments[0] == "gacha":
        segments[1] = target
    else:
        if segments[0] == "home" and not target.startswith("banner_gacha"):
            raise ValueError("home banner name should start with banner_gacha")
        segments[-1] = target
    renamed = "/".join(segments)
    bundle.rename(manifest, renamed)
    return renamed


class ArtworkDialog:
    def __init__(self, editor):
        self.editor = editor
        self.bundle = editor.bundle
        _, path, title = artwork_bundle(self.bundle)
        self.window = tk.Toplevel(editor.root)
        self.window.title(title)
        self.window.transient(editor.root)
        self.window.grab_set()
        self.window.minsize(640, 500)
        self.window.protocol("WM_DELETE_WINDOW", self.close)
        self.busy = False
        self.textures = []
        self.current_path = tk.StringVar(value=path)
        self.texture = tk.StringVar()
        self.fit = tk.StringVar(value="Exact size")
        self.target = tk.StringVar(value=path.split("/")[1] if path.startswith("gacha/") else path.rsplit("/", 1)[-1])
        self.info = tk.StringVar()
        self.preview_job = 0

        body = ttk.Frame(self.window, padding=14)
        body.pack(fill="both", expand=True)
        ttk.Label(body, textvariable=self.current_path, wraplength=620).pack(anchor="w")
        retarget = ttk.Frame(body)
        retarget.pack(fill="x", pady=8)
        ttk.Label(retarget, text="Target asset name").pack(side="left", padx=(0, 8))
        ttk.Entry(retarget, textvariable=self.target, width=25).pack(side="left", fill="x", expand=True)
        rename = ttk.Button(retarget, text="Rename bundle", command=self.rename)
        rename.pack(side="left", padx=(8, 0))
        self.choose = ttk.Combobox(body, textvariable=self.texture, state="readonly")
        self.choose.pack(fill="x")
        self.choose.bind("<<ComboboxSelected>>", lambda _: self.preview())
        ttk.Label(body, textvariable=self.info, wraplength=620).pack(anchor="w", pady=5)
        self.picture = ttk.Label(body, anchor="center")
        self.picture.pack(fill="both", expand=True, pady=(0, 8))
        options = ttk.Frame(body)
        options.pack(fill="x")
        ttk.Label(options, text="Replacement fit").pack(side="left", padx=(0, 8))
        ttk.Combobox(options, textvariable=self.fit, state="readonly", width=20,
                     values=("Exact size", "Fill and crop", "Fit with transparency")).pack(side="left")
        export = ttk.Button(options, text="Export PNG", command=self.export)
        export.pack(side="left", padx=5)
        replace = ttk.Button(options, text="Replace image", command=self.replace)
        replace.pack(side="left")
        self.controls = (rename, export, replace)
        ttk.Label(body, text="placeholder", wraplength=620).pack(anchor="w", pady=(8, 0))
        self.refresh()

    def refresh(self, selected=None):
        self.textures = [item for item in self.bundle.entries() if item.kind == "Texture2D"]
        names = {
            "card_normal": "Standard card",
            "card_after_training": "Trained card",
            "normal": "Standard",
            "after_training": "Trained",
            "logo": "Gacha logo",
        }
        labels = [f"{names.get(item.name, item.name)}  -  {item.path_id}" for item in self.textures]
        self.choose.configure(values=labels)
        if labels:
            index = next((index for index, item in enumerate(self.textures) if item.path_id == selected), 0)
            self.choose.current(index)
            self.preview()
        else:
            self.texture.set("")
            self.info.set("No textures found")
        self.update_controls()

    def selected(self):
        index = self.choose.current()
        return self.textures[index] if index >= 0 else None

    def update_controls(self):
        for index, control in enumerate(self.controls):
            control.configure(state="disabled" if self.busy or index and self.selected() is None else "normal")
        self.choose.configure(state="disabled" if self.busy else "readonly")

    def run(self, status, work, success):
        if self.busy:
            return
        self.busy = True
        self.update_controls()
        self.info.set(status)

        def done():
            self.busy = False
            self.update_controls()

        self.editor.run(status, work, success, parent=self.window, finished=done)

    def preview(self):
        item = self.selected()
        if item is None:
            return
        self.preview_job += 1
        job = self.preview_job

        def read():
            image = texture_image(self.bundle, item)
            size = image.size
            image.thumbnail((610, 300), Image.Resampling.LANCZOS)
            return image, size

        def draw(result):
            if job != self.preview_job:
                return
            image, (width, height) = result
            self.image = ImageTk.PhotoImage(image, master=self.window)
            self.picture.configure(image=self.image)
            self.info.set(f"{item.name} - {width} x {height}")

        if self.busy:
            self.window.after(70, self.preview)
        else:
            self.run("Loading image...", read, draw)

    def changed(self, selected=None):
        self.editor.entries = self.bundle.entries()
        self.editor.refresh_entries()
        self.editor.show_context()
        self.refresh(selected)

    def rename(self):
        target = self.target.get().strip()
        item = self.selected()
        def updated(path):
            self.current_path.set(path)
            self.changed(item.path_id if item else None)
        self.run("Renaming bundle paths...", lambda: retarget_artwork(self.bundle, target), updated)

    def export(self):
        item = self.selected()
        path = filedialog.asksaveasfilename(parent=self.window, initialfile=io_name(item.name) + ".png",
                                            defaultextension=".png", filetypes=[("PNG image", "*.png")])
        if path:
            self.run("Exporting artwork...", lambda: write_file(Path(path), self.bundle.media(item)[0][1]),
                     lambda _: self.info.set(f"Saved {Path(path).name}"))

    def replace(self):
        item = self.selected()
        path = filedialog.askopenfilename(parent=self.window, filetypes=[("Images", "*.png *.webp *.jpg *.jpeg"), ("All files", "*")])
        if path:
            fit = self.fit.get()
            self.run("Replacing artwork...", lambda: replace_artwork(self.bundle, item, Path(path), fit),
                     lambda _: self.changed(item.path_id))

    def close(self):
        if self.busy:
            return
        self.window.destroy()