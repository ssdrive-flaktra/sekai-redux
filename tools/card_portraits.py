import io
import json
from pathlib import Path
import struct
import sys
import warnings
import zlib

from lz4.block import compress, decompress
from PIL import Image, ImageOps
import UnityPy
from UnityPy.export.Texture2DConverter import image_to_texture2d
from UnityPy.helpers.TypeTreeHelper import write_typetree
from UnityPy.streams import EndianBinaryWriter


UnityPy.config.FALLBACK_UNITY_VERSION = "2022.3.62f2"
warnings.filterwarnings("ignore", message="No valid Unity version found")
WRAPPER = b"\x10\0\0\0"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def mask_header(data):
    require(len(data) >= 128, "Truncated Sekai bundle header")
    header = bytes(value ^ (255 if i % 8 < 5 else 0) for i, value in enumerate(data[:128]))
    return header + data[128:]


def open_bundle(path):
    data = path.read_bytes()
    wrapped = data.startswith(WRAPPER)
    raw = mask_header(data[4:]) if wrapped else data
    require(raw.startswith(b"UnityFS\0"), "Not a UnityFS bundle")
    return raw, wrapped, UnityPy.load(raw)


def load_atlas(path):
    raw, wrapped, env = open_bundle(path)
    manifests = [obj for obj in env.objects if obj.type.name == "AssetBundle"]
    require(len(manifests) == 1, "Expected one manifest in thumbnail/chara")
    manifest = manifests[0]
    tree = manifest.parse_as_dict()
    require(tree["m_AssetBundleName"] == "thumbnail/chara", "Expected the thumbnail/chara bundle")
    return raw, wrapped, manifest, tree


def portrait_names(manifest, tree):
    objects = manifest.assets_file.objects
    names = []
    for path, row in tree["m_Container"]:
        name = Path(path).stem
        ptr = row["asset"]
        obj = objects.get(ptr["m_PathID"]) if ptr["m_FileID"] == 0 else None
        if name.endswith("_normal") and obj is not None and obj.type.name == "Texture2D":
            names.append(name.removesuffix("_normal"))
    return sorted(set(names))


def read_override(path):
    with Image.open(path, formats=["PNG", "JPEG", "WEBP"]) as image:
        require(image.size == (128, 128), "Image not 128x128")
        return ImageOps.exif_transpose(image).convert("RGBA")


def art_image(path):
    _, _, env = open_bundle(path)
    texture = next((obj for obj in env.objects
                    if obj.type.name == "Texture2D" and obj.peek_name() == "card_normal"), None)
    require(texture is not None, "The full artwork bundle has no card_normal texture")
    image = texture.parse_as_object().image.convert("RGBA")
    if min(image.size) < 128:
        return ImageOps.fit(image, (128, 128), Image.Resampling.LANCZOS)
    x, y = (image.width - 128) // 2, (image.height - 128) // 2
    return image.crop((x, y, x + 128, y + 128))


def aligned(size, alignment):
    return size + (-size % alignment)


def read_archive(raw):
    version, = struct.unpack_from(">I", raw, 8)
    end = raw.index(0, raw.index(0, 12) + 1) + 1
    total, packed_size, table_size, flags = struct.unpack_from(">qIII", raw, end)
    require(version in (7, 8) and total == len(raw) and flags in (0x242, 0x243),
            "Unsupported thumbnail/chara UnityFS layout")
    header_end = aligned(end + 20, 16)
    table_end = header_end + packed_size
    table = decompress(raw[header_end:table_end], uncompressed_size=table_size)
    require(table[:16] == bytes(16), "Unsupported nonempty UnityFS block hash")
    count, = struct.unpack_from(">I", table, 16)
    offset = aligned(table_end, 16)
    blocks = []
    for i in range(count):
        size, packed_size, flags = struct.unpack_from(">IIH", table, 20 + i * 10)
        packed = raw[offset:offset + packed_size]
        require(flags in (0, 2, 3), "Unsupported UnityFS block compression")
        block = decompress(packed, uncompressed_size=size) if flags else packed
        require(len(block) == size, "Truncated UnityFS block")
        blocks.append((block, packed, flags))
        offset += packed_size
    require(offset == len(raw) and blocks, "Invalid UnityFS block table")
    offset = 20 + count * 10
    count, = struct.unpack_from(">I", table, offset)
    offset += 4
    entries = {}
    for _ in range(count):
        entry = struct.unpack_from(">qqI", table, offset)
        offset += 20
        name_end = table.index(0, offset)
        entries[table[offset:name_end].decode()] = entry
        offset = name_end + 1
    require(offset == len(table), "Invalid UnityFS directory")
    return end, raw[:header_end], blocks, entries


def lz4hc(data):
    return compress(data, mode="high_compression", compression=12, store_size=False)


def pack_archive(header, size_offset, blocks, entries, data):
    block_size = 128 * 1024
    require(all(len(block) == block_size for block, _, _ in blocks[:-1])
            and len(blocks[-1][0]) <= block_size, "Unsupported UnityFS block sizes")
    table_rows = []
    packed_chunks = []
    for index, start in enumerate(range(0, len(data), block_size)):
        chunk = data[start:start + block_size]
        if index < len(blocks) and chunk == blocks[index][0]:
            _, packed, flag = blocks[index]
        else:
            packed = lz4hc(chunk)
            flag = 3
            if len(packed) >= len(chunk):
                packed, flag = chunk, 0
        table_rows.append(struct.pack(">IIH", len(chunk), len(packed), flag))
        packed_chunks.append(packed)
    table = (bytes(16) + struct.pack(">I", len(table_rows)) + b"".join(table_rows)
             + struct.pack(">I", len(entries))
             + b"".join(struct.pack(">qqI", *entry) + name.encode() + b"\0"
                        for name, entry in entries.items()))
    packed_table = lz4hc(table)
    data_start = len(header) + len(packed_table)
    body = packed_table + bytes(aligned(data_start, 16) - data_start) + b"".join(packed_chunks)
    header = bytearray(header)
    struct.pack_into(">qII", header, size_offset, len(header) + len(body), len(packed_table), len(table))
    return bytes(header) + body


def serialize(obj, tree):
    writer = EndianBinaryWriter(endian=obj.assets_file.header.endian)
    write_typetree(tree, obj.serialized_type.node, writer, obj.assets_file)
    return writer.bytes


def append_aligned(data, value, alignment):
    offset = aligned(len(data), alignment)
    data.extend(bytes(offset - len(data)))
    data.extend(value)
    return offset


def extend_atlas(path, output, plan):
    raw, wrapped, manifest, tree = load_atlas(path)
    size_offset, header, blocks, entries = read_archive(raw)
    content = b"".join(block for block, _, _ in blocks)
    sf = manifest.assets_file
    objects = sf.objects
    objects_start = sf.header.data_offset
    metadata_size = sf.header.metadata_size
    require(sf.header.version == 22 and sf.header.endian == "<", "Unsupported serialized file version")
    require(serialize(manifest, tree) == manifest.get_raw_data(), "Cannot round-trip the atlas manifest")
    existing_paths = {name for name, _ in tree["m_Container"]}
    donor = None
    for name, row in tree["m_Container"]:
        ptr = row["asset"]
        texture = objects.get(ptr["m_PathID"]) if ptr["m_FileID"] == 0 else None
        if not name.endswith("_normal.png") or texture is None or texture.type.name != "Texture2D":
            continue
        template = texture.parse_as_dict()
        stream = template["m_StreamData"]
        if (template["m_Width"], template["m_Height"], template["m_MipCount"]) == (128, 128, 1) and stream["path"]:
            donor, donor_path = texture, Path(name).parent
            break
    require(donor is not None, "No compatible 128x128 portrait template in thumbnail/chara")
    require(serialize(donor, template) == donor.get_raw_data(), "Cannot round-trip the portrait template")
    resource_name = stream["path"].rsplit("/", 1)[-1]
    require(list(entries) == [sf.name, resource_name], "Unsupported thumbnail/chara archive members")
    asset_start, asset_size, asset_flags = entries[sf.name]
    stream_start, stream_size, stream_flags = entries[resource_name]
    require(asset_start == 0 and stream_start == asset_size and stream_start + stream_size == len(content),
            "Unsupported layout of the serialized file and texture stream")

    metadata = content[48:48 + metadata_size]
    require(48 + metadata_size <= objects_start and not any(content[48 + metadata_size:objects_start]),
            "Unsupported serialized file padding")
    rows = {
        key: struct.pack("<qqIi", key, obj.byte_start - objects_start, obj.byte_size, obj.type_id)
        for key, obj in objects.items()
    }
    object_table = b"".join(rows.values())
    table_start = metadata.index(object_table)
    count = struct.pack("<I", len(rows))
    count_offset = metadata.rfind(count, max(0, table_start - 11), table_start)
    require(count_offset >= 0 and aligned(48 + count_offset + 4, 8) == 48 + table_start
            and not any(metadata[count_offset + 4:table_start]), "Invalid serialized object table")

    manifest_end = manifest.byte_start + manifest.byte_size
    asset_end = (manifest.byte_start if manifest.byte_start == max(obj.byte_start for obj in objects.values())
                 and manifest_end <= asset_size <= aligned(manifest_end, 16)
                 and not any(content[manifest_end:asset_size])
                 else asset_size)
    obj_data = bytearray(content[objects_start:asset_end])
    resources = bytearray(content[stream_start:])
    added = {}
    new_id = 1
    preload = tree["m_PreloadTable"]
    for item in plan:
        name = item["name"] + "_normal"
        key = str(donor_path / (name + ".png"))
        require(key not in existing_paths, f"Portrait {name} already exists")
        try:
            image = read_override(Path(item["path"])) if item["custom"] else art_image(Path(item["path"]))
            encoded, fmt = image_to_texture2d(image, template["m_TextureFormat"])
            require(int(fmt) == template["m_TextureFormat"] and len(encoded) == stream["size"],
                    "Cannot preserve the portrait template's texture format")
        except Exception as error:
            raise ValueError(f"{item['name']}: {error}") from error
        template["m_Name"] = name
        stream["offset"] = append_aligned(resources, encoded, 16)
        object_bytes = serialize(donor, template)
        offset = append_aligned(obj_data, object_bytes, 8)
        while new_id in rows:
            new_id += 1
        rows[new_id] = struct.pack("<qqIi", new_id, offset, len(object_bytes), donor.type_id)
        ptr = {"m_FileID": 0, "m_PathID": new_id}
        tree["m_Container"].append((key, {"preloadIndex": len(preload), "preloadSize": 1, "asset": ptr}))
        preload.append(ptr)
        existing_paths.add(key)
        added[new_id] = (name, encoded)

    tree["m_Container"].sort(key=lambda entry: entry[0])
    new_manifest = serialize(manifest, tree)
    offset = append_aligned(obj_data, new_manifest, 8)
    rows[manifest.path_id] = struct.pack("<qqIi", manifest.path_id, offset, len(new_manifest), manifest.type_id)
    obj_data.extend(bytes(aligned(len(obj_data), 16) - len(obj_data)))
    metadata = (metadata[:count_offset] + struct.pack("<I", len(rows)) + metadata[count_offset + 4:table_start]
                + b"".join(row for _, row in sorted(rows.items())) + metadata[table_start + len(object_table):])
    data_start = aligned(48 + len(metadata), 16)
    new_asset_size = data_start + len(obj_data)
    serialized_header = bytearray(content[:48])
    struct.pack_into(">Iqq", serialized_header, 20, len(metadata), new_asset_size, data_start)
    asset = bytes(serialized_header) + metadata + bytes(data_start - 48 - len(metadata)) + obj_data
    new_content = asset + resources
    entries[sf.name] = (0, len(asset), asset_flags)
    entries[resource_name] = (len(asset), len(resources), stream_flags)
    output_raw = pack_archive(header, size_offset, blocks, entries, new_content)
    wire = WRAPPER + mask_header(output_raw) if wrapped else output_raw
    output.write_bytes(wire)

    _, _, rebuilt, rebuilt_tree = load_atlas(output)
    new_objects = rebuilt.assets_file.objects
    require(rebuilt_tree == tree and len(new_objects) == len(rows), "Rebuilt atlas lookup table did not match")
    for key, obj in objects.items():
        if key == manifest.path_id:
            continue
        after = new_objects[key]
        require(after.byte_start - data_start == obj.byte_start - objects_start
                and after.get_raw_data() == obj.get_raw_data(), "An existing atlas object changed")
    for key, (name, encoded) in added.items():
        texture = new_objects[key].parse_as_object()
        require(texture.m_Name == name and texture.get_image_data() == encoded, f"Cannot reopen portrait {name}")
    return {"crc": zlib.crc32(new_content), "file_size": len(output_raw)}


def main():
    action, source, *args = sys.argv[1:]
    if action == "scan":
        _, _, manifest, tree = load_atlas(Path(source))
        print(json.dumps(portrait_names(manifest, tree)))
    elif action == "normalize":
        result = io.BytesIO()
        read_override(Path(source)).save(result, "PNG")
        sys.stdout.buffer.write(result.getvalue())
    elif action == "build":
        output, plan = map(Path, args)
        print(json.dumps(extend_atlas(Path(source), output, json.loads(plan.read_bytes()))))
    else:
        raise ValueError("Unknown card portrait action")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        sys.exit(str(error) or type(error).__name__)
