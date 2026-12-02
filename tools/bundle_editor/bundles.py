from __future__ import annotations

import base64
import hashlib
import io
import json
import re
import tempfile
import zlib
from dataclasses import dataclass
from pathlib import Path

import UnityPy
from PIL import Image
from UnityPy.files.BundleFile import BundleFile
from UnityPy.files.SerializedFile import SerializedFile
from UnityPy.streams import EndianBinaryReader

from cri_audio import SoundBank, rename_stem

SEKAI_HEADER = b"\x10\0\0\0"
DEFAULT_UNITY_VERSION = "2022.3.62f2"
MEDIA_TYPES = {"Texture2D", "Sprite", "TextAsset", "AudioClip", "Font"}
REPLACE_MEDIA_TYPES = {"Texture2D", "TextAsset", "Font"}


def header_mask(data: bytes) -> bytes:
    if len(data) < 128:
        raise ValueError("bundle header truncated")
    header = bytearray(data[:128])
    for index in range(128):
        if index % 8 < 5:
            header[index] ^= 0xFF
    return bytes(header) + data[128:]


class UnityFS(BundleFile):
    def read_fs(self, reader):
        entries, uncompressed = super().read_fs(reader)
        self.content_crc = zlib.crc32(uncompressed.bytes)
        return entries, uncompressed


@dataclass(frozen=True)
class Entry:
    archive: str
    path_id: int | None
    kind: str
    name: str


def io_name(name: str) -> str:
    return re.sub(r"[^a-zA-Z0-9._-]+", "_", name).strip(".") or "asset"


def encode_bytes(value):
    if isinstance(value, (bytes, bytearray, memoryview)):
        return {"$binary": base64.b64encode(value).decode("ascii")}
    raise TypeError(f"Cannot represent {type(value).__name__} as JSON")


def decode_bytes(value):
    if value.keys() == {"$binary"}:
        return base64.b64decode(value["$binary"], validate=True)
    return value


def write_file(destination: Path, data: bytes):
    if not destination.parent.exists():
        raise ValueError("Choose an already existing output folder")
    with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as handle:
        path = Path(handle.name)
        try:
            handle.write(data)
            handle.close()
            path.replace(destination)
        finally:
            path.unlink(missing_ok=True)


class Bundle:
    def __init__(self, path: Path, unity_version: str = DEFAULT_UNITY_VERSION):
        raw = path.read_bytes()
        self.path = path
        self.wrapped = raw.startswith(SEKAI_HEADER)
        self.unity_version = unity_version
        self.bundle = self.parse(header_mask(raw[4:]) if self.wrapped else raw)
        self.original_crc = self.bundle.content_crc
        self.metadata = None
        self.renamed_path = None
        self.dirty = False

    def parse(self, raw: bytes) -> UnityFS:
        if not raw.startswith(b"UnityFS\0"):
            raise ValueError("not a bundle (did you load the json?)")
        UnityPy.config.FALLBACK_UNITY_VERSION = self.unity_version
        return UnityFS(EndianBinaryReader(raw), UnityPy.Environment(), name=self.path.name)

    def entries(self) -> list[Entry]:
        bundle = self.bundle
        if any(
            obj.data is not None
            for member in bundle.files.values() if isinstance(member, SerializedFile)
            for obj in member.objects.values()
        ):
            bundle = self.parse(bundle.save(packer="original"))
        items = []
        for name, member in bundle.files.items():
            items.append(Entry(name, None, "Archive file", name))
            if isinstance(member, SerializedFile):
                for obj in member.objects.values():
                    try:
                        label = obj.peek_name() or ""
                    except Exception:
                        label = ""
                    items.append(Entry(name, obj.path_id, obj.type.name, label))
        return items

    def read_metadata(self, path: Path):
        entry = json.loads(path.read_text(encoding="utf-8"))
        required = {
            "bundleName": str, "category": str, "cacheDirectoryName": str,
            "dependencies": list, "isBuiltin": bool,
        }
        if not isinstance(entry, dict) or any(not isinstance(entry.get(key), kind) for key, kind in required.items()):
            raise ValueError("invalid")
        if entry.get("crc") not in (None, 0, self.original_crc):
            paths = set()
            for manifest in self.entries():
                if manifest.kind == "AssetBundle":
                    tree = self.object(manifest).parse_as_dict()
                    paths.add(tree.get("m_AssetBundleName") or tree.get("m_Name"))
            if entry["bundleName"] not in paths:
                raise ValueError("path belongs to a different bundle")
        self.metadata = self._rename_metadata(entry)

    def _rename_metadata(self, metadata):
        if metadata is None or self.renamed_path is None:
            return metadata
        source_name = metadata["bundleName"]
        renamed = dict(metadata, bundleName=self.renamed_path)
        if isinstance(metadata.get("paths"), list):
            renamed["paths"] = [
                path[:-len(source_name)] + self.renamed_path
                if isinstance(path, str) and source_name
                and (path == source_name or path.endswith("/" + source_name))
                else path
                for path in metadata["paths"]
            ]
        return renamed

    def object(self, entry: Entry):
        return self.bundle.files[entry.archive].objects[entry.path_id]

    def _archive(self, entry: Entry) -> bytes:
        member = self.bundle.files[entry.archive]
        if isinstance(member, SerializedFile):
            return member.save() if member.is_changed else member.reader.bytes
        return member.bytes

    def raw(self, entry: Entry) -> bytes:
        if entry.path_id is None:
            return self._archive(entry)
        obj = self.object(entry)
        return obj.get_raw_data() if obj.data is None else obj.data

    def replace_raw(self, entry: Entry, raw: bytes):
        if not raw:
            raise ValueError("REplacement is empty")
        if entry.path_id is None:
            previous = self.bundle.files[entry.archive]
            reader = EndianBinaryReader(raw)
            if isinstance(previous, SerializedFile):
                member = SerializedFile(reader, self.bundle, name=entry.archive)
            else:
                member = reader
            member.flags = previous.flags
            self.bundle.files[entry.archive] = member
            self.bundle.environment.register_cab(entry.archive, member)
        else:
            self.object(entry).set_raw_data(raw)
        self.dirty = True

    def tree(self, entry: Entry) -> bytes:
        obj = self.object(entry)
        if obj.data is not None:
            obj = self._reloaded_object(entry)
        return json.dumps(obj.parse_as_dict(), indent=2, default=encode_bytes).encode("utf-8")

    def replace_tree(self, entry: Entry, raw: bytes):
        tree = json.loads(raw, object_hook=decode_bytes)
        if not isinstance(tree, dict):
            raise ValueError("tree is not json")
        self.object(entry).patch(tree)
        self.dirty = True

    def rename(self, entry: Entry, name: str, *, sound_bank_replacements: dict[str, bytes] | None = None):
        if entry.path_id is None:
            raise ValueError("Select something")
        parts = name.split("/")
        if (
            any(part.strip() in {"", ".", ".."} for part in parts)
            or any(ord(char) < 32 or ord(char) == 127 for char in name)
            or "\\" in name
        ):
            raise ValueError("Enter a valid name")
        bundle_rename = entry.kind == "AssetBundle"
        if bundle_rename:
            if len(name) > 512 or any(not re.fullmatch(r"[A-Za-z0-9 ._-]{1,150}", part) for part in parts):
                raise ValueError("Invalid bundle path")
        elif len(parts) != 1:
            raise ValueError("Enter a name without a folder path")

        staged = self.parse(self.bundle.save(packer="original"))
        objects = staged.files[entry.archive].objects
        selected = objects[entry.path_id].parse_as_dict()
        old_name = selected.get("m_Name")
        if not isinstance(old_name, str) or not old_name:
            raise ValueError("No editable name")
        if old_name == name:
            return

        edits = {}
        sound_names = {}

        def rename_object(path_id, tree, new_name):
            previous = tree["m_Name"]
            if objects[path_id].type.name == "TextAsset" and previous.lower().endswith(".acb"):
                raw = tree["m_Script"].encode("utf-8", "surrogateescape")
                if raw.startswith(b"@UTF"):
                    if not new_name.lower().endswith(".acb"):
                        raise ValueError("acb extension needed")
                    replacement = (sound_bank_replacements or {}).get(new_name)
                    if replacement is not None:
                        if not replacement.startswith(b"@UTF"):
                            raise ValueError("not an acb file")
                        raw = replacement
                    else:
                        raw = SoundBank(raw).rename(new_name[:-4])
                    tree["m_Script"] = raw.decode("utf-8", "surrogateescape")
                    sound_names[previous] = new_name
            tree["m_Name"] = new_name
            edits[path_id] = tree

        rename_object(entry.path_id, selected, name)
        if bundle_rename:
            source_path = selected.get("m_AssetBundleName") or old_name
            source_stem = source_path.rsplit("/", 1)[-1]
            target_stem = parts[-1]
            if "m_AssetBundleName" in selected:
                selected["m_AssetBundleName"] = name
            directory = re.compile(r"(^|/)" + re.escape(source_path) + r"(?=/)", re.IGNORECASE)

        for path_id, obj in objects.items():
            if obj.type.name != "AssetBundle" or (bundle_rename and path_id != entry.path_id):
                continue
            manifest = selected if bundle_rename else obj.parse_as_dict()
            container = []
            for path, pointer in manifest["m_Container"]:
                asset = pointer["asset"]
                child_id = asset["m_PathID"] if asset["m_FileID"] == 0 else None
                folder, separator, filename = path.rpartition("/")
                if bundle_rename:
                    new_path = directory.sub(lambda match: match[1] + name, path, count=1)
                    folder, separator, filename = new_path.rpartition("/")
                    renamed_file = rename_stem(filename, source_stem, target_stem)
                    if renamed_file != filename and child_id in objects:
                        child = objects[child_id].parse_as_dict()
                        label = child.get("m_Name")
                        if isinstance(label, str):
                            renamed_label = rename_stem(label, source_stem, target_stem)
                            if renamed_label != label:
                                rename_object(child_id, child, renamed_label)
                    path = folder + separator + renamed_file
                elif child_id == entry.path_id:
                    path = folder + separator + rename_stem(filename, old_name, name)
                container.append((path, pointer))
            if container != manifest["m_Container"]:
                original_keys = {path.casefold() for path, _ in manifest["m_Container"]}
                updated_keys = {path.casefold() for path, _ in container}
                if len(updated_keys) < len(original_keys):
                    raise ValueError("That name would give two assets the same path idiot")
                manifest["m_Container"] = container
                edits[path_id] = manifest

        if sound_names:
            for path_id, obj in objects.items():
                if obj.type.name != "MonoBehaviour" or obj.peek_name() != "SoundBundleBuildData":
                    continue
                tree = obj.parse_as_dict()
                for bank in tree.get("acbFiles", []):
                    for previous, renamed in sound_names.items():
                        if bank["assetBundleFileName"] == previous + ".bytes":
                            bank["assetBundleFileName"] = renamed + ".bytes"
                            bank["cueSheetName"] = renamed[:-4]
                            edits[path_id] = tree

        for path_id, tree in edits.items():
            objects[path_id].patch(tree)
        rebuilt = self.parse(staged.save(packer="original"))
        checked = rebuilt.files[entry.archive].objects
        if any(checked[path_id].parse_as_dict() != tree for path_id, tree in edits.items()):
            raise ValueError("bundle validation failed (did not contain the new/modified stuff)")
        if bundle_rename:
            self._retarget_cabs(rebuilt, name)
            rebuilt = self.parse(rebuilt.save(packer="original"))

        self.bundle = rebuilt
        self.dirty = True
        if bundle_rename:
            self.renamed_path = name
            self.metadata = self._rename_metadata(self.metadata)

    @staticmethod
    def _retarget_cabs(bundle, target):
        cabs = {
            name: "CAB-" + hashlib.sha256(f"{target}\0{name}".encode()).hexdigest()[:32]
            for name, member in bundle.files.items()
            if isinstance(member, SerializedFile) and re.fullmatch(r"CAB-[a-fA-F0-9]{32}", name)
        }
        if not cabs:
            return
        names = {
            name: cabs[stem] + name[len(stem):]
            for name in bundle.files
            if (stem := name.split(".", 1)[0]) in cabs
        }
        names_by_token = {**cabs, **names}
        references = {
            f"archive:/{owner}/{member}": f"archive:/{new}/{names.get(member, member)}"
            for owner, new in cabs.items() for member in bundle.files
            if member.split(".", 1)[0] == owner
        }
        streams = [(old.encode(), new.encode()) for old, new in references.items() if old != new]
        for member in bundle.files.values():
            if not isinstance(member, SerializedFile):
                continue
            for external in member.externals:
                external.path = references.get(external.path, names_by_token.get(external.path, external.path))
            for obj in member.objects.values():
                original = obj.get_raw_data()
                raw = original
                for old, new in streams:
                    raw = raw.replace(old, new)
                if raw != original:
                    obj.set_raw_data(raw)
        bundle.files = {names.get(name, name): member for name, member in bundle.files.items()}

    def _reloaded_object(self, entry: Entry):
        rebuilt = self.parse(self.bundle.save(packer="original"))
        return rebuilt.files[entry.archive].objects[entry.path_id]

    def media(self, entry: Entry) -> list[tuple[str, bytes]]:
        obj = self.object(entry)
        asset = (self._reloaded_object(entry) if obj.data is not None else obj).parse_as_object()
        name = io_name(entry.name or str(entry.path_id))
        if entry.kind in {"Texture2D", "Sprite"}:
            buffer = io.BytesIO()
            asset.image.save(buffer, "PNG")
            return [(name + ".png", buffer.getvalue())]
        if entry.kind == "TextAsset":
            content = asset.m_Script.encode("utf-8", "surrogateescape")
            if Path(name).suffix:
                return [(name, content)]
            extension = ".sus" if content[:128].startswith(b"This file was generated by") else ".txt"
            try:
                content.decode("utf-8")
            except UnicodeDecodeError:
                extension = ".bin"
            return [(name + extension, content)]
        if entry.kind == "Font":
            data = bytes(asset.m_FontData)
            return [(name + (".otf" if data.startswith(b"OTTO") else ".ttf"), data)]
        if entry.kind == "AudioClip":
            return [(io_name(sample), audio) for sample, audio in asset.samples.items()]
        raise ValueError("debug")

    def replace_media(self, entry: Entry, data: bytes):
        obj = self.object(entry)
        asset = (self._reloaded_object(entry) if obj.data is not None else obj).parse_as_object()
        if entry.kind == "Texture2D":
            self._replace_texture(asset, data)
        elif entry.kind == "TextAsset":
            original = asset.m_Script.encode("utf-8", "surrogateescape")
            for magic in (b"@UTF", b"AFS2"):
                if original.startswith(magic) and not data.startswith(magic):
                    raise ValueError("audio slot required criware file")
            asset.m_Script = data.decode("utf-8", "surrogateescape")
        elif entry.kind == "Font":
            asset.m_FontData = data
        else:
            raise ValueError("choose a valid replacement")
        asset.save()
        obj.set_raw_data(asset.object_reader.data)
        self.dirty = True

    def _replace_texture(self, asset, data):
        stream = asset.m_StreamData
        location = (stream.path, stream.offset, stream.size) if stream and stream.path else None
        texture_format = asset.m_TextureFormat
        mip_count = asset.m_MipCount or 1
        with Image.open(io.BytesIO(data)) as image:
            asset.set_image(image.convert("RGBA"), target_format=texture_format, mipmap_count=mip_count)
        if asset.m_TextureFormat != texture_format:
            raise ValueError("encoder cannot preserve this format")
        if asset.m_MipCount is not None and asset.m_MipCount < mip_count:
            from UnityPy.export import Texture2DConverter

            width, height = asset.m_Width, asset.m_Height
            with Image.open(io.BytesIO(data)) as image:
                pixels = image.convert("RGBA")
                for level in range(1, mip_count):
                    size = (max(1, width >> level), max(1, height >> level))
                    pixels = pixels.resize(size, Image.Resampling.BICUBIC)
                    if level >= asset.m_MipCount:
                        encoded, _ = Texture2DConverter.image_to_texture2d(pixels, texture_format)
                        asset.image_data += encoded
            asset.m_MipCount = mip_count
            if asset.m_MipMap is not None:
                asset.m_MipMap = mip_count > 1
            asset.m_CompleteImageSize = len(asset.image_data)
        if location is None:
            return
        path, offset, size = location
        name = path.rsplit("/", 1)[-1]
        member = self.bundle.files.get(name)
        if not isinstance(member, EndianBinaryReader):
            raise ValueError("Invalid streamed data (outside bundle)")
        contents = member.bytes
        if offset + size > len(contents):
            raise ValueError("Invalid streamed data (past end of arc member)")
        if len(asset.image_data) == size:
            contents = contents[:offset] + asset.image_data + contents[offset + size:]
        else:
            offset = (len(contents) + 15) & ~15
            contents = contents.ljust(offset, b"\0") + asset.image_data
        stream.path, stream.offset, stream.size = path, offset, len(asset.image_data)
        asset.image_data = b""
        self.replace_raw(Entry(name, None, "Archive file", name), contents)

    def sound_bank(self, entry: Entry) -> bytes:
        if entry.kind == "TextAsset":
            return self.media(entry)[0][1]
        if entry.kind == "Archive file":
            return self.raw(entry)
        raise ValueError("Select a criware file")

    def replace_sound_bank(self, entry: Entry, data: bytes):
        if entry.kind == "TextAsset":
            self.replace_media(entry, data)
        else:
            self.replace_raw(entry, data)

    def extract(self, directory: Path) -> Path:
        output = Path(tempfile.mkdtemp(prefix=io_name(self.path.stem) + "-", dir=directory))
        members = []
        for index, name in enumerate(self.bundle.files):
            filename = f"{index:03d}-{io_name(name)}"
            (output / filename).write_bytes(self._archive(Entry(name, None, "Archive file", name)))
            members.append({"member": name, "file": filename})
        (output / "entries.json").write_text(json.dumps(members, indent=2), encoding="utf-8")
        return output

    def apply_archive(self, directory: Path) -> int:
        manifest = json.loads((directory / "entries.json").read_text(encoding="utf-8"))
        if not isinstance(manifest, list) or any(not isinstance(row, dict) for row in manifest):
            raise ValueError("??")
        names = [row.get("member") for row in manifest]
        if names != list(self.bundle.files):
            raise ValueError("files from different bundle???")
        changes = []
        for row in manifest:
            filename = row.get("file")
            if not isinstance(filename, str) or io_name(filename) != filename:
                raise ValueError("invalid filename")
            candidate = directory / filename
            if candidate.is_symlink():
                raise ValueError("symlinks are not supported")
            entry = Entry(row["member"], None, "Archive file", row["member"])
            data = candidate.read_bytes()
            if data != self.raw(entry):
                changes.append((entry, data))
        if not changes:
            return 0
        original, previously_dirty = self.bundle, self.dirty
        self.bundle = self.parse(original.save(packer="original"))
        try:
            for entry, data in changes:
                self.replace_raw(entry, data)
        except Exception:
            self.bundle, self.dirty = original, previously_dirty
            raise
        return len(changes)

    def save(self, output: Path, write_metadata: bool) -> Path | None:
        if write_metadata and self.metadata is None:
            raise ValueError("You need to load the upload metadata")
        rebuilt = self.bundle.save(packer="original")
        verified = self.parse(rebuilt)
        def layout(bundle):
            return {
                name: {obj.path_id: obj.type for obj in member.objects.values()} if isinstance(member, SerializedFile) else None
                for name, member in bundle.files.items()
            }

        if layout(verified) != layout(self.bundle):
            raise ValueError("??? internal error")
        wire = SEKAI_HEADER + header_mask(rebuilt) if self.wrapped else rebuilt
        metadata_path = None
        if write_metadata:
            identity = hashlib.sha256(wire).hexdigest()[:32]
            metadata = dict(self.metadata, hash=identity, cacheFileName=identity, fileSize=len(wire),
                            crc=verified.content_crc, isBuiltin=False)
            metadata_path = output.with_suffix(".json")
            if metadata_path == output:
                raise ValueError("File must have .bundle ext")
            write_file(metadata_path, json.dumps(metadata, indent=2).encode("utf-8") + b"\n")
        write_file(output, wire)
        self.dirty = False
        return metadata_path