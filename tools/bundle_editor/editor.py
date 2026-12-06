from __future__ import annotations

import tkinter as tk
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tkinter import filedialog, messagebox, simpledialog, ttk

from artwork import ArtworkDialog, artwork_bundle, artwork_kind
from bundles import (
    Bundle,
    DEFAULT_UNITY_VERSION,
    MEDIA_TYPES,
    REPLACE_MEDIA_TYPES,
    io_name,
    write_file,
)
from cri_audio import SoundBank
from port_media import port


class SoundDialog:
    def __init__(self, editor, item, bank):
        self.editor, self.item, self.bank = editor, item, bank
        self.window = tk.Toplevel(editor.root)
        self.window.title(f"Sound bank: {bank.name}")
        self.window.transient(editor.root)
        self.window.minsize(580, 300)
        self.window.protocol("WM_DELETE_WINDOW", self.close)
        frame = ttk.Frame(self.window, padding=14)
        frame.pack(fill="both", expand=True)
        table = ttk.Frame(frame)
        table.pack(fill="both", expand=True)
        self.list = ttk.Treeview(table, columns=("id", "name", "format", "duration"),
                                 show="headings", selectmode="browse", height=9)
        for column, label, width in (
            ("id", "Wave ID", 75), ("name", "Name", 185),
            ("format", "Audio format", 160), ("duration", "Duration", 90),
        ):
            self.list.heading(column, text=label)
            self.list.column(column, width=width, stretch=column == "name")
        scrollbar = ttk.Scrollbar(table, command=self.list.yview)
        self.list.configure(yscrollcommand=scrollbar.set)
        self.list.pack(side="left", fill="both", expand=True)
        scrollbar.pack(side="right", fill="y")
        self.list.bind("<<TreeviewSelect>>", lambda _: self.update_controls())

        actions = ttk.Frame(frame)
        actions.pack(fill="x", pady=(10, 0))
        self.export = ttk.Button(actions, text="Export WAV", command=self.export_wav)
        self.replace = ttk.Button(actions, text="Import WAV", command=self.import_wav)
        self.export.pack(side="left", padx=(0, 6))
        self.replace.pack(side="left")
        self.key = tk.StringVar()
        self.key_entry = ttk.Entry(actions, width=18, textvariable=self.key, show="-")
        self.key_entry.pack(side="right")
        ttk.Label(actions, text="HCA key (hex)").pack(side="right", padx=(6, 4))
        self.status = tk.StringVar()
        ttk.Label(frame, textvariable=self.status, wraplength=560).pack(anchor="w", pady=(8, 0))
        self.refresh(0)
        self.window.grab_set()

    def selected(self):
        rows = self.list.selection()
        return self.bank.tracks[int(rows[0])] if rows else None

    def refresh(self, index):
        self.list.delete(*self.list.get_children())
        for track in self.bank.tracks:
            fmt = f"HCA - {track.rate} Hz - {track.channels} ch" if track.rate else "Unsupported codec"
            duration = f"{track.samples / track.rate:.2f} s" if track.rate else ""
            self.list.insert("", "end", iid=str(track.index), values=(track.wave_id, track.name, fmt, duration))
        if self.bank.tracks:
            self.list.selection_set(str(index))
        self.update_controls()

    def update_controls(self):
        track = self.selected()
        active = track is not None and track.rate and not self.editor.busy
        for button in (self.export, self.replace):
            button.configure(state="normal" if active else "disabled")
        self.key_entry.configure(state="normal" if active and track.cipher == 56 else "disabled")
        if not self.editor.busy:
            if active:
                requirement = "" if self.bank.acb else " imports must keep this sample count"
                self.status.set(f"{track.samples:,} samples{requirement}")
            else:
                self.status.set("Select an HCA waveform." if self.bank.tracks else "This bank contains no waveforms.")

    def run(self, status, work, success):
        self.status.set(status)
        self.editor.run(status, work, success, parent=self.window, finished=self.update_controls)
        self.update_controls()

    def export_wav(self):
        track = self.selected()
        path = filedialog.asksaveasfilename(
            parent=self.window, initialfile=io_name(track.name) + ".wav", defaultextension=".wav",
            filetypes=[("WAV audio", "*.wav")],
        )
        if path:
            key = self.key.get() if track.cipher == 56 else ""
            self.run("Decoding HCA...", lambda: write_file(Path(path), self.bank.export_wav(track.index, key)),
                     lambda _: self.editor.state.set(f"Exported {Path(path).name}."))

    def import_wav(self):
        track = self.selected()
        path = filedialog.askopenfilename(parent=self.window, filetypes=[("WAV audio", "*.wav")])
        if not path:
            return
        key = self.key.get() if track.cipher == 56 else ""

        def change():
            bank = self.bank.import_wav(track.index, Path(path), key)
            self.editor.bundle.replace_sound_bank(self.item, bank.data)
            return bank

        def changed(bank):
            self.bank = bank
            self.refresh(track.index)
            self.editor.state.set(f"Applied {Path(path).name}")

        self.run("rebuilding the bank...", change, changed)

    def close(self):
        if not self.editor.busy:
            self.window.destroy()


class Editor:
    def __init__(self, root: tk.Tk):
        self.root = root
        self.root.title("Sekai Bundle Editor")
        self.root.geometry("1000x660")
        self.root.minsize(840, 500)
        self.worker = ThreadPoolExecutor(max_workers=1)
        self.bundle = None
        self.entries = []
        self.visible_entries = {}
        self.busy = False
        self.filter = tk.StringVar()
        self.version = tk.StringVar(value=DEFAULT_UNITY_VERSION)
        self.state = tk.StringVar(value="Sekai Editor v0.3, open a bundle to start")
        self.context = tk.StringVar(value="No bundle open.")
        self.controls = {}

        frame = ttk.Frame(root, padding=14)
        frame.pack(fill="both", expand=True)
        header = ttk.Frame(frame)
        header.pack(fill="x")
        self.button(header, "open", "Open bundle", self.open)
        self.button(header, "metadata", "Load upload metadata", self.load_metadata)
        self.button(header, "save", "Repack bundle", self.save)
        self.button(header, "artwork", "Edit card/gacha art", self.open_artwork)
        ttk.Label(header, text="Unity version").pack(side="left", padx=(16, 4))
        ttk.Entry(header, textvariable=self.version, width=14).pack(side="left")
        ttk.Label(frame, textvariable=self.context).pack(anchor="w", pady=(12, 6))

        search = ttk.Frame(frame)
        search.pack(fill="x", pady=(0, 8))
        ttk.Label(search, text="Filter objects").pack(side="left", padx=(0, 6))
        ttk.Entry(search, textvariable=self.filter).pack(side="left", fill="x", expand=True)
        self.button(search, "unpack", "Unpack archive", self.extract)
        self.button(search, "apply_archive", "Apply unpacked folder", self.apply_archive)
        # i'm lazy
        self.button(search, "port_android", "Port iOS media to Android", self.port_android)

        body = ttk.Frame(frame)
        body.pack(fill="both", expand=True)
        self.tree = ttk.Treeview(body, columns=("type", "name", "id", "member"), show="headings", selectmode="browse")
        for column, label, width, stretch in (
            ("type", "Type", 130, False),
            ("name", "Name", 240, True),
            ("id", "Path ID", 175, False),
            ("member", "Archive member", 220, True),
        ):
            self.tree.heading(column, text=label)
            self.tree.column(column, width=width, stretch=stretch)
        scrollbar = ttk.Scrollbar(body, command=self.tree.yview)
        self.tree.configure(yscrollcommand=scrollbar.set)
        self.tree.pack(side="left", fill="both", expand=True)
        scrollbar.pack(side="right", fill="y")
        self.tree.bind("<<TreeviewSelect>>", lambda _: self.update_controls())
        self.filter.trace_add("write", lambda *_: self.refresh_entries())

        actions = ttk.Frame(frame)
        actions.pack(fill="x", pady=(10, 0))
        self.button(actions, "rename", "Rename...", self.rename)
        self.button(actions, "media_export", "Export media", lambda: self.export("media"))
        self.button(actions, "media_replace", "Replace media", lambda: self.replace("media"))
        self.button(actions, "tree_export", "Export JSON", lambda: self.export("tree"))
        self.button(actions, "tree_replace", "Replace JSON", lambda: self.replace("tree"))
        self.button(actions, "raw_export", "Export raw", lambda: self.export("raw"))
        self.button(actions, "raw_replace", "Replace raw", lambda: self.replace("raw"))
        self.button(actions, "sound_bank", "Sound bank", self.open_sound_bank)
        ttk.Label(frame, textvariable=self.state, wraplength=850).pack(anchor="w", pady=(10, 0))
        self.root.protocol("WM_DELETE_WINDOW", self.close)
        self.update_controls()

    def button(self, parent, key, title, command):
        button = ttk.Button(parent, text=title, command=command)
        button.pack(side="left", padx=(0, 6))
        self.controls[key] = button

    def selected(self):
        selection = self.tree.selection()
        return self.visible_entries.get(selection[0]) if selection else None

    def update_controls(self):
        item = self.selected()
        opened = self.bundle is not None
        object_selected = item is not None and item.path_id is not None
        enabled = {
            "open": True, "metadata": opened, "save": opened, "unpack": opened, "apply_archive": opened,
            "port_android": True,
            "artwork": opened and any(e.kind == "AssetBundle" and artwork_kind(e.name) for e in self.entries),
            "rename": object_selected and bool(item.name),
            "media_export": object_selected and item.kind in MEDIA_TYPES,
            "media_replace": object_selected and item.kind in REPLACE_MEDIA_TYPES,
            "tree_export": object_selected, "tree_replace": object_selected,
            "raw_export": item is not None, "raw_replace": item is not None,
            "sound_bank": item is not None and item.kind in {"TextAsset", "Archive file"},
        }
        for key, available in enabled.items():
            self.controls[key].configure(state="normal" if available and not self.busy else "disabled")

    def refresh_entries(self, selection=None):
        selected = selection or self.selected()
        query = self.filter.get().strip().casefold()
        self.tree.delete(*self.tree.get_children())
        self.visible_entries.clear()
        for index, entry in enumerate(self.entries):
            path_id = str(entry.path_id) if entry.path_id is not None else ""
            columns = (entry.kind, entry.name, path_id, entry.archive)
            if query and not any(query in value.casefold() for value in columns):
                continue
            key = f"row-{index}"
            self.tree.insert("", "end", iid=key, values=columns)
            self.visible_entries[key] = entry
            if selected and (entry.archive, entry.path_id) == (selected.archive, selected.path_id):
                self.tree.selection_set(key)
                self.tree.see(key)
        self.update_controls()

    def show_context(self):
        if self.bundle is None:
            return
        metadata = self.bundle.metadata
        label = metadata["bundleName"] if metadata else self.bundle.path.name
        wrapper = "Sekai UnityFS" if self.bundle.wrapped else "UnityFS"
        count = sum(entry.path_id is not None for entry in self.entries)
        changed = " Unsaved changes!!!" if self.bundle.dirty else ""
        self.context.set(f"{label} - {wrapper} - {count} objects{changed}")

    def run(self, status, work, success, *, parent=None, finished=None):
        self.busy = True
        self.state.set(status)
        self.update_controls()
        future = self.worker.submit(work)

        def poll():
            if not future.done():
                self.root.after(80, poll)
                return
            self.busy = False
            try:
                success(future.result())
            except Exception as error:
                detail = str(error) or type(error).__name__
                self.state.set(detail)
                messagebox.showerror("Bundle operation failed", detail, parent=parent or self.root)
            self.show_context()
            self.update_controls()
            if finished:
                finished()

        self.root.after(80, poll)

    def confirm_discard(self):
        return self.bundle is None or not self.bundle.dirty or messagebox.askyesno(
            "Unsaved changes", "Close bundle without saving changes?", parent=self.root,
        )

    def open(self):
        path = filedialog.askopenfilename(title="Open a Unity asset bundle", parent=self.root)
        if not path or not self.confirm_discard():
            return
        unity_version = self.version.get().strip()
        if not unity_version:
            messagebox.showerror("Unity version required", "Enter the Unity version of the client.", parent=self.root)
            return

        def load():
            bundle = Bundle(Path(path), unity_version)
            return bundle, bundle.entries()

        def opened(result):
            self.bundle, self.entries = result
            self.filter.set("")
            self.state.set("Select an object or archive member.")

        self.run("Opening bundle...", load, opened)

    def load_metadata(self):
        path = filedialog.askopenfilename(parent=self.root, filetypes=[("AssetBundleInfo entry", "*.json")])
        if path:
            self.run("Reading metadata...", lambda: self.bundle.read_metadata(Path(path)),
                     lambda _: self.state.set("Upload metadata loaded."))

    def select_export_path(self, filename):
        return filedialog.asksaveasfilename(parent=self.root, initialfile=filename)

    def rename(self):
        item = self.selected()
        if item is None:
            return
        bundle = item.kind == "AssetBundle"
        name = simpledialog.askstring(
            "Rename bundle" if bundle else "Rename asset",
            "New bundle path" if bundle else "New asset name",
            initialvalue=item.name,
            parent=self.root,
        )
        if name is None or name.strip() == item.name:
            return
        name = name.strip()

        def change():
            self.bundle.rename(item, name)
            return self.bundle.entries()

        def renamed(entries):
            self.entries = entries
            self.refresh_entries(item)
            if self.selected() is None and self.filter.get():
                self.filter.set("")
                self.refresh_entries(item)
            self.state.set(f"Renamed to {name}")

        self.run("Renaming linked assets...", change, renamed)

    def open_artwork(self):
        if self.bundle is not None and artwork_bundle(self.bundle) is not None:
            ArtworkDialog(self)
        else:
            messagebox.showinfo("Artwork editor", "placeholder", parent=self.root)

    def open_sound_bank(self):
        item = self.selected()
        if item is not None:
            self.run("Reading sound bank...", lambda: SoundBank(self.bundle.sound_bank(item)),
                     lambda bank: SoundDialog(self, item, bank))

    def port_android(self):
        source = filedialog.askopenfilename(parent=self.root, title="Choose the saved edited iOS bundle")
        if not source:
            return
        template = filedialog.askopenfilename(parent=self.root, title="Choose the corresponding Android template bundle")
        if not template:
            return
        metadata = filedialog.askopenfilename(
            parent=self.root, title="Choose the Android template's JSON metadata", filetypes=[("JSON", "*.json")],
        )
        if not metadata:
            return
        output = filedialog.asksaveasfilename(
            parent=self.root, title="Save the Android upload bundle", initialfile=Path(source).stem + ".android.bundle",
            defaultextension=".bundle", filetypes=[("Asset bundle", "*.bundle")],
        )
        if not output:
            return
        destination = Path(output)
        if destination.with_suffix(".json").exists() and not messagebox.askyesno(
            "Replace metadata", f"Replace {destination.with_suffix('.json').name}?", parent=self.root,
        ):
            return

        def converted(result):
            transferred, omitted, metadata_output = result
            detail = f"Saved {destination.name} and {metadata_output.name}"
            if omitted:
                detail += "\n\nsource left out because it has no matching Android object:\n" + "\n".join(omitted)
            self.state.set(f"Ported {len(transferred)} media objects into the Android template.")
            messagebox.showinfo("Android media port complete", detail, parent=self.root)

        self.run(
            "Transferring media into the Android template...",
            lambda: port(Path(source), Path(template), Path(metadata), destination), converted,
        )

    def export(self, mode):
        item = self.selected()
        if item is None:
            return
        base = io_name(item.name or str(item.path_id))
        if mode == "media":
            def choose(files):
                if not files:
                    self.state.set("The selected object has no exported media.")
                    return
                if len(files) == 1:
                    filename, data = files[0]
                    path = self.select_export_path(filename)
                    if path:
                        write_file(Path(path), data)
                        self.state.set(f"Exported {Path(path).name}.")
                    return
                directory = filedialog.askdirectory(parent=self.root, title="Export samples")
                if directory:
                    for index, (filename, data) in enumerate(files):
                        write_file(Path(directory) / f"{base}-{index + 1}-{filename}", data)
                    self.state.set(f"Exported {len(files)} samples.")

            self.run("Reading media...", lambda: self.bundle.media(item), choose)
            return
        path = self.select_export_path(base + (".json" if mode == "tree" else ".bin"))
        if path:
            def write():
                data = self.bundle.tree(item) if mode == "tree" else self.bundle.raw(item)
                write_file(Path(path), data)

            self.run("Exporting...", write, lambda _: self.state.set(f"Exported {Path(path).name}."))

    def replace(self, mode):
        item = self.selected()
        if item is None:
            return
        path = filedialog.askopenfilename(parent=self.root, title="Choose a replacement file")
        if not path:
            return

        def change():
            raw = Path(path).read_bytes()
            replacement = {
                "media": self.bundle.replace_media,
                "tree": self.bundle.replace_tree,
                "raw": self.bundle.replace_raw,
            }[mode]
            replacement(item, raw)
            return self.bundle.entries()

        def changed(entries):
            self.entries = entries
            self.refresh_entries()
            self.state.set(f"Applied {Path(path).name} to the working bundle.")

        self.run("Applying replacement...", change, changed)

    def extract(self):
        directory = filedialog.askdirectory(parent=self.root, title="Choose a folder for the extracted archive")
        if directory:
            self.run("Unpacking archive...", lambda: self.bundle.extract(Path(directory)),
                     lambda output: self.state.set(f"Extracted to {output}"))

    def apply_archive(self):
        directory = filedialog.askdirectory(parent=self.root, title="Choose an unpacked archive folder")
        if not directory:
            return

        def apply():
            count = self.bundle.apply_archive(Path(directory))
            return count, self.bundle.entries()

        def applied(result):
            count, self.entries = result
            self.refresh_entries()
            self.state.set(f"Applied {count} replacements" if count else "The archive files are already up to date.")

        self.run("Applying replacements...", apply, applied)

    def save(self):
        base = self.bundle.renamed_path.rsplit("/", 1)[-1] if self.bundle.renamed_path else self.bundle.path.stem
        path = self.select_export_path(io_name(base) + ".rebuilt.bundle")
        if not path:
            return
        output = Path(path)
        with_metadata = self.bundle.metadata is not None
        if with_metadata and output.suffix.lower() == ".json":
            messagebox.showerror("Invalid output name", "Use a .bundle filename", parent=self.root)
            return
        if with_metadata and output.with_suffix(".json").exists() and not messagebox.askyesno(
            "Replace metadata", f"Replace {output.with_suffix('.json').name}?", parent=self.root,
        ):
            return

        def saved(metadata):
            message = f"Saved {output.name}"
            if metadata:
                message += f" and {metadata.name}."
            else:
                message += ". Load the source json to generate a json for admin panel."
            self.state.set(message)

        self.run("Repacking and verifying...", lambda: self.bundle.save(output, with_metadata), saved)

    def close(self):
        if not self.busy and self.confirm_discard():
            self.worker.shutdown(wait=False, cancel_futures=True)
            self.root.destroy()


def main():
    root = tk.Tk()
    Editor(root)
    root.mainloop()


if __name__ == "__main__":
    main()